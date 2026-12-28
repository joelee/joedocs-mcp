//! Approvals of documents and their files (JD-173). An approval, and the
//! withdrawal of one, is a record of its own: a file in the document's
//! folder, `~approvals/<n>.md`, numbered from 1 per document, with front
//! matter the server writes (D-15). It is one history commit with no
//! document revision, and nothing edits or removes it. The index keeps the
//! records in `approvals`, which `reindex` rebuilds.
//!
//! An approval is not a comment. One is written by a signed-in user in the
//! web interface, or recorded when an API key writes the name of an
//! approver in a document; the record says which.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use super::comment_list::Page;
use super::documents::{live_row, parse_id, sha256};
use super::journal::Journal;
use super::{Actor, Error, Store};
use crate::auth::hex;
use crate::db::{self, ApprovalAction, ApprovalRow, DocumentRow, FileChange, RevisionFileRow};
use crate::document::DocumentId;
use crate::document::front_matter::{self, Fields};
use crate::history::Commit;

/// The folder of a document's approvals, inside its own folder.
pub const APPROVALS_DIR: &str = "~approvals";

/// The key list pattern of approval files.
pub const APPROVALS_PATTERN: &str = "~approvals/*";

/// The front matter keys of an approval file, all written by the server, in
/// the order they are written (D-15).
pub const APPROVAL_KEYS: [&str; 20] = [
    "id",
    "document",
    "approval",
    "action",
    "file",
    "revision",
    "commit",
    "text_sha256",
    "request",
    "stated_approver",
    "stated_in",
    "follows",
    "withdraws",
    "created",
    "created_by",
    "created_by_key",
    "created_by_user",
    "client",
    "role",
    "verified",
];

/// The trailer naming the approval record a commit adds (D-21).
pub(super) const APPROVAL_TRAILER: &str = "JoeDocs-Approval";

/// An approval's ID: its document's ID, `A` and its number, as `JD-89-A3`,
/// so it never reads as a comment's (`JD-89-3`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApprovalId {
    document: DocumentId,
    number: u64,
}

impl ApprovalId {
    /// Approval `number` of `document`.
    #[must_use]
    pub fn new(document: DocumentId, number: u64) -> Self {
        Self { document, number }
    }

    /// The document's ID.
    #[must_use]
    pub fn document(&self) -> &DocumentId {
        &self.document
    }

    /// The approval's number in its document, from 1.
    #[must_use]
    pub fn number(&self) -> u64 {
        self.number
    }
}

impl fmt::Display for ApprovalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-A{}", self.document, self.number)
    }
}

/// An approval ID that is not in the form `JD-89-A3`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("\"{0}\" is not an approval ID such as JD-89-A3")]
pub struct InvalidApprovalId(pub String);

impl FromStr for ApprovalId {
    type Err = InvalidApprovalId;

    /// Parses `JD-89-A3` exactly: the project key and the `A` in upper
    /// case, and numbers from 1 with no leading zero.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidApprovalId(value.to_owned());
        let (document, number) = value.rsplit_once("-A").ok_or_else(invalid)?;
        let parsed: DocumentId = document.parse().map_err(|_| invalid())?;
        if parsed.to_string() != document
            || number.is_empty()
            || number.starts_with('0')
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        let number = number.parse().map_err(|_| invalid())?;
        Ok(Self::new(parsed, number))
    }
}

/// What became of the text an approval approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovedText {
    /// The file still holds it, word for word.
    Unchanged,
    /// The file's text is another one now.
    Changed,
    /// The file left the document, archived or moved to another one, at
    /// this revision.
    Gone(u64),
}

/// One approval record, and how it stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    /// The record's ID.
    pub id: String,
    /// The record.
    pub record: ApprovalRow,
    /// The number of the withdrawal that ended it, or that ended the
    /// approval it follows (D-17).
    pub withdrawn_by: Option<u64>,
    /// What became of the approved text; `None` on a withdrawal.
    pub text: Option<ApprovedText>,
    /// The approved file's path now, when it was renamed since.
    pub renamed_to: Option<String>,
}

impl Approval {
    /// Whether it is an approval that nobody withdrew.
    #[must_use]
    pub fn stands(&self) -> bool {
        self.record.action == ApprovalAction::Approve && self.withdrawn_by.is_none()
    }
}

/// Which approvals of a document to list.
#[derive(Debug, Clone, Copy)]
pub struct ApprovalsRequest<'a> {
    /// The document's ID.
    pub document_id: &'a str,
    /// Only the records numbered above this.
    pub since: u64,
    /// 1-based position of the first one.
    pub start: u64,
    /// Most records to return, up to [`super::MAX_COMMENT_LIMIT`].
    pub limit: u64,
}

/// One page of a document's approvals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalPage {
    /// The document's ID.
    pub document_id: String,
    /// Oldest first, withdrawals too.
    pub approvals: Vec<Approval>,
    /// The highest approval number the document has given.
    pub last_approval: u64,
    /// `start` for the next page, if there is one.
    pub next_start: Option<u64>,
}

impl Store {
    /// A page of the approvals of the live document `request.document_id`,
    /// as [`Store::approvals`] gives them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad `start` or `limit`, and the
    /// errors of [`Store::approvals`].
    pub fn list_approvals(&self, request: &ApprovalsRequest<'_>) -> Result<ApprovalPage, Error> {
        let page = Page::new(request.start, request.limit)?;
        let mut newer = self.approvals(request.document_id)?;
        newer.retain(|approval| approval.record.number > request.since);
        let (approvals, next_start) = page.of(newer);
        let id = parse_id(request.document_id)?.to_string();
        Ok(ApprovalPage {
            last_approval: db::last_approval_seq(&self.conn, &id)?,
            document_id: id,
            approvals,
            next_start,
        })
    }

    /// Every approval record of the live document `id`, withdrawals too,
    /// oldest first, each with how it stands now. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, [`Error::NotFound`],
    /// [`Error::Archived`], and database errors.
    pub fn approvals(&self, id: &str) -> Result<Vec<Approval>, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        let records = db::document_approvals(&self.conn, &row.id)?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let withdrawn = withdrawals(&records);
        let changes = db::revision_files(&self.conn, &row.id)?;
        // Each file's text is read once, by its path now.
        let mut texts: HashMap<Option<String>, Option<String>> = HashMap::new();
        Ok(records
            .into_iter()
            .map(|record| {
                let now = record
                    .file
                    .as_deref()
                    .map(|file| whereabouts(&changes, file, record.revision.unwrap_or(0)))
                    .transpose();
                let text = match &now {
                    Err(gone) => ApprovedText::Gone(*gone),
                    Ok(path) => {
                        let hash = texts
                            .entry(path.clone())
                            .or_insert_with_key(|path| self.text_sha256(&row, path.as_deref()));
                        if hash.is_some() && *hash == record.text_sha256 {
                            ApprovedText::Unchanged
                        } else {
                            ApprovedText::Changed
                        }
                    }
                };
                Approval {
                    id: format!("{}-A{}", row.id, record.number),
                    withdrawn_by: withdrawn.get(&record.number).copied(),
                    text: (record.action == ApprovalAction::Approve).then_some(text),
                    renamed_to: now.ok().filter(|now| *now != record.file).flatten(),
                    record,
                }
            })
            .collect())
    }

    /// How many approvals of document `id` stand: a record that follows a
    /// user's approval is the same decision, and is not counted (D-17).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, and database errors.
    pub fn standing_approvals(&self, id: &str) -> Result<u64, Error> {
        let records = db::document_approvals(&self.conn, &parse_id(id)?.to_string())?;
        let withdrawn = withdrawals(&records);
        Ok(records
            .iter()
            .filter(|record| {
                record.action == ApprovalAction::Approve
                    && record.follows.is_none()
                    && !withdrawn.contains_key(&record.number)
            })
            .count() as u64)
    }

    /// The highest approval number document `id` has given (0 for none).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, [`Error::NotFound`],
    /// and database errors.
    pub fn last_approval(&self, id: &str) -> Result<u64, Error> {
        let id = parse_id(id)?.to_string();
        if db::get_document(&self.conn, &id)?.is_none() {
            return Err(Error::NotFound(id));
        }
        Ok(db::last_approval_seq(&self.conn, &id)?)
    }

    /// SHA-256, in hex, of the text without front matter of `row`'s main
    /// file, or of its sub-file `file`; `None` when it cannot be read.
    pub(super) fn text_sha256(&self, row: &DocumentRow, file: Option<&str>) -> Option<String> {
        let path = file.map_or_else(
            || row.path.clone(),
            |file| super::files::vault_path(row, file),
        );
        let text = std::fs::read_to_string(self.paths.home.join(path)).ok()?;
        let parsed = front_matter::parse(&text).ok()?;
        Some(text_hash(parsed.body))
    }

    /// [`Store::prepare_approval`], then [`Store::write_approval`].
    ///
    /// # Errors
    ///
    /// As those.
    pub(super) fn record_approval_locked(
        &mut self,
        actor: &Actor,
        row: &DocumentRow,
        record: ApprovalRow,
    ) -> Result<ApprovalRow, Error> {
        let record = self.prepare_approval(actor, row, record)?;
        self.write_approval(actor, row, record)
    }

    /// `record` as the next approval of `row`, a live multi-file document,
    /// with the number, the time and who writes it filled in, and every
    /// check made that can refuse it. Writes nothing. The caller holds the
    /// write lock.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TooLarge`], [`Error::Integrity`] when a file the
    /// index does not know holds the record's path, and database errors.
    pub(super) fn prepare_approval(
        &self,
        actor: &Actor,
        row: &DocumentRow,
        record: ApprovalRow,
    ) -> Result<ApprovalRow, Error> {
        let number = db::last_approval_seq(&self.conn, &row.id)? + 1;
        let at = self.clock.now();
        let record = ApprovalRow {
            document_id: row.id.clone(),
            number,
            author: actor.name().to_owned(),
            author_key: actor.key_id().map(str::to_owned),
            author_user: actor.user_id().map(str::to_owned),
            client: actor.client().to_owned(),
            created_at: crate::clock::format_timestamp(at),
            ..record
        };
        let size = text_of(&record)?.len() as u64;
        if size > self.settings.max_document_bytes {
            return Err(Error::TooLarge {
                size,
                limit: self.settings.max_document_bytes,
            });
        }
        let path = record_path(row, number);
        if self.paths.home.join(&path).exists() {
            return Err(Error::Integrity {
                id: row.id.clone(),
                path,
            });
        }
        Ok(record)
    }

    /// Writes what [`Store::prepare_approval`] gave under the same write
    /// lock: one file and one commit, with no revision of the document.
    ///
    /// # Errors
    ///
    /// Returns storage errors; nothing is then written.
    pub(super) fn write_approval(
        &mut self,
        actor: &Actor,
        row: &DocumentRow,
        mut record: ApprovalRow,
    ) -> Result<ApprovalRow, Error> {
        let number = record.number;
        let text = text_of(&record)?;
        record.content_sha256 = sha256(text.as_bytes());
        let path = record_path(row, number);
        let at = self.clock.now();
        let message = format!(
            "{}\n\n{APPROVAL_TRAILER}: {}-A{number}\nJoeDocs-Client: {}\n",
            subject(&record),
            row.id,
            actor.client()
        );
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&self.paths.home.join(&path), text.as_bytes())?;
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        db::set_last_approval_seq(&tx, &row.id, number)?;
        db::insert_approval(&tx, &record)?;
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(record)
    }
}

/// The vault path of record `number` of `row`.
fn record_path(row: &DocumentRow, number: u64) -> String {
    super::files::vault_path(row, &format!("{APPROVALS_DIR}/{number}"))
}

/// The text of `record`'s file.
fn text_of(record: &ApprovalRow) -> Result<String, Error> {
    super::comments::render_comment(&fields_of(record), &record.note)
}

/// SHA-256, in hex, of a file's text without its front matter.
pub(super) fn text_hash(body: &str) -> String {
    hex(&sha256(body.as_bytes()))
}

/// The commit subject of `record`.
fn subject(record: &ApprovalRow) -> String {
    let id = format!("{}-A{}", record.document_id, record.number);
    if let Some(withdrawn) = record.withdraws {
        return format!("Withdraw {}-A{withdrawn} ({id})", record.document_id);
    }
    let file = record
        .file
        .as_deref()
        .map(|file| format!(" {file}"))
        .unwrap_or_default();
    let revision = record.revision.unwrap_or_default();
    let by = if record.author_user.is_some() {
        ""
    } else {
        ", recorded by an API key"
    };
    format!(
        "Approve {}{file} revision {revision}{by} ({id})",
        record.document_id
    )
}

/// The withdrawal that ended each approval of `records`, by number: its
/// own, or that of the approval it follows (D-17).
pub(super) fn withdrawals(records: &[ApprovalRow]) -> HashMap<u64, u64> {
    let own: HashMap<u64, u64> = records
        .iter()
        .filter_map(|record| Some((record.withdraws?, record.number)))
        .collect();
    let mut all = own.clone();
    for record in records {
        if let Some(by) = record.follows.and_then(|followed| own.get(&followed)) {
            all.entry(record.number).or_insert(*by);
        }
    }
    all
}

/// The path now of the sub-file that was at `file` at `revision`, or the
/// revision at which it left the document. One archived and then brought
/// back to its place is there again.
fn whereabouts(changes: &[RevisionFileRow], file: &str, revision: u64) -> Result<String, u64> {
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let mut now = file.to_owned();
    let mut gone = None;
    for change in changes
        .iter()
        .filter(|change| !change.main && change.revision > revision)
    {
        match change.change {
            FileChange::Renamed
                if gone.is_none()
                    && change
                        .from_path
                        .as_deref()
                        .is_some_and(|from| same(from, &now)) =>
            {
                now.clone_from(&change.path);
            }
            FileChange::Removed if same(&change.path, &now) => gone = Some(change.revision),
            FileChange::Added if same(&change.path, &now) => gone = None,
            _ => {}
        }
    }
    gone.map_or(Ok(now), Err)
}

/// The front matter of `record`, in the order of [`APPROVAL_KEYS`].
pub(super) fn fields_of(record: &ApprovalRow) -> Fields {
    let mut fields = Fields::new();
    let id = |number: u64| format!("{}-A{number}", record.document_id);
    let mut set = |key: &str, value: Option<serde_json::Value>| {
        if let Some(value) = value {
            fields.insert(key.to_owned(), value);
        }
    };
    let text = |value: &Option<String>| value.clone().map(Into::into);
    set("id", Some(id(record.number).into()));
    set("document", Some(record.document_id.clone().into()));
    set("approval", Some(record.number.into()));
    set("action", Some(record.action.as_str().into()));
    set("file", text(&record.file));
    set("revision", record.revision.map(Into::into));
    set("commit", text(&record.commit_id));
    set("text_sha256", text(&record.text_sha256));
    set("request", text(&record.request));
    set("stated_approver", text(&record.stated_approver));
    set("stated_in", text(&record.stated_in));
    set("follows", record.follows.map(|n| id(n).into()));
    set("withdraws", record.withdraws.map(|n| id(n).into()));
    set("created", Some(record.created_at.clone().into()));
    set("created_by", Some(record.author.clone().into()));
    set("created_by_key", text(&record.author_key));
    set("created_by_user", text(&record.author_user));
    set("client", Some(record.client.clone().into()));
    set("role", text(&record.role));
    set("verified", text(&record.verified));
    fields
}

/// The record a file at `~approvals/<number>.md` of `document` holds, read
/// from its text: the opposite of [`fields_of`].
///
/// # Errors
///
/// Returns what is wrong with the file.
pub(super) fn read_record(document: &str, number: u64, text: &str) -> Result<ApprovalRow, String> {
    let parsed = front_matter::parse(text).map_err(|e| e.0)?;
    let get = |key: &str| {
        parsed
            .fields
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let need = |key: &str| get(key).ok_or_else(|| format!("has no {key} in its front matter"));
    let numbered = |key: &str| {
        get(key)
            .map(|id| {
                id.parse::<ApprovalId>()
                    .map_err(|e| format!("{key}: {e}"))
                    .and_then(|id| {
                        if id.document().to_string() == document {
                            Ok(id.number())
                        } else {
                            Err(format!("{key} names {id}, of another document"))
                        }
                    })
            })
            .transpose()
    };
    if numbered("id")? != Some(number) {
        return Err(format!("does not have id {document}-A{number}"));
    }
    let action = need("action")?;
    let record = ApprovalRow {
        document_id: document.to_owned(),
        number,
        action: ApprovalAction::parse(&action)
            .ok_or_else(|| format!("has the unknown action {action}"))?,
        file: get("file"),
        revision: parsed
            .fields
            .get("revision")
            .and_then(serde_json::Value::as_u64),
        commit_id: get("commit"),
        text_sha256: get("text_sha256"),
        request: get("request"),
        stated_approver: get("stated_approver"),
        stated_in: get("stated_in"),
        follows: numbered("follows")?,
        withdraws: numbered("withdraws")?,
        author: need("created_by")?,
        author_key: get("created_by_key"),
        author_user: get("created_by_user"),
        client: need("client")?,
        role: get("role"),
        verified: get("verified"),
        created_at: need("created")?,
        note: parsed.body.to_owned(),
        content_sha256: sha256(text.as_bytes()),
    };
    match record.action {
        ApprovalAction::Approve if record.revision.is_none() || record.text_sha256.is_none() => {
            Err("does not say what it approves".to_owned())
        }
        ApprovalAction::Withdraw if record.withdraws.is_none() => {
            Err("does not say what it withdraws".to_owned())
        }
        _ => Ok(record),
    }
}
