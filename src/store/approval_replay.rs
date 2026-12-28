//! Replaying approvals for `reindex` (JD-173 D-15): each approval commit,
//! and the approval files a folder move, an archive or an unarchive
//! carries, then the `approvals` rows.

use std::collections::{BTreeMap, HashSet};

use super::Error;
use super::approvals::{APPROVAL_TRAILER, APPROVALS_DIR, ApprovalId, InvalidApprovalId};
use crate::db::ApprovalRow;
use crate::history::{Change, History, Logged};

/// A document's approval records, as replayed so far: by number, the commit
/// and the vault path of each one's file.
#[derive(Debug, Default)]
pub(super) struct Approvals(BTreeMap<u64, (String, String)>);

fn bad(commit: &Logged, message: impl Into<String>) -> Error {
    Error::Rebuild {
        commit: commit.id.clone(),
        message: message.into(),
    }
}

/// The approval record a commit names.
pub(super) fn named(commit: &Logged) -> Result<ApprovalId, Error> {
    commit
        .trailer(APPROVAL_TRAILER)
        .ok_or_else(|| bad(commit, format!("no {APPROVAL_TRAILER} trailer")))?
        .parse()
        .map_err(|e: InvalidApprovalId| bad(commit, e.to_string()))
}

/// Applies one approval commit to `approvals`, of a document whose folder
/// is `folder`: it adds the next record's file and changes nothing else.
pub(super) fn replay(
    approvals: &mut Approvals,
    commit: &Logged,
    id: &ApprovalId,
    folder: &str,
) -> Result<(), Error> {
    let number = id.number();
    let last = last(approvals);
    if number <= last {
        return Err(bad(
            commit,
            format!("{id} is not above the document's last approval number, {last}"),
        ));
    }
    let path = format!("{folder}/{APPROVALS_DIR}/{number}.md");
    if commit.changes != [(Change::Added, path.clone())] {
        return Err(bad(
            commit,
            format!("{id} must add {path} and change nothing else"),
        ));
    }
    approvals.0.insert(number, (commit.id.clone(), path));
    Ok(())
}

/// The highest number given (0 for none).
pub(super) fn last(approvals: &Approvals) -> u64 {
    approvals.0.keys().next_back().copied().unwrap_or(0)
}

/// Claims the approval files a document revision's commit carries, from the
/// folder it left, `old`, or in the document's folder, `new`, as
/// `comment_replay::claim` does for comments.
pub(super) fn claim(
    approvals: &mut Approvals,
    commit: &Logged,
    (old, new): (Option<&str>, &str),
    named: &mut HashSet<String>,
) {
    for (number, content) in &mut approvals.0 {
        for folder in old.into_iter().chain([new]) {
            let path = format!("{folder}/{APPROVALS_DIR}/{number}.md");
            match commit.changes.iter().find(|(_, p)| *p == path) {
                // An approval is never edited, by the server or by hand.
                None | Some((Change::Modified, _)) => {}
                Some((change, _)) => {
                    if *change == Change::Added {
                        *content = (commit.id.clone(), path.clone());
                    }
                    named.insert(path);
                }
            }
        }
    }
}

/// The rows of `approvals`, of document `id`, read from their files.
pub(super) fn rebuild(
    history: &dyn History,
    id: &str,
    approvals: Approvals,
) -> Result<Vec<ApprovalRow>, Error> {
    approvals
        .0
        .into_iter()
        .map(|(number, (commit, path))| {
            let fail = |message: &str| Error::Rebuild {
                commit: commit.clone(),
                message: format!("{path} {message}"),
            };
            let bytes = history.show(&commit, &path)?;
            let text = String::from_utf8(bytes).map_err(|_| fail("is not UTF-8"))?;
            super::approvals::read_record(id, number, &text).map_err(|e| fail(&e))
        })
        .collect()
}
