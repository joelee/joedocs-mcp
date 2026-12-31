//! Editing, removing and restoring comments (JD-137 D-05, D-06). Only a
//! comment's author edits it, matched by API key ID or user ID, never by
//! name. Removing archives the comment's file, keeping its row and its
//! history; restoring brings the file back as it was. Neither is open to
//! an API key: they are for the web interface's users and the
//! administrator's CLI and admin API. Each change is one commit with no
//! document revision.

use std::collections::BTreeMap;
use std::fs;

use super::comments::{
    COMMENT_ACTION_TRAILER, COMMENT_TRAILER, CommentId, InvalidCommentId, comment_message,
    comment_path, render_comment,
};
use super::documents::{sha256, tidy_line};
use super::journal::Journal;
use super::{Actor, Error, Store, begin_write};
use crate::db::{self, CommentRow, DocumentRow};
use crate::document::front_matter;
use crate::history::{Change, Commit, History, Logged};

/// What [`Store::edit_comment`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedComment {
    /// The comment's ID.
    pub comment_id: String,
    /// When, as RFC 3339 text.
    pub edited_at: String,
}

/// What [`Store::remove_comment`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedComment {
    /// The comment's ID.
    pub comment_id: String,
    /// Its document's ID.
    pub document_id: String,
    /// When, as RFC 3339 text.
    pub removed_at: String,
}

/// What [`Store::restore_comment`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredComment {
    /// The comment's ID.
    pub comment_id: String,
    /// Its document's ID.
    pub document_id: String,
    /// When, as RFC 3339 text.
    pub restored_at: String,
}

/// The comment `comment_id` names, its document and its row.
pub(super) fn found(
    conn: &db::Connection,
    comment_id: &str,
) -> Result<(CommentId, DocumentRow, CommentRow), Error> {
    let id: CommentId = comment_id
        .trim()
        .parse()
        .map_err(|e: InvalidCommentId| Error::invalid("comment_id", e.to_string()))?;
    let missing = || Error::CommentNotFound(id.to_string());
    let row = db::get_document(conn, &id.document().to_string())?.ok_or_else(missing)?;
    let comment = db::get_comment(conn, &row.id, id.number())?.ok_or_else(missing)?;
    Ok((id, row, comment))
}

/// Refuses an API key: removal and restore are an administrator's
/// (D-05).
fn admin_only(actor: &Actor) -> Result<(), Error> {
    if actor.key_id().is_some() {
        return Err(Error::CommentDenied(
            "only an administrator can remove or restore a comment, in the web interface, \
             the CLI or the admin API"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The comment file at `path`, which must be the one the index recorded.
pub(super) fn read_comment(
    home: &std::path::Path,
    row: &DocumentRow,
    comment: &CommentRow,
    path: &str,
) -> Result<String, Error> {
    let integrity = || Error::Integrity {
        id: row.id.clone(),
        path: path.to_owned(),
    };
    let bytes = fs::read(home.join(path)).map_err(|_| integrity())?;
    if sha256(&bytes) != comment.content_sha256 {
        return Err(integrity());
    }
    String::from_utf8(bytes).map_err(|_| integrity())
}

impl Store {
    /// Replaces the text of a live comment, for its author only, and marks
    /// it `edited_at` and `edited_by`, in one commit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, empty or unchanged
    /// content or a comment that holds answers (JD-179 D-12), [`Error::CommentNotFound`], [`Error::Archived`] for a
    /// comment of an archived document, [`Error::CommentRemoved`],
    /// [`Error::CommentDenied`] for anyone but its author,
    /// [`Error::Integrity`], [`Error::TooLarge`], and storage errors.
    pub fn edit_comment(
        &mut self,
        actor: &Actor,
        comment_id: &str,
        content: &str,
    ) -> Result<EditedComment, Error> {
        if content.trim().is_empty() {
            return Err(Error::invalid("content", "must not be empty"));
        }
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let (id, row, mut comment) = found(&self.conn, comment_id)?;
        if row.archived_at.is_some() {
            return Err(Error::Archived(row.id));
        }
        if comment.removed_at.is_some() {
            return Err(Error::CommentRemoved(id.to_string()));
        }
        self.check_no_answers(&id.to_string(), &comment)?;
        let by_key =
            comment.author_key.is_some() && comment.author_key.as_deref() == actor.key_id();
        let by_user =
            comment.author_user.is_some() && comment.author_user.as_deref() == actor.user_id();
        if !by_key && !by_user {
            return Err(Error::CommentDenied(format!(
                "only its author can edit comment {id}"
            )));
        }
        let path = comment_path(&row, id.number());
        let text = read_comment(&self.paths.home, &row, &comment, &path)?;
        let parsed = front_matter::parse(&text).map_err(|_| Error::Integrity {
            id: row.id.clone(),
            path: path.clone(),
        })?;
        if parsed.body == content {
            return Err(Error::invalid("content", "is unchanged"));
        }
        let at = self.clock.now();
        let edited_at = crate::clock::format_timestamp(at);
        let mut fields = parsed.fields.clone();
        fields.insert("edited_at".into(), edited_at.clone().into());
        fields.insert("edited_by".into(), actor.name().into());
        let text = render_comment(&fields, content)?;
        let size = text.len() as u64;
        if size > self.settings.max_document_bytes {
            return Err(Error::TooLarge {
                size,
                limit: self.settings.max_document_bytes,
            });
        }
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&self.paths.home.join(&path), text.as_bytes())?;
        let message = comment_message(
            &format!("Edit comment {id}"),
            &id.to_string(),
            "edit",
            actor,
        );
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        comment.edited_at = Some(edited_at.clone());
        comment.edited_by = Some(actor.name().to_owned());
        comment.content_sha256 = sha256(text.as_bytes());
        db::save_comment(&tx, &comment)?;
        db::index_comment(&tx, comment.id, content)?;
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(EditedComment {
            comment_id: id.to_string(),
            edited_at,
        })
    }

    /// Refuses to edit `comment`, whose ID is `id`, when it holds answers
    /// (JD-179 D-12).
    pub(crate) fn check_no_answers(&self, id: &str, comment: &CommentRow) -> Result<(), Error> {
        if !db::is_answer_set(&self.conn, comment.id)? {
            return Ok(());
        }
        Err(Error::invalid(
            "comment_id",
            format!(
                "{id} holds answers, which are not edited: the person who sent them \
                 revokes them and sends them again"
            ),
        ))
    }

    /// Removes a live comment, as an administrator: its file leaves the
    /// vault in one commit (the history keeps it), its row keeps its
    /// number, reply and the removal, and its text leaves the search
    /// index. Its replies stay.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CommentDenied`] for an API key, [`Error::Invalid`]
    /// for a malformed ID or an empty reason, [`Error::CommentNotFound`],
    /// [`Error::Archived`], [`Error::CommentRemoved`],
    /// [`Error::AnswersConflict`] for answers that are neither revoked nor
    /// outdated and never accepted (JD-179 D-12),
    /// [`Error::Integrity`], and storage errors.
    pub fn remove_comment(
        &mut self,
        actor: &Actor,
        comment_id: &str,
        reason: &str,
    ) -> Result<RemovedComment, Error> {
        admin_only(actor)?;
        let reason =
            tidy_line(Some(reason)).ok_or_else(|| Error::invalid("reason", "must not be empty"))?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let (id, row, mut comment) = found(&self.conn, comment_id)?;
        if row.archived_at.is_some() {
            return Err(Error::Archived(row.id));
        }
        if comment.removed_at.is_some() {
            return Err(Error::CommentRemoved(id.to_string()));
        }
        self.check_set_removal(&id, &row)?;
        let path = comment_path(&row, id.number());
        read_comment(&self.paths.home, &row, &comment, &path)?;
        let at = self.clock.now();
        let removed_at = crate::clock::format_timestamp(at);
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.remove(&self.paths.home.join(&path))?;
        let subject = format!("Remove comment {id}: {reason}");
        let message = comment_message(&subject, &id.to_string(), "remove", actor);
        let commit_id = self.history.commit(&Commit {
            paths: vec![path.clone()],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        if let Some(dir) = self.paths.home.join(&path).parent() {
            let _ = fs::remove_dir(dir);
        }
        comment.removed_at = Some(removed_at.clone());
        comment.removed_by = Some(actor.name().to_owned());
        comment.removed_reason = Some(reason);
        db::save_comment(&tx, &comment)?;
        db::unindex_comment(&tx, comment.id)?;
        db::set_answers(&tx, comment.id, None)?;
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(RemovedComment {
            comment_id: id.to_string(),
            document_id: row.id,
            removed_at,
        })
    }

    /// Restores a removed comment, as an administrator: the same number,
    /// text and front matter as when it was removed, in one commit, and
    /// searchable again.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CommentDenied`] for an API key, [`Error::Invalid`]
    /// for a malformed ID or a comment that is not removed,
    /// [`Error::CommentNotFound`], [`Error::Archived`] for a comment of an
    /// archived document, [`Error::Integrity`] when a file the index does
    /// not know holds its path, and storage errors.
    pub fn restore_comment(
        &mut self,
        actor: &Actor,
        comment_id: &str,
    ) -> Result<RestoredComment, Error> {
        admin_only(actor)?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let (id, row, mut comment) = found(&self.conn, comment_id)?;
        if row.archived_at.is_some() {
            return Err(Error::Archived(row.id));
        }
        if comment.removed_at.is_none() {
            return Err(Error::invalid(
                "comment_id",
                format!("comment {id} is not removed"),
            ));
        }
        let path = comment_path(&row, id.number());
        let full = self.paths.home.join(&path);
        if full.exists() {
            return Err(Error::Integrity { id: row.id, path });
        }
        let text = removed_text(self.history.as_ref(), &id, &row, &comment)?;
        let parsed = front_matter::parse(&text).map_err(|_| Error::Integrity {
            id: row.id.clone(),
            path: path.clone(),
        })?;
        let set = super::answers::set_in(&parsed.fields).map_err(|_| Error::Integrity {
            id: row.id.clone(),
            path: path.clone(),
        })?;
        let at = self.clock.now();
        let restored_at = crate::clock::format_timestamp(at);
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&full, text.as_bytes())?;
        let message = comment_message(
            &format!("Restore comment {id}"),
            &id.to_string(),
            "restore",
            actor,
        );
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        comment.removed_at = None;
        comment.removed_by = None;
        comment.removed_reason = None;
        db::save_comment(&tx, &comment)?;
        db::index_comment(&tx, comment.id, parsed.body)?;
        if let Some(set) = &set {
            db::set_answers(&tx, comment.id, Some(&set.answers))?;
        }
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(RestoredComment {
            comment_id: id.to_string(),
            document_id: row.id,
            restored_at,
        })
    }

    /// The text of removed comment `comment_id` as it was when removed,
    /// from the history, for the web interface's Restore dialog.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID or a comment that is
    /// not removed, [`Error::CommentNotFound`], [`Error::Integrity`], and
    /// storage errors.
    pub fn removed_comment_text(&self, comment_id: &str) -> Result<String, Error> {
        let (id, row, comment) = found(&self.conn, comment_id)?;
        if comment.removed_at.is_none() {
            return Err(Error::invalid(
                "comment_id",
                format!("comment {id} is not removed"),
            ));
        }
        removed_text(self.history.as_ref(), &id, &row, &comment)
    }

    /// The text of every removed comment of document `document_id`, by
    /// number, each as [`Store::removed_comment_text`] gives it, from one
    /// pass over the history (JD-137 AMD01-REQ-05): the Comments tab's
    /// Restore dialogs. A comment whose text cannot be read has its error;
    /// with no removed comment, the history is not read.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], and history and storage errors.
    pub fn removed_comment_texts(
        &self,
        document_id: &str,
    ) -> Result<BTreeMap<u64, Result<String, Error>>, Error> {
        let id = super::documents::parse_id(document_id)?;
        let row = db::get_document(&self.conn, &id.to_string())?
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let removed: Vec<CommentRow> = db::document_comments(&self.conn, &row.id)?
            .into_iter()
            .filter(|comment| comment.removed_at.is_some())
            .collect();
        if removed.is_empty() {
            return Ok(BTreeMap::new());
        }
        // Each comment's latest removal: the log is oldest first.
        let log = self.history.log()?;
        let mut latest: BTreeMap<u64, &Logged> = BTreeMap::new();
        for commit in log.iter().rev() {
            if latest.len() == removed.len() {
                break;
            }
            for comment in &removed {
                if !latest.contains_key(&comment.number)
                    && is_removal_of(commit, &comment_id_of(&row, comment.number))
                {
                    latest.insert(comment.number, commit);
                }
            }
        }
        Ok(removed
            .iter()
            .map(|comment| {
                let removal = latest.get(&comment.number).copied();
                let text = text_before(self.history.as_ref(), removal, &row, comment);
                (comment.number, text)
            })
            .collect())
    }
}

/// The ID of comment `number` of `row`, as its commits' trailer names it.
fn comment_id_of(row: &DocumentRow, number: u64) -> String {
    format!("{}-{number}", row.id)
}

/// Whether `commit` removed comment `wanted` (its ID).
fn is_removal_of(commit: &Logged, wanted: &str) -> bool {
    commit.trailer(COMMENT_TRAILER) == Some(wanted)
        && commit.trailer(COMMENT_ACTION_TRAILER) == Some("remove")
}

/// The file of comment `id` as it was just before its latest removal,
/// which must hash as its row says.
fn removed_text(
    history: &dyn History,
    id: &CommentId,
    row: &DocumentRow,
    comment: &CommentRow,
) -> Result<String, Error> {
    let wanted = id.to_string();
    let log = history.log()?;
    let removal = log
        .iter()
        .rev()
        .find(|commit| is_removal_of(commit, &wanted));
    text_before(history, removal, row, comment)
}

/// The file of `comment` just before `removal`, its latest removal, which
/// must hash as its row says.
fn text_before(
    history: &dyn History,
    removal: Option<&Logged>,
    row: &DocumentRow,
    comment: &CommentRow,
) -> Result<String, Error> {
    let integrity = |path: String| Error::Integrity {
        id: row.id.clone(),
        path,
    };
    let removal = removal.ok_or_else(|| integrity(comment_path(row, comment.number)))?;
    let (_, path) = removal
        .changes
        .iter()
        .find(|(change, _)| *change == Change::Deleted)
        .ok_or_else(|| integrity(comment_path(row, comment.number)))?;
    let bytes = history.show(&format!("{}^", removal.id), path)?;
    if sha256(&bytes) != comment.content_sha256 {
        return Err(integrity(path.clone()));
    }
    String::from_utf8(bytes).map_err(|_| integrity(path.clone()))
}
