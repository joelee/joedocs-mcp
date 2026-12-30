//! What a person does with a request for approval (JD-173): approve it,
//! send feedback, or withdraw an approval, in the web interface.
//!
//! An agent asks with the front matter key `approval_requested` on the file
//! to approve (D-09), and a person can approve only what was asked for
//! (D-10). Each action is one write lock, with everything checked before
//! the first write, the authenticator code last, so that a refused form
//! does not use it up (D-13).

use serde_json::Value;

use super::approvals::{Approval, ApprovalId};
use super::comments::{Answers, check_new};
use super::documents::{live_row, read_verified};
use super::file_changes::{parse_path, require_multifile};
use super::files::read_verified_file;
use super::sign_in::can_sign_in_now;
use super::{
    Actor, AddedComment, AdminRefusal, Capability, Changed, Error, NewComment, RevisionInfo, Store,
    begin_write, effective_role,
};
use crate::db::{self, ApprovalAction, ApprovalRow, DocumentRow, FileRow, Role, UserRow};
use crate::document::front_matter;
use crate::totp;

/// The front matter key a file asks for an approval with, on any file.
pub(super) const REQUEST_KEY: &str = "approval_requested";

/// `verified` of a record made with an authenticator code.
const BY_CODE: &str = "code";

/// `verified` of a record made with `approvals.require_totp` off.
const BY_SESSION: &str = "session";

/// A request for approval, as a page showed it to the person who answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestShown<'a> {
    /// The document's ID.
    pub document_id: &'a str,
    /// The file that asks; `None` for the main file.
    pub file: Option<&'a str>,
    /// What it asks.
    pub text: &'a str,
    /// The revision that last changed the file.
    pub revision: u64,
}

/// A request for approval, as a file of a document has it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequested {
    /// The file that asks; `None` for the main file.
    pub file: Option<String>,
    /// What it asks.
    pub text: String,
    /// The revision that last changed the file.
    pub revision: u64,
}

/// What [`Store::approve`] wrote.
#[derive(Debug)]
pub struct ApprovedRequest {
    /// The approval's ID, such as `JD-42-A3`.
    pub approval: String,
    /// The revision that took the request off. An error when the approval
    /// was written and this then failed: the request is still there.
    pub cleared: Result<Changed, Error>,
}

/// What [`Store::send_feedback`] wrote.
#[derive(Debug)]
pub struct AnsweredRequest {
    /// The comment.
    pub comment: AddedComment,
    /// The revision that took the request off, or why that failed.
    pub cleared: Result<Changed, Error>,
}

/// One file of a live document, as its request is answered.
struct Asked {
    row: DocumentRow,
    /// The file, when it is not the main file.
    file: Option<FileRow>,
    /// The request, when it has one.
    request: Option<String>,
}

impl Asked {
    fn path(&self) -> Option<&str> {
        self.file.as_ref().map(|file| file.path.as_str())
    }

    /// The revision that last changed the file.
    fn revision(&self) -> u64 {
        self.file
            .as_ref()
            .map_or(self.row.main_revision, |file| file.revision)
    }

    fn changed(&self) -> Error {
        Error::RequestChanged {
            id: self.row.id.clone(),
            file: self.path().map(str::to_owned),
            revision: self.revision(),
            now: self.request.clone(),
        }
    }
}

/// How many revisions of a file are read to find who asked.
const MAX_ASKED_REVISIONS: u64 = 25;

impl Store {
    /// The requests for approval of the live document `id`, its main
    /// file's first, then its other files' by path.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`] and database
    /// errors.
    pub fn approval_requests(&self, id: &str) -> Result<Vec<ApprovalRequested>, Error> {
        let row = live_row(&self.conn, &super::documents::parse_id(id)?)?;
        let mut requests = Vec::new();
        for (file, text) in db::key_values(&self.conn, &row.id, REQUEST_KEY)? {
            if text.trim().is_empty() {
                continue;
            }
            requests.push(ApprovalRequested {
                revision: file
                    .as_ref()
                    .map_or(row.main_revision, |file| file.revision),
                file: file.map(|file| file.path),
                text,
            });
        }
        requests.sort_by(|a, b| a.file.cmp(&b.file));
        Ok(requests)
    }

    /// The revision of document `id` that brought `request`, the newest of
    /// a run of revisions of its file that all have its text. `None` when
    /// the file no longer asks it, or has asked it for too long to look.
    ///
    /// # Errors
    ///
    /// As [`Store::history_file`] and [`Store::get_file`].
    pub fn who_asked(
        &self,
        id: &str,
        request: &ApprovalRequested,
    ) -> Result<Option<RevisionInfo>, Error> {
        let document = self.document_info(id)?;
        let file = request.file.as_deref().unwrap_or(&document.title);
        let page = self.history_file(id, file, 1, MAX_ASKED_REVISIONS)?;
        let whole = page.next_start.is_none();
        let mut brought = None;
        for info in page.revisions {
            if info.left {
                // It came back with a restore, which asked again.
                return Ok(brought);
            }
            let fetched = match (&request.file, &info.file) {
                (Some(_), Some(then)) => self.get_file(id, then, Some(info.revision))?,
                _ => self.get(id, Some(info.revision))?,
            };
            let asked = front_matter::parse(&fetched.markdown).is_ok_and(|parsed| {
                let asked = parsed.fields.get(REQUEST_KEY).and_then(Value::as_str);
                asked == Some(request.text.as_str())
            });
            if !asked {
                return Ok(brought);
            }
            brought = Some(info);
        }
        Ok(brought.filter(|_| whole))
    }

    /// Whether approving and withdrawing ask for an authenticator code
    /// (`approvals.require_totp`).
    #[must_use]
    pub fn approvals_ask_for_a_code(&self) -> bool {
        self.settings.approvals_require_totp
    }

    /// The approval `id`, which can be withdrawn.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ApprovalNotFound`], and [`Error::Invalid`] with why
    /// for a malformed ID, a withdrawal, an approval withdrawn already or
    /// one that follows another; the errors of [`Store::approvals`].
    pub fn withdrawable(&self, id: &str) -> Result<Approval, Error> {
        let id: ApprovalId = id
            .parse()
            .map_err(|e: super::InvalidApprovalId| Error::invalid("approval", e.to_string()))?;
        let approvals = self.approvals(&id.document().to_string())?;
        let records: Vec<_> = approvals.iter().map(|a| a.record.clone()).collect();
        let approval = approvals
            .into_iter()
            .find(|approval| approval.record.number == id.number())
            .ok_or_else(|| Error::ApprovalNotFound(id.to_string()))?;
        match not_withdrawable(&records, &approval.record) {
            Some(why) => Err(Error::invalid("approval", format!("{id} {why}"))),
            None => Ok(approval),
        }
    }

    /// Approves the file a person was shown, answering its request: the
    /// approval record, then the document's revision "Approved in JD-n-Am"
    /// that takes the request off, under one write lock. The status stays
    /// as it is (D-10). A change to another file of the document does not
    /// matter (D-12). `code` is the person's authenticator code, needed
    /// while `approvals.require_totp` is on.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RoleRequired`] for anyone but a signed-in admin of
    /// the project; [`Error::RequestChanged`] when the file or its request
    /// is not the one shown, or it asks for nothing; [`Error::Invalid`]
    /// naming `code` when none is given, and [`Error::AdminRefused`] for a
    /// wrong one or a locked user; [`Error::NotFound`],
    /// [`Error::FileNotFound`], [`Error::Archived`], [`Error::Integrity`],
    /// [`Error::TooLarge`] and storage errors. Nothing is then written.
    pub fn approve(
        &mut self,
        actor: &Actor,
        shown: &RequestShown<'_>,
        note: &str,
        code: Option<&str>,
    ) -> Result<ApprovedRequest, Error> {
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let asked = self.asked(shown)?;
        let (user, role) = self.person(actor, &asked.row, Capability::ManageProject)?;
        if asked.request.as_deref() != Some(shown.text) || asked.revision() != shown.revision {
            return Err(asked.changed());
        }
        self.check_request_removal(actor, &asked)?;
        let row = &asked.row;
        let revision = db::get_revision(&self.conn, &row.id, asked.revision())?;
        let record = self.prepare_approval(
            actor,
            row,
            ApprovalRow {
                action: ApprovalAction::Approve,
                file: asked.path().map(str::to_owned),
                revision: Some(asked.revision()),
                commit_id: revision.map(|revision| revision.commit_id),
                text_sha256: self.text_sha256(row, asked.path()),
                request: asked.request.clone(),
                role: Some(role.as_str().to_owned()),
                verified: Some(self.verified_by().to_owned()),
                note: note.trim().to_owned(),
                ..ApprovalRow::default()
            },
        )?;
        self.check_code(&user, code)?;
        let record = self.write_approval(actor, row, record)?;
        let approval = format!("{}-A{}", row.id, record.number);
        let cleared = self.take_request_off(actor, &asked, &format!("Approved in {approval}"));
        Ok(ApprovedRequest { approval, cleared })
    }

    /// Answers a request a person was shown with feedback: a comment that
    /// names the request (`answered_request`, `answered_file`) and what they
    /// are on the project (`answered_role`), then the document's revision
    /// "Feedback in JD-n-m" that takes the request off, under one write
    /// lock. It approves nothing (REQ-03). As for an approval, the request
    /// and its file's revision must be the ones shown (AMD01-REQ-04): the
    /// feedback is on the text the person read.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RoleRequired`] for anyone but a signed-in writer or
    /// admin of the project, [`Error::RequestChanged`] when the request or
    /// the file is not the one shown, and the errors of
    /// [`Store::add_comment`];
    /// nothing is then written.
    pub fn send_feedback(
        &mut self,
        actor: &Actor,
        shown: &RequestShown<'_>,
        content: &str,
    ) -> Result<AnsweredRequest, Error> {
        let comment = NewComment {
            document_id: shown.document_id,
            content,
            reply_to: None,
        };
        check_new(actor, &comment)?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let asked = self.asked(shown)?;
        let (_, role) = self.person(actor, &asked.row, Capability::Write)?;
        if asked.request.as_deref() != Some(shown.text) || asked.revision() != shown.revision {
            return Err(asked.changed());
        }
        self.check_request_removal(actor, &asked)?;
        let answers = Answers::Request {
            text: shown.text,
            file: asked.path(),
            role,
        };
        let comment = self.add_comment_locked(actor, &comment, answers)?;
        let summary = format!("Feedback in {}", comment.comment_id);
        let cleared = self.take_request_off(actor, &asked, &summary);
        Ok(AnsweredRequest { comment, cleared })
    }

    /// Withdraws the approval `id` (`JD-42-A3`), with a reason: a record of
    /// its own, which the approval keeps naming. Whoever approved it may,
    /// and any admin of the project (D-14). Withdrawing an approval also
    /// ends the records that follow it (D-17). Returns the withdrawal's ID.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, no reason, no code,
    /// an approval withdrawn already, a withdrawal, or a record that
    /// follows another; [`Error::ApprovalNotFound`],
    /// [`Error::RoleRequired`], and the errors of [`Store::approve`].
    /// Nothing is then written.
    pub fn withdraw_approval(
        &mut self,
        actor: &Actor,
        id: &str,
        reason: &str,
        code: Option<&str>,
    ) -> Result<String, Error> {
        let id: ApprovalId = id
            .parse()
            .map_err(|e: super::InvalidApprovalId| Error::invalid("approval", e.to_string()))?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let row = live_row(&self.conn, id.document())?;
        let records = db::document_approvals(&self.conn, &row.id)?;
        let record = records
            .iter()
            .find(|record| record.number == id.number())
            .ok_or_else(|| Error::ApprovalNotFound(id.to_string()))?;
        let own = record.author_user.is_some() && record.author_user.as_deref() == actor.user_id();
        let needed = if own {
            Capability::Read
        } else {
            Capability::ManageProject
        };
        let (user, role) = self.person(actor, &row, needed)?;
        super::beside::verify(&self.conn, &self.paths.home, &row)?;
        if let Some(why) = not_withdrawable(&records, record) {
            return Err(Error::invalid("approval", format!("{id} {why}")));
        }
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(Error::invalid("reason", "must not be empty"));
        }
        let record = self.prepare_approval(
            actor,
            &row,
            ApprovalRow {
                action: ApprovalAction::Withdraw,
                withdraws: Some(id.number()),
                role: Some(role.as_str().to_owned()),
                verified: Some(self.verified_by().to_owned()),
                note: reason.to_owned(),
                ..ApprovalRow::default()
            },
        )?;
        self.check_code(&user, code)?;
        let record = self.write_approval(actor, &row, record)?;
        Ok(ApprovalId::new(id.document().clone(), record.number).to_string())
    }

    /// The file `shown` names, of its live document, read from the vault
    /// and checked against the index.
    fn asked(&self, shown: &RequestShown<'_>) -> Result<Asked, Error> {
        let row = live_row(&self.conn, &super::documents::parse_id(shown.document_id)?)?;
        require_multifile(&row, "document_id")?;
        let home = &self.paths.home;
        let file = match shown.file {
            None => {
                read_verified(home, &row)?;
                None
            }
            Some(name) => {
                let path = parse_path(&row, name, "file")?;
                let file = db::live_files(&self.conn, &row.id)?
                    .into_iter()
                    .find(|file| file.path.to_lowercase() == path.key())
                    .ok_or_else(|| Error::FileNotFound {
                        id: row.id.clone(),
                        file: path.as_str(),
                        at: String::new(),
                    })?;
                read_verified_file(home, &row, &file)?;
                Some(file)
            }
        };
        let request = db::file_field(
            &self.conn,
            &row.id,
            file.as_ref().map(|file| file.id),
            REQUEST_KEY,
        )?
        .filter(|text| !text.trim().is_empty());
        Ok(Asked { row, file, request })
    }

    /// The signed-in person `actor` is, read again now, and their role on
    /// `row`'s project, which must allow `needed`.
    pub(super) fn person(
        &self,
        actor: &Actor,
        row: &DocumentRow,
        needed: Capability,
    ) -> Result<(UserRow, Role), Error> {
        let refused = || Error::role_required(needed, Some(&row.project));
        let user = actor
            .user_id()
            .map(|id| db::find_user_by_id(&self.conn, id))
            .transpose()?
            .flatten()
            .filter(|user| can_sign_in_now(user, &self.now()))
            .ok_or_else(refused)?;
        let on_project = db::project_roles_of(&self.conn, &user.id)?
            .into_iter()
            .find(|(project, _)| *project == row.project)
            .map(|(_, role)| role);
        let role = effective_role(user.role, on_project);
        if needed.least_role().is_none_or(|least| role < least) {
            return Err(refused());
        }
        Ok((user, role))
    }

    /// How a record made now says its person was checked.
    fn verified_by(&self) -> &'static str {
        if self.settings.approvals_require_totp {
            BY_CODE
        } else {
            BY_SESSION
        }
    }

    /// Checks `user`'s authenticator code for one action and uses it up:
    /// it works once, here or for signing in. A wrong one counts as at
    /// sign-in, and five in a row lock the user there too (D-13). Asks for
    /// nothing while `approvals.require_totp` is off.
    fn check_code(&self, user: &UserRow, code: Option<&str>) -> Result<(), Error> {
        if !self.settings.approvals_require_totp {
            return Ok(());
        }
        if let Some(locked) = self.name_locked(&user.name)? {
            return Err(locked.into());
        }
        let code = code
            .map(str::trim)
            .filter(|code| !code.is_empty())
            .ok_or_else(|| Error::invalid("code", "type the code your authenticator shows now"))?;
        let secrets = db::user_secrets(&self.conn, &user.id)?
            .ok_or_else(|| Error::UserNotFound(user.name.clone()))?;
        let step = secrets.totp_secret.and_then(|secret| {
            let now = self.clock.now().as_second();
            totp::verify(&secret, code, now, secrets.last_totp_step)
        });
        let Some(step) = step else {
            self.record_sign_in_failure(&user.name)?;
            return Err(AdminRefusal::Unauthorized.into());
        };
        db::throttle_clear(&self.conn, &user.id)?;
        db::record_totp_step(&self.conn, &user.id, step)?;
        Ok(())
    }

    /// Whether [`Store::take_request_off`] would be refused, writing
    /// nothing.
    fn check_request_removal(&self, actor: &Actor, asked: &Asked) -> Result<(), Error> {
        match asked.path() {
            None => self.check_key_removal(actor, &asked.row.id, REQUEST_KEY),
            Some(file) => self.check_file_key_removal(actor, (&asked.row.id, file), REQUEST_KEY),
        }
    }

    /// The revision that takes the request off its file.
    fn take_request_off(
        &mut self,
        actor: &Actor,
        asked: &Asked,
        summary: &str,
    ) -> Result<Changed, Error> {
        let id = &asked.row.id;
        match asked.path() {
            None => self.remove_key_locked(actor, id, REQUEST_KEY, summary),
            Some(file) => self.remove_file_key_locked(actor, (id, file), REQUEST_KEY, summary),
        }
    }
}

/// Why `record`, one of `records`, cannot be withdrawn, if it cannot.
fn not_withdrawable(records: &[ApprovalRow], record: &ApprovalRow) -> Option<String> {
    let name = |number: u64| format!("{}-A{number}", record.document_id);
    if record.action == ApprovalAction::Withdraw {
        return Some("is a withdrawal".to_owned());
    }
    if let Some(by) = super::approvals::withdrawals(records).get(&record.number) {
        return Some(format!("is withdrawn already, by {}", name(*by)));
    }
    record.follows.map(|followed| {
        format!(
            "only repeats {0} in the document: withdraw {0}, which ends both",
            name(followed)
        )
    })
}
