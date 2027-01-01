//! Queries for comments (JD-137 D-01): `comments`, `comment_fts` and each
//! document's `last_comment_seq`.

use rusqlite::{Connection, OptionalExtension as _, Row, params};

/// One comment, live or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentRow {
    /// Row ID; also the comment's `comment_fts` rowid. Ignored by
    /// [`insert_comment`], which returns the new one.
    pub id: i64,
    /// The document's ID.
    pub document_id: String,
    /// The comment's number in its document, from 1.
    pub number: u64,
    /// The number of the comment this one answers.
    pub reply_to: Option<u64>,
    /// The author's name when it was written: a key's or a user's.
    pub author: String,
    /// The author's API key ID.
    pub author_key: Option<String>,
    /// The author's user ID.
    pub author_user: Option<String>,
    /// The MCP client, or `web`.
    pub client: String,
    /// Creation time.
    pub created_at: String,
    /// Time of the last edit.
    pub edited_at: Option<String>,
    /// Who made the last edit.
    pub edited_by: Option<String>,
    /// SHA-256 of the comment's file as last written.
    pub content_sha256: Vec<u8>,
    /// Removal time, while removed.
    pub removed_at: Option<String>,
    /// Who removed it.
    pub removed_by: Option<String>,
    /// Why.
    pub removed_reason: Option<String>,
}

const COLUMNS: &str = "id, document_id, number, reply_to, author, author_key, author_user, \
     client, created_at, edited_at, edited_by, content_sha256, removed_at, removed_by, \
     removed_reason";

fn from_row(row: &Row<'_>) -> rusqlite::Result<CommentRow> {
    Ok(CommentRow {
        id: row.get(0)?,
        document_id: row.get(1)?,
        number: row.get(2)?,
        reply_to: row.get(3)?,
        author: row.get(4)?,
        author_key: row.get(5)?,
        author_user: row.get(6)?,
        client: row.get(7)?,
        created_at: row.get(8)?,
        edited_at: row.get(9)?,
        edited_by: row.get(10)?,
        content_sha256: row.get(11)?,
        removed_at: row.get(12)?,
        removed_by: row.get(13)?,
        removed_reason: row.get(14)?,
    })
}

/// Adds `row`, returning its row ID.
///
/// # Errors
///
/// Returns SQLite errors, such as a number the document already has.
pub fn insert_comment(conn: &Connection, row: &CommentRow) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO comments (document_id, number, reply_to, author, author_key, author_user,
             client, created_at, edited_at, edited_by, content_sha256, removed_at, removed_by,
             removed_reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            row.document_id,
            row.number,
            row.reply_to,
            row.author,
            row.author_key,
            row.author_user,
            row.client,
            row.created_at,
            row.edited_at,
            row.edited_by,
            row.content_sha256,
            row.removed_at,
            row.removed_by,
            row.removed_reason,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Comment `number` of document `document_id`, live or removed.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn get_comment(
    conn: &Connection,
    document_id: &str,
    number: u64,
) -> rusqlite::Result<Option<CommentRow>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM comments WHERE document_id = ?1 AND number = ?2"),
        params![document_id, number],
        from_row,
    )
    .optional()
}

/// Every comment of `document_id`, live and removed, oldest first.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn document_comments(
    conn: &Connection,
    document_id: &str,
) -> rusqlite::Result<Vec<CommentRow>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM comments WHERE document_id = ?1 ORDER BY number"
    ))?;
    statement.query_map([document_id], from_row)?.collect()
}

/// The highest comment number `document_id` has given (0 for none).
///
/// # Errors
///
/// Returns SQLite errors, and `QueryReturnedNoRows` for no such document.
pub fn last_comment_seq(conn: &Connection, document_id: &str) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT last_comment_seq FROM documents WHERE id = ?1",
        [document_id],
        |row| row.get(0),
    )
}

/// The last revision, and the last comment and approval numbers, of
/// `document_id` from before `time`; 0 for none.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn last_before(
    conn: &Connection,
    document_id: &str,
    time: &str,
) -> rusqlite::Result<(u64, u64, u64, u64)> {
    conn.query_row(
        "SELECT
             (SELECT coalesce(max(revision), 0) FROM revisions
              WHERE document_id = ?1 AND created_at < ?2),
             (SELECT coalesce(max(number), 0) FROM comments
              WHERE document_id = ?1 AND created_at < ?2),
             (SELECT coalesce(max(number), 0) FROM approvals
              WHERE document_id = ?1 AND created_at < ?2),
             (SELECT coalesce(max(CASE WHEN revoked_at < ?2 THEN revoked_seq ELSE sent_seq END), 0)
              FROM answer_sets JOIN comments ON comments.id = answer_sets.comment_id
              WHERE document_id = ?1 AND created_at < ?2)",
        [document_id, time],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
}

/// Records `seq` as the highest comment number `document_id` has given.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn set_last_comment_seq(
    conn: &Connection,
    document_id: &str,
    seq: u64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE documents SET last_comment_seq = ?2 WHERE id = ?1",
        params![document_id, seq],
    )?;
    Ok(())
}

/// Puts the text of comment row `id` in the full-text index, and its
/// links in the links table (JD-138 D-03).
///
/// # Errors
///
/// Returns SQLite errors.
pub fn index_comment(conn: &Connection, id: i64, body: &str) -> rusqlite::Result<()> {
    unindex_comment(conn, id)?;
    conn.execute(
        "INSERT INTO comment_fts (rowid, body) VALUES (?1, ?2)",
        params![id, body],
    )?;
    super::links::index_comment_links(conn, id, body)
}

/// Takes comment row `id` out of the full-text index and the links table.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn unindex_comment(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM comment_fts WHERE rowid = ?1", [id])?;
    super::links::unindex_comment_links(conn, id)
}

/// Saves the parts of `row` that change after it is added: its edit, its
/// file's hash and its removal.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn save_comment(conn: &Connection, row: &CommentRow) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE comments SET edited_at = ?2, edited_by = ?3, content_sha256 = ?4,
             removed_at = ?5, removed_by = ?6, removed_reason = ?7
         WHERE id = ?1",
        params![
            row.id,
            row.edited_at,
            row.edited_by,
            row.content_sha256,
            row.removed_at,
            row.removed_by,
            row.removed_reason,
        ],
    )?;
    Ok(())
}

/// How many live comments (removed ones not counted) each of
/// `document_ids` has, for the documents that have any (JD-138 D-11): one
/// grouped query, served by the `UNIQUE (document_id, number)` index.
/// Callers keep `document_ids` well under SQLite's limit on bound values.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn live_comment_counts(
    conn: &Connection,
    document_ids: &[String],
) -> rusqlite::Result<Vec<(String, u64)>> {
    if document_ids.is_empty() {
        return Ok(Vec::new());
    }
    let places = vec!["?"; document_ids.len()].join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT document_id, count(*) FROM comments
         WHERE removed_at IS NULL AND document_id IN ({places})
         GROUP BY document_id"
    ))?;
    let rows = stmt.query_map(rusqlite::params_from_iter(document_ids), |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    rows.collect()
}
