//! What `JoeDocs` keeps in a document's folder beside the document's own
//! files: its comments (`~comments/`, JD-137) and its approvals
//! (`~approvals/`, JD-173). Each is a file written in a commit of its own,
//! with no revision of the document, and all of them are checked before a
//! write, move with the folder, and leave and come back with an archived
//! document.

use std::collections::HashSet;
use std::path::Path;

use super::Error;
use super::approvals::APPROVALS_DIR;
use super::comments::COMMENTS_DIR;
use super::documents::{integrity, sha256};
use super::files::{folder, vault_path};
use crate::db::{self, DocumentRow};
use crate::document::front_matter;
use crate::history::History;

/// One file kept beside a document.
pub(super) struct Beside {
    /// Its path in the document's folder, without `.md`.
    pub(super) name: String,
    /// Its SHA-256 as the index recorded it.
    pub(super) content_sha256: Vec<u8>,
    /// The `comments` row it belongs to, when it is a comment.
    comment: Option<i64>,
}

impl Beside {
    /// Its vault path, in `row`'s folder.
    pub(super) fn path(&self, row: &DocumentRow) -> String {
        vault_path(row, &self.name)
    }

    /// Whether `bytes` is the file the index recorded.
    pub(super) fn holds(&self, bytes: &[u8]) -> bool {
        sha256(bytes) == self.content_sha256
    }
}

/// The approvals of `row`, as files beside it.
pub(super) fn approvals(
    conn: &db::Connection,
    row: &DocumentRow,
) -> Result<impl Iterator<Item = Beside> + use<>, Error> {
    Ok(db::document_approvals(conn, &row.id)?
        .into_iter()
        .map(|approval| Beside {
            name: format!("{APPROVALS_DIR}/{}", approval.number),
            content_sha256: approval.content_sha256,
            comment: None,
        }))
}

/// Every file kept beside `row`: its live comments, then its approvals.
pub(super) fn all(conn: &db::Connection, row: &DocumentRow) -> Result<Vec<Beside>, Error> {
    let comments = super::comments::live_comments(conn, row)?
        .into_iter()
        .map(|(comment, _)| Beside {
            name: format!("{COMMENTS_DIR}/{}", comment.number),
            content_sha256: comment.content_sha256,
            comment: Some(comment.id),
        });
    Ok(comments.chain(approvals(conn, row)?).collect())
}

/// Refuses to go on when a file kept beside `row` is not the one the index
/// recorded (changed, removed or unreadable outside the server), or when
/// its approvals have one the index does not know, which `check` reports
/// (JD-173 AMD01-REQ-06).
pub(super) fn verify(conn: &db::Connection, home: &Path, row: &DocumentRow) -> Result<(), Error> {
    let refused = |path: String| {
        Err(Error::Integrity {
            id: row.id.clone(),
            path,
        })
    };
    let mut known = HashSet::new();
    for file in all(conn, row)? {
        let path = file.path(row);
        if !std::fs::read(home.join(&path)).is_ok_and(|bytes| file.holds(&bytes)) {
            return refused(path);
        }
        known.insert(path);
    }
    let folder = format!("{}/{APPROVALS_DIR}", folder(row));
    let mut there = Vec::new();
    if home.join(&folder).exists() {
        super::check::walk(&home.join(&folder), &format!("{folder}/"), &mut there)?;
    }
    there.sort();
    there
        .into_iter()
        .find(|path| !known.contains(path))
        .map_or(Ok(()), refused)
}

/// Brings back the live comments and the approvals of `then`, the document
/// as archived, into the folder of the restored document, `scope.row`, as
/// they were when it was archived (JD-137 D-12): writes each through the
/// pending journal, adds its path to the pending paths, and puts the
/// comments' text back in the search index.
pub(super) fn bring_back(
    scope: &super::folders::Scope<'_>,
    history: &dyn History,
    then: &DocumentRow,
    pending: &mut super::folders::Pending,
) -> Result<(), Error> {
    let (conn, home) = (scope.conn, scope.home);
    let super::folders::Pending { journal, paths, .. } = pending;
    let files = all(conn, then)?;
    if files.is_empty() {
        return Ok(());
    }
    let archive =
        db::get_revision(conn, &then.id, then.revision)?.ok_or_else(|| integrity(then))?;
    let before = format!("{}^", archive.commit_id);
    for file in files {
        let old = file.path(then);
        let bytes = history.show(&before, &old)?;
        if !file.holds(&bytes) {
            return Err(Error::Integrity {
                id: then.id.clone(),
                path: old,
            });
        }
        let new = file.path(scope.row);
        super::vault::refuse_unknown(home, &new)?;
        journal.write(&home.join(&new), &bytes)?;
        if let Some(comment) = file.comment {
            let text = String::from_utf8(bytes).map_err(|_| integrity(then))?;
            let parsed = front_matter::parse(&text).map_err(|_| integrity(then))?;
            db::index_comment(conn, comment, parsed.body)?;
        }
        paths.push(new);
    }
    Ok(())
}
