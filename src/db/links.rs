//! Queries for a document's front matter links (JD-122 REQ-02): the rows
//! of `doc_fields` that may name another document, read from one
//! document's files, and the rows of other live documents that name it.
//! `store::linked` decides which of them are links.
//!
//! And the links in documents' text (JD-138 D-03): `doc_links`, written
//! beside the search index at every point a live file's body or a comment
//! is indexed, and read for a document's incoming links.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension as _, params};

use super::{DocumentRow, FileRow};
use crate::document::links::{BodyLink, body_links, first_heading};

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
    file_field(conn, document_id, None, key)
}

/// The first value of `key` in the sub-file `file_id` of `document_id`, or
/// in its main file for `None`, if any.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn file_field(
    conn: &Connection,
    document_id: &str,
    file_id: Option<i64>,
    key: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM doc_fields WHERE document_id = ?1 AND key = ?2 AND file_id IS ?3
         ORDER BY rowid LIMIT 1",
        params![document_id, key, file_id],
        |row| row.get(0),
    )
    .optional()
}

/// The first value of `key` in each live file of `document_id` that has
/// one, with the file (`None` for the main file).
///
/// # Errors
///
/// Returns an error when a query fails.
pub fn key_values(
    conn: &Connection,
    document_id: &str,
    key: &str,
) -> rusqlite::Result<Vec<(Option<FileRow>, String)>> {
    let mut values = Vec::new();
    if let Some(value) = file_field(conn, document_id, None, key)? {
        values.push((None, value));
    }
    let mut stmt = conn.prepare(
        "SELECT DISTINCT file_id FROM doc_fields
         WHERE document_id = ?1 AND key = ?2 AND file_id IS NOT NULL",
    )?;
    let files: Vec<i64> = stmt
        .query_map(params![document_id, key], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    if files.is_empty() {
        return Ok(values);
    }
    for file in super::live_files(conn, document_id)? {
        if files.contains(&file.id)
            && let Some(value) = file_field(conn, document_id, Some(file.id), key)?
        {
            values.push((Some(file), value));
        }
    }
    Ok(values)
}

/// The live documents of `doc_type`, in the project of `row`, whose main
/// file's front matter has `row`'s ID as a value: the newest `limit`,
/// oldest first.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn documents_naming(
    conn: &Connection,
    row: &DocumentRow,
    doc_type: &str,
    limit: usize,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM (
             SELECT d.id, d.seq FROM documents d
             WHERE d.project_id = ?1 AND d.archived_at IS NULL AND d.type = ?2 AND d.id <> ?3
               AND EXISTS (SELECT 1 FROM doc_fields f
                           WHERE f.document_id = d.id AND f.file_id IS NULL AND f.value = ?3)
             ORDER BY d.seq DESC LIMIT ?4)
         ORDER BY seq",
    )?;
    stmt.query_map(
        params![row.project_id, doc_type, row.id, limit as u64],
        |row| row.get(0),
    )?
    .collect()
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FieldLink> {
    Ok(FieldLink {
        document_id: row.get(0)?,
        file: row.get(1)?,
        key: row.get(2)?,
        value: row.get(3)?,
    })
}

/// Inserts the links of `body` for the source `document_id`, with its
/// sub-file `file_id` or comment `comment_id`.
fn insert_links(
    conn: &Connection,
    document_id: &str,
    file_id: Option<i64>,
    comment_id: Option<i64>,
    links: &[BodyLink],
) -> rusqlite::Result<()> {
    let mut insert = conn.prepare(
        "INSERT INTO doc_links (document_id, file_id, comment_id, kind, target,
             target_document, target_file)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for link in links {
        let target_document = match link.kind {
            crate::document::links::BodyLinkKind::Wiki => None,
            _ => Some(link.target.as_str()),
        };
        insert.execute(params![
            document_id,
            file_id,
            comment_id,
            link.kind.as_str(),
            link.target,
            target_document,
            link.file,
        ])?;
    }
    Ok(())
}

/// Replaces the links of the main file of `document_id` with those of
/// `body`.
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn index_main_links(conn: &Connection, document_id: &str, body: &str) -> rusqlite::Result<()> {
    unindex_main_links(conn, document_id)?;
    insert_links(conn, document_id, None, None, &body_links(body))
}

/// Removes the links of the main file of `document_id`.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn unindex_main_links(conn: &Connection, document_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM doc_links
         WHERE document_id = ?1 AND file_id IS NULL AND comment_id IS NULL",
        [document_id],
    )?;
    Ok(())
}

/// Replaces the links of sub-file `file_id` of `document_id` with those of
/// `body`, and records its first heading (D-13).
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn index_file_links(
    conn: &Connection,
    document_id: &str,
    file_id: i64,
    body: &str,
) -> rusqlite::Result<()> {
    unindex_file_links(conn, file_id)?;
    conn.execute(
        "UPDATE document_files SET heading = ?2 WHERE id = ?1",
        params![file_id, first_heading(body)],
    )?;
    insert_links(conn, document_id, Some(file_id), None, &body_links(body))
}

/// Removes the links of sub-file `file_id`, and forgets its heading.
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn unindex_file_links(conn: &Connection, file_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM doc_links WHERE file_id = ?1", [file_id])?;
    conn.execute(
        "UPDATE document_files SET heading = NULL WHERE id = ?1",
        [file_id],
    )?;
    Ok(())
}

/// Replaces the links of comment row `comment_id` with those of `body`.
///
/// # Errors
///
/// Returns an error when a statement fails, or the comment has no row.
pub fn index_comment_links(conn: &Connection, comment_id: i64, body: &str) -> rusqlite::Result<()> {
    unindex_comment_links(conn, comment_id)?;
    let document_id: String = conn.query_row(
        "SELECT document_id FROM comments WHERE id = ?1",
        [comment_id],
        |row| row.get(0),
    )?;
    insert_links(
        conn,
        &document_id,
        None,
        Some(comment_id),
        &body_links(body),
    )
}

/// Removes the links of comment row `comment_id`.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn unindex_comment_links(conn: &Connection, comment_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM doc_links WHERE comment_id = ?1", [comment_id])?;
    Ok(())
}

/// The first headings of the live sub-files of `document_id`, by their
/// path in lower case (D-13). At most one live file has a path in any
/// case.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn file_headings(
    conn: &Connection,
    document_id: &str,
) -> rusqlite::Result<HashMap<String, String>> {
    let mut stmt = conn.prepare(
        "SELECT path, heading FROM document_files
         WHERE document_id = ?1 AND archived_at IS NULL AND heading IS NOT NULL",
    )?;
    let rows = stmt.query_map([document_id], |row| {
        Ok((row.get::<_, String>(0)?.to_lowercase(), row.get(1)?))
    })?;
    rows.collect()
}

/// One link in the text of another live document that may name a
/// document (JD-138 D-04).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingTextLink {
    /// The document whose text holds it.
    pub document_id: String,
    /// That document's project.
    pub project: String,
    /// Its sub-file holding it, `None` for the main file or a comment.
    pub file: Option<String>,
    /// The number of its comment holding it.
    pub comment: Option<u64>,
    /// `wiki`, `id` or `quick`.
    pub kind: String,
    /// The target as stored: a wiki link's page name, or a document ID.
    pub target: String,
    /// A quick link's file, as written.
    pub target_file: Option<String>,
}

/// The live files of the live documents in `project_id` whose text has a
/// quick link to a sub-file of `document_id`, that document's own
/// included, as `(document ID, sub-file path)` with `None` for a main
/// file, in document order: the candidates for links to a renamed file.
/// Comments are left out.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn files_quick_linking(
    conn: &Connection,
    project_id: i64,
    document_id: &str,
) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT d.seq, d.id, df.path
         FROM doc_links l
         JOIN documents d ON d.id = l.document_id
         LEFT JOIN document_files df ON df.id = l.file_id
         WHERE l.target_document = ?1 AND l.kind = 'quick' AND l.target_file IS NOT NULL
           AND l.comment_id IS NULL AND d.project_id = ?2 AND d.archived_at IS NULL
           AND (l.file_id IS NULL OR df.archived_at IS NULL)
         ORDER BY d.seq, df.path IS NOT NULL, df.path",
    )?;
    let rows = stmt.query_map(params![document_id, project_id], |row| {
        Ok((row.get(1)?, row.get(2)?))
    })?;
    rows.collect()
}

/// The live files of the live documents in `project_id` but `except` whose
/// text has a wiki link or embed to the page `title`, in any (ASCII) case,
/// as [`files_quick_linking`] gives them: the candidates for links to a
/// renamed document. Comments are left out.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn files_wiki_linking(
    conn: &Connection,
    project_id: i64,
    except: &str,
    title: &str,
) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT d.seq, d.id, df.path
         FROM doc_links l
         JOIN documents d ON d.id = l.document_id
         LEFT JOIN document_files df ON df.id = l.file_id
         WHERE l.target = ?1 AND l.kind = 'wiki'
           AND l.comment_id IS NULL AND d.project_id = ?2 AND d.id <> ?3
           AND d.archived_at IS NULL
           AND (l.file_id IS NULL OR df.archived_at IS NULL)
         ORDER BY d.seq, df.path IS NOT NULL, df.path",
    )?;
    let rows = stmt.query_map(params![title, project_id, except], |row| {
        Ok((row.get(1)?, row.get(2)?))
    })?;
    rows.collect()
}

/// The links in the text of other live documents' live files and live
/// comments that name `document_id` by ID or quick link, or by a wiki link
/// whose page is its title or one of its aliases, ignoring case (the
/// caller checks each wiki link resolves to it from its source's project),
/// in source order. One query, served by the links table's indexes.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn incoming_text_links(
    conn: &Connection,
    document_id: &str,
) -> rusqlite::Result<Vec<IncomingTextLink>> {
    let mut stmt = conn.prepare(
        "SELECT l.document_id, p.name, df.path, c.number, l.kind, l.target, l.target_file
         FROM doc_links l
         JOIN documents d ON d.id = l.document_id
         JOIN projects p ON p.id = d.project_id
         LEFT JOIN document_files df ON df.id = l.file_id
         LEFT JOIN comments c ON c.id = l.comment_id
         WHERE l.document_id <> ?1 AND d.archived_at IS NULL
           AND (l.file_id IS NULL OR df.archived_at IS NULL)
           AND (l.comment_id IS NULL OR c.removed_at IS NULL)
           AND (l.target_document = ?1
                OR (l.kind = 'wiki'
                    AND (l.target = (SELECT title FROM documents WHERE id = ?1)
                         OR l.target IN (SELECT value FROM doc_fields
                                         WHERE document_id = ?1 AND file_id IS NULL
                                           AND key = 'aliases'))))
         ORDER BY d.project_id, d.seq, l.comment_id IS NOT NULL, c.number,
                  df.path IS NOT NULL, df.path, l.id",
    )?;
    let rows = stmt.query_map([document_id], |row| {
        Ok(IncomingTextLink {
            document_id: row.get(0)?,
            project: row.get(1)?,
            file: row.get(2)?,
            comment: row.get(3)?,
            kind: row.get(4)?,
            target: row.get(5)?,
            target_file: row.get(6)?,
        })
    })?;
    rows.collect()
}
