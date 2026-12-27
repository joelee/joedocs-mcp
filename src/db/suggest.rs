//! Queries for the top bar's suggestions (JD-112): documents by ID, by
//! title from the unstemmed title index `doc_titles`, and by text from
//! `doc_fts`, always limited to the given projects and to live documents
//! and files. The steps and their rules are in `store::suggest`.

use rusqlite::types::Value as SqlValue;
use std::collections::HashSet;
use std::hash::BuildHasher;

use rusqlite::{Connection, params_from_iter};

use super::DocumentRow;
use super::documents::{ROW_COLUMNS, SELECT_COLUMNS, from_row};
use super::search::{ColumnFilter, LinkFilter};
use crate::search::filter::Condition;

/// Words of context around each match in a suggestion's snippet: one line.
const SNIPPET_TOKENS: u32 = 12;

/// One matching entry: its document, and the sub-file it is (`None` for
/// the main file).
pub type Entry = (DocumentRow, Option<String>);

/// What every suggestion must hold, whatever words it matches.
#[derive(Debug, Clone, Copy, Default)]
pub struct Narrow<'a> {
    /// The projects, by row ID; none finds nothing.
    pub project_ids: &'a [i64],
    /// Entries matching this in `doc_fts` are left out: the full search's
    /// exclusions (JD-112 AMD01-02).
    pub excluded: Option<&'a str>,
    /// What the entry must link to, or not (JD-164 D-14).
    pub links: &'a [LinkFilter],
    /// What the entry's front matter must hold (JD-168 D-17).
    pub conditions: &'a [Condition],
    /// What the document's own columns must be, or not (JD-168 D-17).
    pub columns: &'a [ColumnFilter],
}

impl Narrow<'_> {
    /// The conditions, all of which must hold, on document `d` in project
    /// `p` and its sub-file `df`, whose row in `doc_fts` is `rowid`; their
    /// parameters are added to `params`.
    fn to_sql(self, rowid: &str, params: &mut Vec<SqlValue>) -> String {
        let ids = vec!["?"; self.project_ids.len()].join(", ");
        let mut all = vec![format!("d.project_id IN ({ids})")];
        params.extend(self.project_ids.iter().map(|id| SqlValue::Integer(*id)));
        if let Some(excluded) = self.excluded {
            all.push(format!(
                "{rowid} NOT IN (SELECT rowid FROM doc_fts WHERE doc_fts MATCH ?)"
            ));
            params.push(SqlValue::Text(excluded.to_owned()));
        }
        all.extend(self.links.iter().map(|link| link.on_files(params)));
        all.extend(self.conditions.iter().map(|c| c.to_sql(params)));
        all.extend(self.columns.iter().map(|c| c.to_sql(params)));
        all.join(" AND ")
    }
}

/// The `FROM` clause over `table` (`doc_titles` or `doc_fts`, whose rowids
/// are the same) that finds each entry's document and sub-file, and the
/// `WHERE` conditions limiting it to live entries that `narrow` lets
/// through, with the parameters they need after the `MATCH` expression.
fn entries(table: &str, narrow: Narrow<'_>) -> (String, Vec<SqlValue>) {
    let mut params = Vec::new();
    let conditions = narrow.to_sql(&format!("{table}.rowid"), &mut params);
    let sql = format!(
        "FROM {table} \
         LEFT JOIN document_files df ON {table}.rowid < 0 AND df.id = -{table}.rowid \
         CROSS JOIN documents d ON d.id = CASE WHEN {table}.rowid < 0 THEN df.document_id \
             ELSE (SELECT m.id FROM documents m \
                   WHERE m.project_id = ({table}.rowid >> 32) AND m.seq = ({table}.rowid & 4294967295)) END \
         JOIN projects p ON p.id = d.project_id \
         WHERE {table} MATCH ? AND d.archived_at IS NULL AND df.archived_at IS NULL \
         AND {conditions}"
    );
    (sql, params)
}

fn limit(n: usize) -> SqlValue {
    SqlValue::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

/// Live documents of project `key` in `project_ids` whose number is
/// `number` or starts with it: the exact one first, then by length and
/// number (`JD-10`, then `JD-100` to `JD-109`), at most `max`.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn documents_by_number(
    conn: &Connection,
    key: &str,
    number: u64,
    project_ids: &[i64],
    max: usize,
) -> rusqlite::Result<Vec<DocumentRow>> {
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = vec!["?"; project_ids.len()].join(", ");
    let mut values = vec![
        SqlValue::Text(key.to_owned()),
        SqlValue::Text(format!("{number}%")),
    ];
    values.extend(project_ids.iter().map(|id| SqlValue::Integer(*id)));
    values.push(limit(max));
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLUMNS} FROM documents d JOIN projects p ON p.id = d.project_id \
         WHERE p.key = ? AND CAST(d.seq AS TEXT) LIKE ? AND d.archived_at IS NULL \
         AND d.project_id IN ({ids}) \
         ORDER BY length(CAST(d.seq AS TEXT)), d.seq LIMIT ?"
    ))?;
    stmt.query_map(params_from_iter(&values), from_row)?
        .collect()
}

/// Up to `max` documents, other than those in `skip`, whose title, aliases
/// or sub-file path match `expr` in `doc_titles` and that `narrow` lets
/// through, best first: each document's best entry.
///
/// Rows are read in rank order until `max` documents are found, so many
/// matching files of one document never crowd out the others (JD-112
/// AMD01-02, JD-114 MED-03).
///
/// # Errors
///
/// Returns an error when the query fails, such as for an expression FTS5
/// cannot read.
pub fn title_matches<S: BuildHasher>(
    conn: &Connection,
    expr: &str,
    narrow: Narrow<'_>,
    skip: &HashSet<String, S>,
    max: usize,
) -> rusqlite::Result<Vec<Entry>> {
    let mut found = Vec::new();
    if narrow.project_ids.is_empty() || max == 0 {
        return Ok(found);
    }
    let (from, ids) = entries("doc_titles", narrow);
    let mut values = vec![SqlValue::Text(expr.to_owned())];
    values.extend(ids);
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLUMNS}, df.path {from} \
         ORDER BY bm25(doc_titles), coalesce(df.updated_at, d.updated_at) DESC, d.seq DESC, \
         df.path"
    ))?;
    let mut rows = stmt.query(params_from_iter(&values))?;
    let mut documents = HashSet::new();
    while let Some(row) = rows.next()? {
        let document = from_row(row)?;
        if skip.contains(&document.id) || !documents.insert(document.id.clone()) {
            continue;
        }
        found.push((document, row.get(ROW_COLUMNS)?));
        if found.len() == max {
            break;
        }
    }
    Ok(found)
}

/// Up to `max` documents, other than those in `skip`, whose text matches
/// `expr` in `doc_fts` and that `narrow` lets through, best first: each
/// document's best entry, with the part of its body that matches (between
/// `«` and `»`).
///
/// The query is ordered by FTS5's own `rank` (bm25), which FTS5 sorts
/// itself, and rows are read only until `max` documents are found, so the
/// snippet is computed for those rows alone (JD-112 STEP-06: a snippet for
/// every match, or a second query per row, reads a prefix's matches again
/// each time).
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn text_matches<S: BuildHasher>(
    conn: &Connection,
    expr: &str,
    narrow: Narrow<'_>,
    skip: &HashSet<String, S>,
    max: usize,
) -> rusqlite::Result<Vec<(Entry, Option<String>)>> {
    let mut found = Vec::new();
    if narrow.project_ids.is_empty() || max == 0 {
        return Ok(found);
    }
    let (from, ids) = entries("doc_fts", narrow);
    let mut values = vec![SqlValue::Text(expr.to_owned())];
    values.extend(ids);
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLUMNS}, df.path, \
         snippet(doc_fts, 1, '«', '»', '…', {SNIPPET_TOKENS}) {from} ORDER BY rank"
    ))?;
    let mut rows = stmt.query(params_from_iter(&values))?;
    let mut documents = HashSet::new();
    while let Some(row) = rows.next()? {
        let document = from_row(row)?;
        if skip.contains(&document.id) || !documents.insert(document.id.clone()) {
            continue;
        }
        found.push(((document, row.get(ROW_COLUMNS)?), row.get(ROW_COLUMNS + 1)?));
        if found.len() == max {
            break;
        }
    }
    Ok(found)
}

/// The `max` documents changed last that have an entry `narrow` lets
/// through (JD-168 D-17), the latest first, each with its main file when
/// that is such an entry, else with the newest sub-file that is.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn newest(conn: &Connection, narrow: Narrow<'_>, max: usize) -> rusqlite::Result<Vec<Entry>> {
    if narrow.project_ids.is_empty() || max == 0 {
        return Ok(Vec::new());
    }
    let mut params = Vec::new();
    // An entry's row in the index, as `search_documents` has it.
    let rowid = "coalesce(-df.id, (d.project_id << 32) | d.seq)";
    let conditions = narrow.to_sql(rowid, &mut params);
    params.push(limit(max));
    // With one `max()`, SQLite takes `df.path` from the row that has it.
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLUMNS}, df.path, max((df.id IS NULL) || coalesce(df.updated_at, '')) \
         FROM (SELECT id AS document_id, NULL AS file_id FROM documents \
               UNION ALL SELECT document_id, id FROM document_files WHERE archived_at IS NULL) e \
         JOIN documents d ON d.id = e.document_id \
         LEFT JOIN document_files df ON df.id = e.file_id \
         JOIN projects p ON p.id = d.project_id \
         WHERE d.archived_at IS NULL AND {conditions} \
         GROUP BY d.id ORDER BY d.updated_at DESC, d.project_id DESC, d.seq DESC LIMIT ?"
    ))?;
    stmt.query_map(params_from_iter(&params), |row| {
        Ok((from_row(row)?, row.get(ROW_COLUMNS)?))
    })?
    .collect()
}

/// Every word of the title index, with the number of entries holding it,
/// in every project: close matches are chosen from it, and each is kept
/// only when [`title_word_held`] finds it in the projects searched.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn title_words(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    conn.prepare("SELECT term, doc FROM doc_title_terms")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Whether a live entry that `narrow` lets through holds `word` in its
/// title, aliases or sub-file path (a word starting with it when `prefix`),
/// so a close word used only outside what is searched is never offered in
/// place of one inside it (JD-116). At most one row is read.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn title_word_held(
    conn: &Connection,
    word: &str,
    prefix: bool,
    narrow: Narrow<'_>,
) -> rusqlite::Result<bool> {
    if narrow.project_ids.is_empty() {
        return Ok(false);
    }
    let (from, ids) = entries("doc_titles", narrow);
    let star = if prefix { "*" } else { "" };
    let mut values = vec![SqlValue::Text(format!(
        "\"{}\"{star}",
        word.replace('"', "\"\"")
    ))];
    values.extend(ids);
    conn.prepare(&format!("SELECT 1 {from} LIMIT 1"))?
        .exists(params_from_iter(&values))
}
