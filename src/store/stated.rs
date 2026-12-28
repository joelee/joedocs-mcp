//! Approvals an API key states in a document (JD-173 D-16, D-17): a key's
//! write that names an approver in the front matter is recorded, right
//! after the revision it made. The record says which key wrote which name;
//! who the person was, `JoeDocs` cannot know.

use serde_json::Value;

use super::approvals::ApprovedText;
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
            follows: self.repeated(&row.id, file)?,
            ..ApprovalRow::default()
        };
        self.record_approval_locked(actor, &row, record)?;
        Ok(())
    }

    /// The user's approval that a key's record of `file`, as it is now,
    /// repeats: the latest of the same file that stands, has the same text,
    /// and that no record repeats yet (D-17).
    fn repeated(&self, id: &str, file: Option<&str>) -> Result<Option<u64>, Error> {
        let approvals = self.approvals(id)?;
        let taken: Vec<u64> = approvals
            .iter()
            .filter_map(|approval| approval.record.follows)
            .collect();
        Ok(approvals
            .iter()
            .rev()
            .find(|approval| {
                let now = approval
                    .renamed_to
                    .as_deref()
                    .or(approval.record.file.as_deref());
                approval.stands()
                    && approval.record.author_user.is_some()
                    && approval.text == Some(ApprovedText::Unchanged)
                    && now == file
                    && !taken.contains(&approval.record.number)
            })
            .map(|approval| approval.record.number))
    }
}
