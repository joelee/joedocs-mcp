//! Replaying comments for `reindex` (JD-137 D-03, D-22): each comment
//! commit, and the comment files a folder move, an archive or an
//! unarchive carries, then the `comments` rows and their search entries.

use std::collections::{BTreeMap, HashSet};

use super::Error;
use super::answers::set_in;
use super::comments::{COMMENT_ACTION_TRAILER, COMMENT_TRAILER, COMMENTS_DIR, CommentId};
use super::documents::sha256;
use crate::db::{self, AnswerSetRow, CommentRow};
use crate::document::front_matter;
use crate::history::{Change, History, Logged};

/// A document's comments, as replayed so far.
#[derive(Debug, Default)]
pub(super) struct Comments {
    /// By number, removed ones included.
    pub(super) by_number: BTreeMap<u64, ReplayComment>,
    /// The highest number given.
    pub(super) last: u64,
    /// The comment commits so far, for the order sets of answers were sent
    /// and revoked in.
    commits: usize,
}

/// One comment, as replayed so far.
#[derive(Debug)]
pub(super) struct ReplayComment {
    /// Position among every comment added, in history order, so the
    /// rebuilt rows get the IDs the live store gave them.
    order: usize,
    number: u64,
    /// Commit and vault path of its latest content.
    content: (String, String),
    /// Time, name and reason, while removed.
    removed: Option<(String, String, String)>,
    /// Which comment commit of the document added it, and which one revoked
    /// its answers.
    added: usize,
    revoked: Option<usize>,
}

/// A comment ready to insert, with its text when it is searchable.
pub(super) struct RebuiltComment {
    pub(super) order: usize,
    pub(super) row: CommentRow,
    pub(super) body: Option<String>,
    /// The answers it holds, if any, and whether they were given to be
    /// read: not those of a removed comment.
    pub(super) set: Option<AnswerSetRow>,
}

impl RebuiltComment {
    /// Adds it to the index, with what it holds.
    pub(super) fn index(self, conn: &db::Connection) -> Result<(), Error> {
        let id = db::insert_comment(conn, &self.row)?;
        if let Some(body) = &self.body {
            db::index_comment(conn, id, body)?;
        }
        let Some(set) = self.set else {
            return Ok(());
        };
        let set = AnswerSetRow { comment: id, ..set };
        db::insert_answer_set(conn, &set, self.row.removed_at.is_some())?;
        let last = set.revoked.map_or(set.sent_seq, |(_, seq)| seq);
        let document = &self.row.document_id;
        if last > db::last_answers_seq(conn, document)? {
            db::set_last_answers_seq(conn, document, last)?;
        }
        Ok(())
    }
}

fn bad(commit: &Logged, message: impl Into<String>) -> Error {
    Error::Rebuild {
        commit: commit.id.clone(),
        message: message.into(),
    }
}

/// The comment a comment commit names, and what it did.
pub(super) fn named(commit: &Logged) -> Result<(CommentId, &str), Error> {
    let id = commit
        .trailer(COMMENT_TRAILER)
        .ok_or_else(|| bad(commit, format!("no {COMMENT_TRAILER} trailer")))?;
    let id: CommentId = id
        .parse()
        .map_err(|e: super::comments::InvalidCommentId| bad(commit, e.to_string()))?;
    let action = commit
        .trailer(COMMENT_ACTION_TRAILER)
        .ok_or_else(|| bad(commit, format!("no {COMMENT_ACTION_TRAILER} trailer")))?;
    Ok((id, action))
}

/// Applies one comment commit to `comments`, of a document whose folder is
/// `folder`. `created` counts the comments added so far.
pub(super) fn replay(
    comments: &mut Comments,
    commit: &Logged,
    (id, action): (&CommentId, &str),
    folder: &str,
    created: &mut usize,
) -> Result<(), Error> {
    let number = id.number();
    let path = format!("{folder}/{COMMENTS_DIR}/{number}.md");
    let only =
        |change: Change| commit.changes.len() == 1 && commit.changes[0] == (change, path.clone());
    comments.commits += 1;
    let step = comments.commits;
    match action {
        "add" => {
            if number <= comments.last {
                return Err(bad(
                    commit,
                    format!(
                        "{id} is not above the document's last comment number, {}",
                        comments.last
                    ),
                ));
            }
            if !only(Change::Added) {
                return Err(bad(
                    commit,
                    format!("adding {id} must add {path} and nothing else"),
                ));
            }
            comments.last = number;
            comments.by_number.insert(
                number,
                ReplayComment {
                    order: *created,
                    number,
                    content: (commit.id.clone(), path),
                    removed: None,
                    added: step,
                    revoked: None,
                },
            );
            *created += 1;
            Ok(())
        }
        "edit" | "remove" | "restore" | "accept" | "return" | "revoke" => {
            let comment = comments
                .by_number
                .get_mut(&number)
                .ok_or_else(|| bad(commit, format!("{id} was never added")))?;
            let (change, removed) = match action {
                "remove" => (Change::Deleted, true),
                "restore" => (Change::Added, false),
                _ => (Change::Modified, false),
            };
            if comment.removed.is_some() != (action == "restore") {
                return Err(bad(
                    commit,
                    format!("the {action} of {id} does not fit how it stands"),
                ));
            }
            if !only(change) {
                return Err(bad(
                    commit,
                    format!("the {action} of {id} must change {path} and nothing else"),
                ));
            }
            if action == "revoke" {
                comment.revoked = Some(step);
            }
            if removed {
                let reason = commit
                    .subject
                    .strip_prefix(&format!("Remove comment {id}: "))
                    .unwrap_or(&commit.subject);
                comment.removed = Some((
                    crate::clock::format_timestamp(commit.at),
                    commit.author.clone(),
                    reason.to_owned(),
                ));
            } else {
                comment.removed = None;
                comment.content = (commit.id.clone(), path);
            }
            Ok(())
        }
        other => Err(bad(
            commit,
            format!(
                "the comment action {other} is not known to JoeDocs {}",
                env!("CARGO_PKG_VERSION")
            ),
        )),
    }
}

/// Claims the live comment files a document revision's commit changes in
/// the document's folder, `new`, or the folder it left, `old`: a move, an
/// archive or an unarchive carries them. Each is added to `named`, and a
/// file the commit adds is the comment's content from then on.
pub(super) fn claim(
    comments: &mut Comments,
    commit: &Logged,
    (old, new): (Option<&str>, &str),
    named: &mut HashSet<String>,
) {
    for comment in comments.by_number.values_mut() {
        if comment.removed.is_some() {
            continue;
        }
        let name = format!("{COMMENTS_DIR}/{}.md", comment.number);
        for folder in old.into_iter().chain([new]) {
            let path = format!("{folder}/{name}");
            if let Some((change, _)) = commit.changes.iter().find(|(_, p)| *p == path) {
                if *change != Change::Deleted {
                    comment.content = (commit.id.clone(), path.clone());
                }
                named.insert(path);
            }
        }
    }
}

/// The rows of `comments`, of document `id`, read from each one's latest
/// content. Live comments of a live document are searchable.
pub(super) fn rebuild(
    history: &dyn History,
    id: &str,
    comments: Comments,
    archived: bool,
) -> Result<Vec<RebuiltComment>, Error> {
    let mut rebuilt = Vec::with_capacity(comments.by_number.len());
    // Where the sets were sent and revoked among the comment commits, to
    // count them as the live store did.
    let mut positions = Vec::new();
    for comment in comments.by_number.into_values() {
        let (commit, path) = &comment.content;
        let fail = |message: String| Error::Rebuild {
            commit: commit.clone(),
            message,
        };
        let bytes = history.show(commit, path)?;
        let text = String::from_utf8(bytes).map_err(|_| fail(format!("{path} is not UTF-8")))?;
        let parsed = front_matter::parse(&text).map_err(|e| fail(format!("{path}: {}", e.0)))?;
        let text_of = |key: &str| {
            parsed
                .fields
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let required = |key: &str| {
            text_of(key).ok_or_else(|| fail(format!("{path} has no {key} in its front matter")))
        };
        let reply_to = text_of("reply_to")
            .map(|reply| {
                reply
                    .parse::<CommentId>()
                    .map(|reply| reply.number())
                    .map_err(|e| fail(format!("{path}: reply_to {e}")))
            })
            .transpose()?;
        let (removed_at, removed_by, removed_reason) = match comment.removed {
            Some((at, by, reason)) => (Some(at), Some(by), Some(reason)),
            None => (None, None, None),
        };
        let searchable = removed_at.is_none() && !archived;
        let set = set_in(&parsed.fields).map_err(|e| fail(format!("{path}: {e}")))?;
        if set.is_some() {
            positions.push((comment.added, rebuilt.len(), false));
            positions.extend(comment.revoked.map(|at| (at, rebuilt.len(), true)));
        }
        rebuilt.push(RebuiltComment {
            order: comment.order,
            row: CommentRow {
                id: 0,
                document_id: id.to_owned(),
                number: comment.number,
                reply_to,
                author: required("created_by")?,
                author_key: text_of("created_by_key"),
                author_user: text_of("created_by_user"),
                client: required("client")?,
                created_at: required("created")?,
                edited_at: text_of("edited_at"),
                edited_by: text_of("edited_by"),
                content_sha256: sha256(text.as_bytes()),
                removed_at,
                removed_by,
                removed_reason,
            },
            body: searchable.then(|| parsed.body.to_owned()),
            set,
        });
    }
    positions.sort_unstable();
    for (seq, (_, at, revoked)) in (1..).zip(positions) {
        let Some(set) = &mut rebuilt[at].set else {
            continue;
        };
        match &mut set.revoked {
            Some((_, position)) if revoked => *position = seq,
            _ => set.sent_seq = seq,
        }
    }
    Ok(rebuilt)
}
