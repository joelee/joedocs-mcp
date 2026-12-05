//! Marks a signed-in user puts on documents (JD-84 REQ-11), such as
//! [`STARRED`]: private to the user, kept in the database only. They are
//! not part of a document, so no revision, history commit or search entry
//! is written, and they are never shown to another user or to agents.

use super::documents::{document_info, live_row, parse_id};
use super::{DocumentInfo, Error, Store};
use crate::db;

/// The mark a user's star is.
pub const STARRED: &str = "starred";

/// The mark a document the user opened carries, its time when they last
/// opened it (JD-88 REQ-03).
pub const VIEWED: &str = "viewed";

/// How many recently viewed documents a user keeps (JD-83 Q-03).
pub const RECENT_VIEWS: u64 = 5;

impl Store {
    /// Sets (`on`) or clears `mark` on the live document `id` for the user
    /// `user_id`. Setting a mark already set, or clearing one not set,
    /// changes nothing. Returns the document's ID as stored.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad ID, [`Error::NotFound`] and
    /// [`Error::Archived`] for a document that is not live, and database
    /// errors.
    pub fn set_mark(&self, user_id: &str, id: &str, mark: &str, on: bool) -> Result<String, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        if on {
            db::set_mark(&self.conn, user_id, &row.id, mark, &self.now())?;
        } else {
            db::clear_mark(&self.conn, user_id, &row.id, mark)?;
        }
        Ok(row.id)
    }

    /// Which of `ids` (the documents a page lists) `user_id` has put
    /// `mark` on, sorted.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn marked_among(
        &self,
        user_id: &str,
        mark: &str,
        ids: &[String],
    ) -> Result<Vec<String>, Error> {
        Ok(db::marked_among(&self.conn, user_id, mark, ids)?)
    }

    /// Records that `user_id` opened the live document `id` now: it
    /// becomes their most recently viewed, and only their
    /// [`RECENT_VIEWS`] latest are kept. No revision, commit or audit row
    /// is written.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad ID, [`Error::NotFound`] and
    /// [`Error::Archived`] for a document that is not live, and database
    /// errors.
    pub fn record_view(&self, user_id: &str, id: &str) -> Result<(), Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        db::record_latest(
            &self.conn,
            user_id,
            &row.id,
            VIEWED,
            &self.now(),
            RECENT_VIEWS,
        )?;
        Ok(())
    }

    /// The live documents `user_id` has put `mark` on, most recently
    /// marked first, at most `limit`, of the `projects` named or of every
    /// project for `None` (the limit applies after the projects). Archived
    /// ones are left out (their marks are kept for a restore).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn marked_by(
        &self,
        user_id: &str,
        mark: &str,
        projects: Option<&[String]>,
        limit: u64,
    ) -> Result<Vec<DocumentInfo>, Error> {
        let mut docs = Vec::new();
        for id in db::marked_by(&self.conn, user_id, mark, projects, limit)? {
            let row = live_row(&self.conn, &parse_id(&id)?)?;
            docs.push(document_info(&self.conn, &row)?);
        }
        Ok(docs)
    }

    /// How many live documents of `project` `user_id` has put `mark` on
    /// (the Project page's Starred count).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn count_marked_in(&self, user_id: &str, mark: &str, project: &str) -> Result<u64, Error> {
        Ok(db::count_marked_in(&self.conn, user_id, mark, project)?)
    }

    /// Whether `user_id` has put `mark` on the document `id`, archived or
    /// not.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn has_mark(&self, user_id: &str, id: &str, mark: &str) -> Result<bool, Error> {
        Ok(db::has_mark(&self.conn, user_id, id, mark)?)
    }
}
