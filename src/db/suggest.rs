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
use super::search::LinkFilter;

/// Words of context around each match in a suggestion's snippet: one line.
const SNIPPET_TOKENS: u32 = 12;

/// One matching entry: its document, and the sub-file it is (`None` for
/// the main file).
pub type Entry = (DocumentRow, Option<String>);

/// The `FROM` clause over `table` (`doc_titles` or `doc_fts`, whose rowids
/// are the same) that finds each entry's document and sub-file, and the
/// `WHERE` conditions limiting it to live entries in `projects` project
/// IDs, and leaving out entries that match `excluded` in `doc_fts` (the
/// full search's exclusions, JD-112 AMD01-02), with the parameters they
/// need after the `MATCH` expression.
fn entries(
    table: &str,
    project_ids: &[i64],
    excluded: Option<&str>,
    links: &[LinkFilter],
) -> (String, Vec<SqlValue>) {
    let ids = vec!["?"; project_ids.len()].join(", ");
    let not = if excluded.is_some() {
        format!(" AND {table}.rowid NOT IN (SELECT rowid FROM doc_fts WHERE doc_fts MATCH ?)")
    } else {
        String::new()
    };
    let mut sql = format!(
        "FROM {table} \
         LEFT JOIN document_files df ON {table}.rowid < 0 AND df.id = -{table}.rowid \
         CROSS JOIN documents d ON d.id = CASE WHEN {table}.rowid < 0 THEN df.document_id \
             ELSE (SELECT m.id FROM documents m \
                   WHERE m.project_id = ({table}.rowid >> 32) AND m.seq = ({table}.rowid & 4294967295)) END \
         JOIN projects p ON p.id = d.project_id \
         WHERE {table} MATCH ? AND d.archived_at IS NULL AND df.archived_at IS NULL \
         AND d.project_id IN ({ids}){not}"
    );
    let mut params: Vec<SqlValue> = project_ids
        .iter()
        .map(|id| SqlValue::Integer(*id))
        .collect();
    if let Some(excluded) = excluded {
        params.push(SqlValue::Text(excluded.to_owned()));
    }
    for link in links {
        sql.push_str(" AND ");
        sql.push_str(&link.on_files(&mut params));
    }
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
/// or sub-file path match `expr` in `doc_titles` and that no entry matching
/// `excluded` hides, best first: each document's best entry.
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
    project_ids: &[i64],
    excluded: Option<&str>,
    links: &[LinkFilter],
    skip: &HashSet<String, S>,
    max: usize,
) -> rusqlite::Result<Vec<Entry>> {
    let mut found = Vec::new();
    if project_ids.is_empty() || max == 0 {
        return Ok(found);
    }
    let (from, ids) = entries("doc_titles", project_ids, excluded, links);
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
/// `expr` in `doc_fts` and that no entry matching `excluded` hides, best
/// first: each document's best entry, with the
/// part of its body that matches (between `«` and `»`).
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
    project_ids: &[i64],
    excluded: Option<&str>,
    links: &[LinkFilter],
    skip: &HashSet<String, S>,
    max: usize,
) -> rusqlite::Result<Vec<(Entry, Option<String>)>> {
    let mut found = Vec::new();
    if project_ids.is_empty() || max == 0 {
        return Ok(found);
    }
    let (from, ids) = entries("doc_fts", project_ids, excluded, links);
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

/// Whether a live entry of `project_ids` holds `word` in its title,
/// aliases or sub-file path (a word starting with it when `prefix`), so a
/// close word used only outside the projects searched is never offered in
/// place of one inside them (JD-116). At most one row is read.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn title_word_held(
    conn: &Connection,
    word: &str,
    prefix: bool,
    project_ids: &[i64],
) -> rusqlite::Result<bool> {
    if project_ids.is_empty() {
        return Ok(false);
    }
    let (from, ids) = entries("doc_titles", project_ids, None, &[]);
    let star = if prefix { "*" } else { "" };
    let mut values = vec![SqlValue::Text(format!(
        "\"{}\"{star}",
        word.replace('"', "\"\"")
    ))];
    values.extend(ids);
    conn.prepare(&format!("SELECT 1 {from} LIMIT 1"))?
        .exists(params_from_iter(&values))
}
