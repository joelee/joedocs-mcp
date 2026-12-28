//! Approvals an API key states in a document (JD-173 D-16, D-17): a key's
//! write that names an approver in the front matter is recorded, right
//! after the revision it made. The record says which key wrote which name;
//! who the person was, `JoeDocs` cannot know.

use serde_json::Value;

use super::approvals::{Approval, ApprovalId, ApprovedText};
use super::{Actor, Error, Store};
use crate::db::{self, ApprovalAction, ApprovalRow};
use crate::document::front_matter::Fields;

/// The front matter keys that name an approver, each with the status its
/// decision moves the file to.
const STATING: [(&str, &str); 2] = [("approved_by", "approved"), ("signed_off_by", "done")];

/// One decision a write states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stated {
    /// The file, when it is not the main file.
    pub(super) file: Option<String>,
    /// The front matter key that names the approver.
    key: &'static str,
    /// The name, as it was written.
    name: String,
    /// What the file asked before the write, if it did.
    request: Option<String>,
    /// The number of the user's approval it repeats, which the write named
    /// ([`following`]).
    follows: Option<u64>,
}

/// A file's status and its other front matter, before or after a write.
pub(super) type State<'a> = (Option<&'a str>, &'a Fields);

/// The decisions a write states for `file`: `given` is the front matter the
/// write itself brings, for a file that was `before` (nothing for a new
/// one) and is `after`. A name counts when it is new or another one, or
/// when the same write moves the file to the status of its decision
/// (D-16). So a write that sends back what it read states nothing.
pub(super) fn stated(
    file: Option<&str>,
    given: &Fields,
    before: Option<State<'_>>,
    after: State<'_>,
) -> Vec<Stated> {
    STATING
        .into_iter()
        .filter(|(key, _)| given.contains_key(*key))
        .filter_map(|(key, status)| {
            let name = name_of(after.1.get(key)?)?;
            let named = before.and_then(|(_, fields)| name_of(fields.get(key)?));
            let was = before.and_then(|(status, _)| status);
            let moved = after.0 == Some(status) && was != Some(status);
            (moved || named.as_ref() != Some(&name)).then(|| Stated {
                file: file.map(str::to_owned),
                key,
                name,
                request: before.and_then(|(_, fields)| {
                    let asked = fields.get(super::approving::REQUEST_KEY)?.as_str()?;
                    (!asked.trim().is_empty()).then(|| asked.to_owned())
                }),
                follows: None,
            })
        })
        .collect()
}

/// [`stated`] for the sub-file `file`, whose status is one of its keys.
pub(super) fn stated_in_file(
    file: &str,
    given: &Fields,
    before: Option<&Fields>,
    after: &Fields,
) -> Vec<Stated> {
    fn state(fields: &Fields) -> State<'_> {
        (fields.get("status").and_then(Value::as_str), fields)
    }
    stated(Some(file), given, before.map(state), state(after))
}

/// The name, or the names, `value` holds; `None` for none.
fn name_of(value: &Value) -> Option<String> {
    let name = match value {
        Value::String(name) => name.trim().to_owned(),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    };
    (!name.is_empty()).then_some(name)
}

impl Store {
    /// Records what `actor`'s write of revision `revision` of the live
    /// document `id` stated, while the caller still holds the write lock.
    /// Only an API key's write is recorded: a person approves on the
    /// approval page, and a command run on the server approves nothing.
    ///
    /// The revision is written already, and stands whatever happens here:
    /// a record that cannot be written is logged, and returned as a
    /// warning for the write's answer.
    pub(super) fn record_stated(
        &mut self,
        actor: &Actor,
        (id, revision): (&str, u64),
        stated: &[Stated],
    ) -> Vec<String> {
        if actor.key_id().is_none() {
            return Vec::new();
        }
        stated
            .iter()
            .filter_map(|one| {
                let error = self.record_one(actor, (id, revision), one).err()?;
                tracing::error!(
                    document = id,
                    revision,
                    key = one.key,
                    %error,
                    "the approval a write stated could not be recorded"
                );
                Some(format!(
                    "{} was written, but the approval it states could not be recorded, \
                     so the Approvals tab does not show it",
                    one.key
                ))
            })
            .collect()
    }

    fn record_one(
        &mut self,
        actor: &Actor,
        (id, revision): (&str, u64),
        stated: &Stated,
    ) -> Result<(), Error> {
        let row = super::documents::live_row(&self.conn, &super::documents::parse_id(id)?)?;
        if !row.multifile {
            // A single-file document from before 0.7.0 has nowhere to keep
            // one until it is converted.
            return Ok(());
        }
        let file = stated.file.as_deref();
        let commit = db::get_revision(&self.conn, &row.id, revision)?.map(|row| row.commit_id);
        let record = ApprovalRow {
            action: ApprovalAction::Approve,
            file: stated.file.clone(),
            revision: Some(revision),
            commit_id: commit,
            text_sha256: self.text_sha256(&row, file),
            request: stated.request.clone(),
            stated_approver: Some(stated.name.clone()),
            stated_in: Some(stated.key.to_owned()),
            follows: stated.follows,
            ..ApprovalRow::default()
        };
        self.record_approval_locked(actor, &row, record)?;
        Ok(())
    }

    /// The approval `id` that a write of document `document` says it acts
    /// on, if it names one, as it stands now. The caller holds the write
    /// lock.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] on `approval` for a malformed ID or one of
    /// another document, [`Error::ApprovalNotFound`], and the errors of
    /// [`Store::approvals`].
    pub(super) fn named_approval(
        &self,
        document: &str,
        id: Option<&str>,
    ) -> Result<Option<Named>, Error> {
        let Some(id) = id else {
            return Ok(None);
        };
        let id: ApprovalId = id
            .parse()
            .map_err(|e: super::InvalidApprovalId| Error::invalid("approval", e.to_string()))?;
        let document = super::documents::parse_id(document)?;
        if *id.document() != document {
            return Err(Error::invalid(
                "approval",
                format!("{id} is no approval of {document}"),
            ));
        }
        let approvals = self.approvals(&document.to_string())?;
        let recorded_by = approvals
            .iter()
            .find(|approval| approval.record.follows == Some(id.number()))
            .map(|approval| approval.id.clone());
        let approval = approvals
            .into_iter()
            .find(|approval| approval.record.number == id.number())
            .ok_or_else(|| Error::ApprovalNotFound(id.to_string()))?;
        Ok(Some(Named {
            approval,
            recorded_by,
        }))
    }
}

/// The approval a write says it acts on, read before the write (JD-173
/// AMD01-REQ-01).
pub(super) struct Named {
    approval: Approval,
    /// The ID of the record that repeats it already.
    recorded_by: Option<String>,
}

impl Named {
    /// Why this approval does not cover `decided`, what a write states for
    /// `file` as it is now; `None` when it does (AMD01-D-04). The front
    /// matter writes that name one leave the text alone, so the approval's
    /// view of it from before the write holds after it.
    fn refusal(&self, file: Option<&str>, decided: &[Stated]) -> Option<String> {
        let Approval {
            id,
            record,
            withdrawn_by,
            text,
            renamed_to,
        } = &self.approval;
        let called = |file: Option<&str>| file.unwrap_or("the main file").to_owned();
        if record.action == ApprovalAction::Withdraw {
            return Some(format!("{id} is a withdrawal"));
        }
        if record.author_user.is_none() {
            return Some(format!(
                "{id} was recorded by an API key, not given in the web interface"
            ));
        }
        if let Some(by) = withdrawn_by {
            return Some(format!(
                "{id} was withdrawn, by {}-A{by}",
                record.document_id
            ));
        }
        if let Some(ApprovedText::Gone(at)) = text {
            return Some(format!(
                "{}, which {id} approves, left the document at revision {at}",
                called(record.file.as_deref())
            ));
        }
        let approves = renamed_to.as_deref().or(record.file.as_deref());
        if approves != file {
            return Some(format!(
                "{id} approves {}, not {}",
                called(approves),
                called(file)
            ));
        }
        let one = match decided {
            [one] => one,
            [] => {
                return Some(
                    "the change states no new decision in approved_by or signed_off_by".to_owned(),
                );
            }
            _ => {
                return Some(
                    "the change states two decisions: make one change for each".to_owned(),
                );
            }
        };
        let request = record.request.as_deref().unwrap_or_default();
        let key = key_of(request);
        if one.key != key {
            return Some(format!(
                "{id} answers \"{request}\", so it goes with {key}, not with {}",
                one.key
            ));
        }
        if let Some(by) = &self.recorded_by {
            return Some(format!("{id} is recorded already, as {by}"));
        }
        (*text != Some(ApprovedText::Unchanged)).then(|| {
            format!(
                "the text of {} changed after {id} approved it",
                called(approves)
            )
        })
    }
}

/// `decided`, what a write states for `file`, following the approval the
/// write `named`, if it named one.
///
/// # Errors
///
/// Returns [`Error::Invalid`] on `approval` when it does not cover them.
pub(super) fn following(
    named: Option<&Named>,
    file: Option<&str>,
    mut decided: Vec<Stated>,
) -> Result<Vec<Stated>, Error> {
    let Some(named) = named else {
        return Ok(decided);
    };
    if let Some(why) = named.refusal(file, &decided) {
        return Err(Error::invalid("approval", why));
    }
    for one in &mut decided {
        one.follows = Some(named.approval.record.number);
    }
    Ok(decided)
}

/// The front matter key that the answer to `request` goes with: the
/// sign-off's for one that begins with "Sign off", in any case, as the
/// planner skill asks for it (AMD01-D-05).
fn key_of(request: &str) -> &'static str {
    const SIGN_OFF: &str = "sign off";
    let asked = request.trim_start();
    let signs_off = asked
        .get(..SIGN_OFF.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(SIGN_OFF))
        && !asked[SIGN_OFF.len()..].starts_with(char::is_alphanumeric);
    let [(approved, _), (signed_off, _)] = STATING;
    if signs_off { signed_off } else { approved }
}
