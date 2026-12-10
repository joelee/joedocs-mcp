//! Queries for a document's front matter links (JD-122 REQ-02): the rows
//! of `doc_fields` that may name another document, read from one
//! document's files, and the rows of other live documents that name it.
//! `store::linked` decides which of them are links.

use rusqlite::{Connection, OptionalExtension as _, params};

/// One front matter value that may name a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLink {
    /// The document that holds the value.
    pub document_id: String,
    /// The sub-file that holds it, `None` for the main file.
    pub file: Option<String>,
    /// The front matter key.
    pub key: String,
    /// The value as stored.
    pub value: String,
}

/// The values in every live file of `document_id` (its main file and its
/// sub-files) shaped like a document ID (`KEY-123`), in file and key
/// order.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn outgoing_fields(conn: &Connection, document_id: &str) -> rusqlite::Result<Vec<FieldLink>> {
    let mut stmt = conn.prepare(
        "SELECT f.document_id, df.path, f.key, f.value FROM doc_fields f
         LEFT JOIN document_files df ON df.id = f.file_id
         WHERE f.document_id = ?1 AND df.archived_at IS NULL
           AND f.value GLOB '[A-Z]*-[0-9]*'
         ORDER BY df.path IS NOT NULL, df.path, f.rowid",
    )?;
    let rows = stmt.query_map([document_id], from_row)?;
    rows.collect()
}

/// The values in live files of other live documents that are exactly
/// `document_id`, by document, file and key order. There is no index on
/// the value alone, so this reads every row (timed in JD-122 STEP-03).
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn incoming_fields(conn: &Connection, document_id: &str) -> rusqlite::Result<Vec<FieldLink>> {
    let mut stmt = conn.prepare(
        "SELECT f.document_id, df.path, f.key, f.value FROM doc_fields f
         JOIN documents d ON d.id = f.document_id
         LEFT JOIN document_files df ON df.id = f.file_id
         WHERE f.value = ?1 COLLATE BINARY AND f.document_id <> ?1
           AND d.archived_at IS NULL AND df.archived_at IS NULL
         ORDER BY f.document_id, df.path IS NOT NULL, df.path, f.rowid",
    )?;
    let rows = stmt.query_map(params![document_id], from_row)?;
    rows.collect()
}

/// The first value of `key` in the main file of `document_id`, if any.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn main_field(
    conn: &Connection,
    document_id: &str,
    key: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM doc_fields WHERE document_id = ?1 AND key = ?2 AND file_id IS NULL
         ORDER BY rowid LIMIT 1",
        params![document_id, key],
        |row| row.get(0),
    )
    .optional()
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FieldLink> {
    Ok(FieldLink {
        document_id: row.get(0)?,
        file: row.get(1)?,
        key: row.get(2)?,
        value: row.get(3)?,
    })
}
