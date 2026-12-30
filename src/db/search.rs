//! The search index (`doc_fields` and `doc_fts`) and search queries.

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use serde_json::Value;

use super::DocumentRow;
use super::documents::{ROW_COLUMNS, SELECT_COLUMNS, from_row};
use super::files::FileRow;
use crate::document::front_matter::Fields;
use crate::search::{Condition, flatten};

/// Weight of a title match relative to a body match in the ranking.
const TITLE_WEIGHT: f64 = 10.0;

/// Words of context around each match in a snippet.
const SNIPPET_TOKENS: u32 = 16;

/// The `doc_fts` rowid of a document: `project_id * 2^32 + seq`.
#[must_use]
pub fn fts_rowid(project_id: i64, seq: u64) -> i64 {
    let seq = i64::try_from(seq & 0xffff_ffff).unwrap_or_default();
    (project_id << 32) | seq
}

/// The `doc_fts` rowid of a sub-file: minus its `document_files` row ID, so
/// it never meets a main file's rowid.
#[must_use]
pub fn file_fts_rowid(file_id: i64) -> i64 {
    -file_id
}

/// The key that wrote each live document's latest revision, as its main
/// file records it: `(document ID, updated_by_key)`, in one query. Only a
/// main file written in the document's latest revision counts: a sub-file
/// write raises the revision without touching the main file, whose key
/// then belongs to an earlier writer; and a sub-file's own custom key of
/// that name is never read (JD-108 amendment 01). The Board and the
/// Documents list read writers this way.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn main_writer_keys(conn: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT f.document_id, f.value FROM doc_fields f
         JOIN documents d ON d.id = f.document_id
         JOIN doc_fields r ON r.document_id = f.document_id AND r.file_id IS NULL
              AND r.key = 'revision' AND r.num = d.revision
         WHERE f.key = 'updated_by_key' AND f.file_id IS NULL AND d.archived_at IS NULL",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// Replaces the main file's search entries with `fields` (its whole front
/// matter) and `body`, and its text links (JD-138 D-03).
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn index_document(
    conn: &Connection,
    row: &DocumentRow,
    fields: &Fields,
    body: &str,
) -> rusqlite::Result<()> {
    unindex_document(conn, row)?;
    let mut insert = conn
        .prepare("INSERT INTO doc_fields (document_id, key, value, num) VALUES (?1, ?2, ?3, ?4)")?;
    for (key, value) in fields {
        for (text, num) in flatten(value) {
            insert.execute(params![row.id, key, text, num])?;
        }
    }
    index_text(
        conn,
        fts_rowid(row.project_id, row.seq),
        &fts_title(&row.title, fields),
        body,
    )?;
    super::answers::index_questions(conn, &row.id, None, body)?;
    super::links::index_main_links(conn, &row.id, body)
}

/// Adds the full-text row `rowid` to `doc_fts`, and its title to
/// `doc_titles`, which holds the same rows unstemmed (for suggestions).
fn index_text(conn: &Connection, rowid: i64, title: &str, body: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO doc_fts (rowid, title, body) VALUES (?1, ?2, ?3)",
        params![rowid, title, body],
    )?;
    conn.execute(
        "INSERT INTO doc_titles (rowid, title) VALUES (?1, ?2)",
        params![rowid, title],
    )?;
    Ok(())
}

/// Removes the full-text row `rowid` from `doc_fts` and `doc_titles`.
fn unindex_text(conn: &Connection, rowid: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM doc_fts WHERE rowid = ?1", [rowid])?;
    conn.execute("DELETE FROM doc_titles WHERE rowid = ?1", [rowid])?;
    Ok(())
}

/// Removes the main file from the search index; sub-files keep theirs.
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn unindex_document(conn: &Connection, row: &DocumentRow) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM doc_fields WHERE document_id = ?1 AND file_id IS NULL",
        [&row.id],
    )?;
    super::answers::unindex_main_questions(conn, &row.id)?;
    super::links::unindex_main_links(conn, &row.id)?;
    unindex_text(conn, fts_rowid(row.project_id, row.seq))
}

/// Replaces a sub-file's search entries with `fields` (its whole front
/// matter) and `body`, its text links and its first heading (JD-138 D-03,
/// D-13). Its full-text title is its path and aliases.
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn index_file(
    conn: &Connection,
    file: &FileRow,
    fields: &Fields,
    body: &str,
) -> rusqlite::Result<()> {
    unindex_file(conn, file.id)?;
    let mut insert = conn.prepare(
        "INSERT INTO doc_fields (document_id, key, value, num, file_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (key, value) in fields {
        for (text, num) in flatten(value) {
            insert.execute(params![file.document_id, key, text, num, file.id])?;
        }
    }
    index_text(
        conn,
        file_fts_rowid(file.id),
        &fts_title(&file.path, fields),
        body,
    )?;
    super::answers::index_questions(conn, &file.document_id, Some(file.id), body)?;
    super::links::index_file_links(conn, &file.document_id, file.id, body)
}

/// Removes a sub-file from the search index.
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn unindex_file(conn: &Connection, file_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM doc_fields WHERE file_id = ?1", [file_id])?;
    super::answers::unindex_file_questions(conn, file_id)?;
    super::links::unindex_file_links(conn, file_id)?;
    unindex_text(conn, file_fts_rowid(file_id))
}

/// `name` and the `aliases` in `fields`, one per line, for the full-text
/// title column.
fn fts_title(name: &str, fields: &Fields) -> String {
    let mut title = name.to_owned();
    if let Some(Value::Array(aliases)) = fields.get("aliases") {
        for alias in aliases.iter().filter_map(Value::as_str) {
            title.push('\n');
            title.push_str(alias);
        }
    }
    title
}

/// Deletes every document, file, revision and search entry, before a
/// rebuild. Projects, keys, the audit log and the answers nobody has sent
/// yet are kept.
///
/// # Errors
///
/// Returns an error when a statement fails.
pub fn clear_documents(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "DELETE FROM doc_fields; DELETE FROM doc_fts; DELETE FROM doc_titles; DELETE FROM revision_files;
         DELETE FROM doc_links; DELETE FROM questions; DELETE FROM answer_sets;
         DELETE FROM comment_fts; DELETE FROM comments; DELETE FROM approvals;
         DELETE FROM document_files; DELETE FROM revisions; DELETE FROM documents;",
    )
}

/// Which live documents to search.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchQuery<'a> {
    /// Projects to search (row IDs).
    pub project_ids: &'a [i64],
    /// Only these types; empty for every type.
    pub doc_types: &'a [String],
    /// FTS5 match expression, if there is text to find.
    pub text: Option<&'a str>,
    /// Without text to find, an FTS5 expression whose matches are left out.
    pub without: Option<&'a str>,
    /// What the results must link to, or not (JD-164 D-14).
    pub links: &'a [LinkFilter],
    /// Front matter conditions, all of which must hold for the file that
    /// matched.
    pub conditions: &'a [Condition],
    /// What the document's own columns must be, or not (JD-168): all of
    /// them must hold, as well as the fields above.
    pub columns: &'a [ColumnFilter],
    /// Only this document's files (its main file included), if set.
    pub document_id: Option<&'a str>,
    /// Rows to skip.
    pub offset: u64,
    /// Most rows to return.
    pub limit: u64,
}

/// A column of the document that a search can be narrowed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentColumn {
    /// Its type.
    Type,
    /// Its project's name.
    Project,
}

/// The values one column of the document may have, or may not. Unlike
/// [`SearchQuery::doc_types`], an empty list finds nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnFilter {
    /// The column.
    pub column: DocumentColumn,
    /// The values, exactly.
    pub values: Vec<String>,
    /// Whether documents with these values are left out, rather than the
    /// only ones found.
    pub excluded: bool,
}

impl ColumnFilter {
    /// The condition on document `d` in project `p`, with its value added
    /// to `params`.
    pub(super) fn to_sql(&self, params: &mut Vec<SqlValue>) -> String {
        let column = match self.column {
            DocumentColumn::Type => "d.type",
            DocumentColumn::Project => "p.name",
        };
        params.push(SqlValue::Text(
            serde_json::Value::from(self.values.clone()).to_string(),
        ));
        let not = if self.excluded { "NOT " } else { "" };
        format!("{column} {not}IN (SELECT value FROM json_each(?))")
    }
}

/// The entries that link to what one quick link of a search names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkFilter {
    /// The entries: a file as `JD-1` (a main file) or `JD-1/<path>`, a
    /// comment as `JD-1-2`.
    pub sources: Vec<String>,
    /// Whether they are left out, rather than the only ones found.
    pub excluded: bool,
}

impl LinkFilter {
    /// The condition on a search entry: the document `d` and its sub-file
    /// `df`, if any.
    pub(super) fn on_files(&self, params: &mut Vec<SqlValue>) -> String {
        self.to_sql("d.id || coalesce('/' || df.path, '')", params)
    }

    /// The condition on `entry`, an SQL expression naming a row as
    /// `sources` does, with its value added to `params`.
    fn to_sql(&self, entry: &str, params: &mut Vec<SqlValue>) -> String {
        params.push(SqlValue::Text(
            serde_json::Value::from(self.sources.clone()).to_string(),
        ));
        let not = if self.excluded { "NOT " } else { "" };
        format!("{entry} {not}IN (SELECT value FROM json_each(?))")
    }
}

/// One search result.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchRow {
    /// The document.
    pub document: DocumentRow,
    /// Relevance (higher is better), when there was text to find.
    pub score: Option<f64>,
    /// The best-matching part of the body, when there was text to find.
    pub snippet: Option<String>,
    /// The sub-file that matched, for a file of a multi-file document; the
    /// main file when `None`.
    pub file: Option<String>,
    /// When the file, or a main file's document, last changed.
    pub updated: String,
}

/// One page of results, best first, and the total number matching.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn search_documents(
    conn: &Connection,
    query: &SearchQuery<'_>,
) -> rusqlite::Result<(Vec<SearchRow>, u64)> {
    if query.project_ids.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut params: Vec<SqlValue> = Vec::new();
    let mut filters = vec![
        "d.archived_at IS NULL".to_owned(),
        "df.archived_at IS NULL".to_owned(),
    ];
    // Every entry is a main file (no `df` row) or a live sub-file (`df`);
    // front matter conditions look at the entry's own `doc_fields` rows.
    let from = if let Some(text) = query.text {
        filters.push("doc_fts MATCH ?".to_owned());
        params.push(SqlValue::Text(text.to_owned()));
        // The full-text match drives the query. A main file's rowid encodes
        // its document's (project_id, seq); a sub-file's is minus its row ID.
        "FROM doc_fts \
         LEFT JOIN document_files df ON doc_fts.rowid < 0 AND df.id = -doc_fts.rowid \
         CROSS JOIN documents d ON d.id = CASE WHEN doc_fts.rowid < 0 THEN df.document_id \
             ELSE (SELECT m.id FROM documents m \
                   WHERE m.project_id = (doc_fts.rowid >> 32) AND m.seq = (doc_fts.rowid & 4294967295)) END \
         JOIN projects p ON p.id = d.project_id"
    } else {
        "FROM (SELECT id AS document_id, NULL AS file_id FROM documents \
               UNION ALL SELECT document_id, id FROM document_files WHERE archived_at IS NULL) e \
         JOIN documents d ON d.id = e.document_id \
         LEFT JOIN document_files df ON df.id = e.file_id \
         JOIN projects p ON p.id = d.project_id"
    };
    let ids = vec!["?"; query.project_ids.len()].join(", ");
    filters.push(format!("d.project_id IN ({ids})"));
    params.extend(query.project_ids.iter().map(|id| SqlValue::Integer(*id)));
    if !query.doc_types.is_empty() {
        let types = vec!["?"; query.doc_types.len()].join(", ");
        filters.push(format!("d.type IN ({types})"));
        params.extend(query.doc_types.iter().map(|t| SqlValue::Text(t.clone())));
    }
    if let Some(id) = query.document_id {
        filters.push("d.id = ?".to_owned());
        params.push(SqlValue::Text(id.to_owned()));
    }
    for condition in query.conditions {
        filters.push(condition.to_sql(&mut params));
    }
    for column in query.columns {
        filters.push(column.to_sql(&mut params));
    }
    for link in query.links {
        filters.push(link.on_files(&mut params));
    }
    if let Some(without) = query.without.filter(|_| query.text.is_none()) {
        // An entry's row in the index, as above.
        filters.push(
            "coalesce(-df.id, (d.project_id << 32) | d.seq) \
             NOT IN (SELECT rowid FROM doc_fts WHERE doc_fts MATCH ?)"
                .to_owned(),
        );
        params.push(SqlValue::Text(without.to_owned()));
    }
    let filter = format!("{from} WHERE {}", filters.join(" AND "));

    let total = conn.query_row(
        &format!("SELECT count(*) {filter}"),
        params_from_iter(&params),
        |row| row.get(0),
    )?;
    let rank = format!("bm25(doc_fts, {TITLE_WEIGHT:.1}, 1.0)");
    let (extra, order) = if query.text.is_some() {
        (
            format!(", -{rank}, snippet(doc_fts, 1, '«', '»', '…', {SNIPPET_TOKENS}), df.path"),
            format!("{rank}, coalesce(df.updated_at, d.updated_at) DESC, d.seq DESC, df.path"),
        )
    } else {
        (
            ", NULL, NULL, df.path".to_owned(),
            "coalesce(df.updated_at, d.updated_at) DESC, d.seq DESC, df.path".to_owned(),
        )
    };
    params.push(SqlValue::Integer(
        i64::try_from(query.limit).unwrap_or(i64::MAX),
    ));
    params.push(SqlValue::Integer(
        i64::try_from(query.offset).unwrap_or(i64::MAX),
    ));
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLUMNS}{extra}, coalesce(df.updated_at, d.updated_at) \
         {filter} ORDER BY {order} LIMIT ? OFFSET ?"
    ))?;
    let rows = stmt
        .query_map(params_from_iter(&params), |row| {
            Ok(SearchRow {
                document: from_row(row)?,
                score: row.get(ROW_COLUMNS)?,
                snippet: row.get(ROW_COLUMNS + 1)?,
                file: row.get(ROW_COLUMNS + 2)?,
                updated: row.get(ROW_COLUMNS + 3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((rows, total))
}

/// One comment that matched a search (JD-137 D-10).
#[derive(Debug, Clone, PartialEq)]
pub struct CommentHitRow {
    /// The comment's document.
    pub document: DocumentRow,
    /// Relevance (higher is better), when there was text to find.
    pub score: Option<f64>,
    /// The best-matching part of the comment, when there was text to find.
    pub snippet: Option<String>,
    /// The comment's number.
    pub number: u64,
    /// When it was written or last edited.
    pub updated: String,
}

/// The best `limit` live comments of live documents matching `query`'s
/// text and links, best first (without text, the latest first), and how
/// many match in all; `query`'s projects, types, document and conditions
/// apply to the comment's document, through its main file's front matter.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn search_comments(
    conn: &Connection,
    query: &SearchQuery<'_>,
    limit: u64,
) -> rusqlite::Result<(Vec<CommentHitRow>, u64)> {
    if query.project_ids.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut params = Vec::new();
    let mut filters = vec![
        "c.removed_at IS NULL".to_owned(),
        "d.archived_at IS NULL".to_owned(),
    ];
    let from = if let Some(text) = query.text {
        filters.push("comment_fts MATCH ?".to_owned());
        params.push(SqlValue::Text(text.to_owned()));
        "comment_fts JOIN comments c ON c.id = comment_fts.rowid"
    } else {
        "comments c"
    };
    let ids = vec!["?"; query.project_ids.len()].join(", ");
    filters.push(format!("d.project_id IN ({ids})"));
    params.extend(query.project_ids.iter().map(|id| SqlValue::Integer(*id)));
    if !query.doc_types.is_empty() {
        let types = vec!["?"; query.doc_types.len()].join(", ");
        filters.push(format!("d.type IN ({types})"));
        params.extend(query.doc_types.iter().map(|t| SqlValue::Text(t.clone())));
    }
    if let Some(id) = query.document_id {
        filters.push("d.id = ?".to_owned());
        params.push(SqlValue::Text(id.to_owned()));
    }
    for condition in query.conditions {
        filters.push(condition.to_sql(&mut params));
    }
    for column in query.columns {
        filters.push(column.to_sql(&mut params));
    }
    for link in query.links {
        filters.push(link.to_sql("d.id || '-' || c.number", &mut params));
    }
    if let Some(without) = query.without.filter(|_| query.text.is_none()) {
        filters.push(
            "c.id NOT IN (SELECT rowid FROM comment_fts WHERE comment_fts MATCH ?)".to_owned(),
        );
        params.push(SqlValue::Text(without.to_owned()));
    }
    // No `document_files` row: the conditions test the main file's keys.
    let filter = format!(
        "FROM {from} \
         JOIN documents d ON d.id = c.document_id \
         LEFT JOIN document_files df ON 0 \
         JOIN projects p ON p.id = d.project_id WHERE {}",
        filters.join(" AND ")
    );
    let total = conn.query_row(
        &format!("SELECT count(*) {filter}"),
        params_from_iter(&params),
        |row| row.get(0),
    )?;
    params.push(SqlValue::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    let (extra, order) = if query.text.is_some() {
        (
            format!("-bm25(comment_fts), snippet(comment_fts, 0, '«', '»', '…', {SNIPPET_TOKENS})"),
            "bm25(comment_fts), c.created_at DESC, c.id DESC",
        )
    } else {
        (
            "NULL, NULL".to_owned(),
            "coalesce(c.edited_at, c.created_at) DESC, c.id DESC",
        )
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLUMNS}, {extra}, c.number, coalesce(c.edited_at, c.created_at) \
         {filter} ORDER BY {order} LIMIT ?"
    ))?;
    let rows = stmt
        .query_map(params_from_iter(&params), |row| {
            Ok(CommentHitRow {
                document: from_row(row)?,
                score: row.get(ROW_COLUMNS)?,
                snippet: row.get(ROW_COLUMNS + 1)?,
                number: row.get(ROW_COLUMNS + 2)?,
                updated: row.get(ROW_COLUMNS + 3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((rows, total))
}

/// The live files of the live documents in `project_id` other than
/// `except` whose body holds `words` in a row (every live file when there
/// are no words), as `(document ID, sub-file path)` with `None` for a main
/// file, in document order: the candidates for links to a title.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn files_mentioning(
    conn: &Connection,
    project_id: i64,
    except: &str,
    words: &[&str],
) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    let read = |row: &rusqlite::Row<'_>| Ok((row.get(1)?, row.get(2)?));
    if words.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT d.seq, d.id, NULL FROM documents d
             WHERE d.project_id = ?1 AND d.archived_at IS NULL AND d.id <> ?2
             UNION ALL
             SELECT d.seq, d.id, df.path FROM documents d
             JOIN document_files df ON df.document_id = d.id
             WHERE d.project_id = ?1 AND d.archived_at IS NULL AND d.id <> ?2
               AND df.archived_at IS NULL
             ORDER BY 1, 3",
        )?;
        let rows = stmt.query_map(params![project_id, except], read)?;
        return rows.collect();
    }
    // Every word is letters and digits only, so the phrase needs no quoting.
    let phrase = format!("body : \"{}\"", words.join(" "));
    let mut stmt = conn.prepare(
        "SELECT d.seq, d.id, df.path FROM doc_fts
         LEFT JOIN document_files df ON doc_fts.rowid < 0 AND df.id = -doc_fts.rowid
         CROSS JOIN documents d ON d.id = CASE WHEN doc_fts.rowid < 0 THEN df.document_id
             ELSE (SELECT m.id FROM documents m
                   WHERE m.project_id = (doc_fts.rowid >> 32) AND m.seq = (doc_fts.rowid & 4294967295)) END
         WHERE doc_fts MATCH ?1 AND d.project_id = ?2 AND d.archived_at IS NULL
           AND df.archived_at IS NULL AND d.id <> ?3
         ORDER BY d.seq, df.path",
    )?;
    let rows = stmt.query_map(params![phrase, project_id, except], read)?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::db::{FileRow, get_document, insert_file, open_in_memory};

    fn fields(value: Value) -> Fields {
        match value {
            Value::Object(map) => map.into_iter().collect(),
            _ => Fields::new(),
        }
    }

    #[test]
    fn sub_file_entries_are_kept_apart_from_the_main_file() {
        let conn = open_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256,
                 multifile, main_revision)
                 VALUES ('JD-1', 1, 1, 'plans', 'Roadmap', 'joedocs/plans/Roadmap/Roadmap.md',
                 'draft', 2, 't', 'laptop', 't', 'laptop', 'test', x'00', 1, 1);",
        )
        .unwrap();
        let row = get_document(&conn, "JD-1").unwrap().unwrap();
        index_document(
            &conn,
            &row,
            &fields(json!({"status": "draft"})),
            "main words",
        )
        .unwrap();
        let mut file = FileRow {
            id: 0,
            document_id: "JD-1".into(),
            path: "backlog/item".into(),
            revision: 2,
            created_at: "t".into(),
            created_by: "laptop".into(),
            created_by_key: None,
            updated_at: "t".into(),
            updated_by: "laptop".into(),
            client: "test".into(),
            content_sha256: vec![1],
            archived_at: None,
            archived_by: None,
        };
        file.id = insert_file(&conn, &file).unwrap();
        index_file(
            &conn,
            &file,
            &fields(json!({"status": "planned", "aliases": ["Item one"]})),
            "sub words",
        )
        .unwrap();

        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(
            count("SELECT count(*) FROM doc_fields WHERE file_id IS NOT NULL"),
            2
        );
        let title: String = conn
            .query_row(
                "SELECT title FROM doc_fts WHERE rowid = ?1",
                [file_fts_rowid(file.id)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title, "backlog/item\nItem one");

        // The sub-file is found by its own front matter and text.
        let Value::Object(filter) = json!({"status": "planned"}) else {
            unreachable!()
        };
        let planned = crate::search::filter::parse(&filter).unwrap();
        let query = SearchQuery {
            project_ids: &[1],
            doc_types: &[],
            text: None,
            without: None,
            links: &[],
            conditions: &planned,
            columns: &[],
            document_id: None,
            offset: 0,
            limit: 10,
        };
        let (rows, total) = search_documents(&conn, &query).unwrap();
        assert_eq!((total, rows[0].file.as_deref()), (1, Some("backlog/item")));
        let words = SearchQuery {
            text: Some("sub"),
            conditions: &[],
            ..query
        };
        let (rows, total) = search_documents(&conn, &words).unwrap();
        assert_eq!((total, rows[0].file.as_deref()), (1, Some("backlog/item")));

        // Re-indexing the main file leaves the sub-file's entries alone.
        unindex_document(&conn, &row).unwrap();
        assert_eq!(count("SELECT count(*) FROM doc_fields"), 2);
        unindex_file(&conn, file.id).unwrap();
        assert_eq!(count("SELECT count(*) FROM doc_fields"), 0);
        assert_eq!(count("SELECT count(*) FROM doc_fts"), 0);

        clear_documents(&conn).unwrap();
        assert_eq!(count("SELECT count(*) FROM document_files"), 0);
        assert_eq!(count("SELECT count(*) FROM documents"), 0);
    }

    #[test]
    fn the_title_index_follows_the_search_index_row_for_row() {
        let conn = open_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256,
                 multifile, main_revision)
                 VALUES ('JD-1', 1, 1, 'plans', 'Roadmap', 'joedocs/plans/Roadmap/Roadmap.md',
                 'draft', 2, 't', 'laptop', 't', 'laptop', 'test', x'00', 1, 1);",
        )
        .unwrap();
        let row = get_document(&conn, "JD-1").unwrap().unwrap();
        let mut file = FileRow {
            id: 0,
            document_id: "JD-1".into(),
            path: "backlog/item".into(),
            revision: 2,
            created_at: "t".into(),
            created_by: "laptop".into(),
            created_by_key: None,
            updated_at: "t".into(),
            updated_by: "laptop".into(),
            client: "test".into(),
            content_sha256: vec![1],
            archived_at: None,
            archived_by: None,
        };
        file.id = insert_file(&conn, &file).unwrap();
        let aliased = fields(json!({"aliases": ["Item one"]}));
        let titles = |table: &str| -> Vec<(i64, String)> {
            conn.prepare(&format!("SELECT rowid, title FROM {table} ORDER BY rowid"))
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        index_document(&conn, &row, &Fields::new(), "main words").unwrap();
        index_file(&conn, &file, &aliased, "sub words").unwrap();
        assert_eq!(titles("doc_titles").len(), 2);
        assert_eq!(titles("doc_titles"), titles("doc_fts"));
        // Re-indexing replaces the row; unindexing removes it.
        index_document(&conn, &row, &fields(json!({"aliases": ["Plan"]})), "again").unwrap();
        assert_eq!(titles("doc_titles"), titles("doc_fts"));
        assert_eq!(titles("doc_titles").len(), 2);
        unindex_file(&conn, file.id).unwrap();
        assert_eq!(titles("doc_titles"), titles("doc_fts"));
        index_file(&conn, &file, &aliased, "sub words").unwrap();
        unindex_document(&conn, &row).unwrap();
        assert_eq!(titles("doc_titles"), titles("doc_fts"));
        assert_eq!(
            titles("doc_titles"),
            [(file_fts_rowid(file.id), "backlog/item\nItem one".to_owned())]
        );
        index_document(&conn, &row, &Fields::new(), "main words").unwrap();
        clear_documents(&conn).unwrap();
        assert_eq!(titles("doc_titles"), []);
    }
}
