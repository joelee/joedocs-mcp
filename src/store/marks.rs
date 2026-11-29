//! Marks a signed-in user puts on documents (JD-84 REQ-11), such as
//! [`STARRED`]: private to the user, kept in the database only. They are
//! not part of a document, so no revision, history commit or search entry
//! is written, and they are never shown to another user or to agents.

use super::documents::{live_row, parse_id};
use super::{Error, Store};
use crate::db;

/// The mark a user's star is.
pub const STARRED: &str = "starred";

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
