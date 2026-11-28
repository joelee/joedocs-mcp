//! Marks a signed-in user puts on documents (`user_marks`, JD-84): private
//! to the user, such as `starred`.

use rusqlite::{Connection, params};

/// Sets `mark` on `document_id` for `user_id`, at `at`; setting it again
/// changes nothing.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_mark(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
    mark: &str,
    at: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO user_marks (user_id, mark, document_id, set_at) VALUES (?1, ?2, ?3, ?4)",
        params![user_id, mark, document_id, at],
    )?;
    Ok(())
}

/// Clears `mark` on `document_id` for `user_id`.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_mark(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
    mark: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM user_marks WHERE user_id = ?1 AND mark = ?2 AND document_id = ?3",
        params![user_id, mark, document_id],
    )?;
    Ok(())
}

/// The documents `user_id` has put `mark` on, by ID.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn marked_documents(
    conn: &Connection,
    user_id: &str,
    mark: &str,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT document_id FROM user_marks WHERE user_id = ?1 AND mark = ?2 ORDER BY document_id",
    )?;
    let ids = stmt.query_map(params![user_id, mark], |row| row.get(0))?;
    ids.collect()
}

/// Clears every mark of `user_id`, as removing the user does.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_marks_of(conn: &Connection, user_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM user_marks WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(())
}
