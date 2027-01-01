//! Document and revision queries.

use std::fmt::Write as _;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension as _, Row, params, params_from_iter};

/// The index row of one document (its latest revision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentRow {
    /// Document ID, e.g. `JD-42`.
    pub id: String,
    /// Project row ID.
    pub project_id: i64,
    /// Project name.
    pub project: String,
    /// Sequence number within the project.
    pub seq: u64,
    /// Document type.
    pub doc_type: String,
    /// Title.
    pub title: String,
    /// Vault-relative path with `/` separators.
    pub path: String,
    /// Status.
    pub status: String,
    /// Latest revision number.
    pub revision: u64,
    /// Creation time.
    pub created_at: String,
    /// Creating key name.
    pub created_by: String,
    /// Time of the latest revision.
    pub updated_at: String,
    /// Key name that wrote the latest revision.
    pub updated_by: String,
    /// MCP client that wrote the latest revision.
    pub client: String,
    /// SHA-256 of the file as last written.
    pub content_sha256: Vec<u8>,
    /// Archive time, if archived.
    pub archived_at: Option<String>,
    /// Key name that archived it.
    pub archived_by: Option<String>,
    /// Why it was archived.
    pub archive_reason: Option<String>,
    /// Whether the document is a folder of files (a multi-file document).
    pub multifile: bool,
    /// The revision at which the main file last changed (equal to
    /// `revision` for single-file documents).
    pub main_revision: u64,
    /// When the main file's status last changed, or the document was
    /// created (JD-128 D-04); none for a document from before 0.7.1 whose
    /// status has not changed since.
    pub status_changed_at: Option<String>,
    /// Who made that change: the API key's name or the signed-in user's.
    pub status_changed_by: Option<String>,
}

/// The columns [`from_row`] reads, from `documents d` joined to `projects p`.
macro_rules! columns {
    () => {
        "d.id, d.project_id, p.name, d.seq, d.type, d.title, d.path, d.status, d.revision,
        d.created_at, d.created_by, d.updated_at, d.updated_by, d.client, d.content_sha256,
        d.archived_at, d.archived_by, d.archive_reason, d.multifile, d.main_revision,
        d.status_changed_at, d.status_changed_by"
    };
}

/// The columns [`from_row`] reads, for other queries.
pub(super) const SELECT_COLUMNS: &str = columns!();

/// How many columns [`from_row`] reads: a query that selects more after
/// [`SELECT_COLUMNS`] finds them from this index on.
pub(super) const ROW_COLUMNS: usize = 22;

const SELECT: &str = concat!(
    "SELECT ",
    columns!(),
    " FROM documents d JOIN projects p ON p.id = d.project_id"
);

pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<DocumentRow> {
    Ok(DocumentRow {
        id: row.get(0)?,
        project_id: row.get(1)?,
        project: row.get(2)?,
        seq: row.get(3)?,
        doc_type: row.get(4)?,
        title: row.get(5)?,
        path: row.get(6)?,
        status: row.get(7)?,
        revision: row.get(8)?,
        created_at: row.get(9)?,
        created_by: row.get(10)?,
        updated_at: row.get(11)?,
        updated_by: row.get(12)?,
        client: row.get(13)?,
        content_sha256: row.get(14)?,
        archived_at: row.get(15)?,
        archived_by: row.get(16)?,
        archive_reason: row.get(17)?,
        multifile: row.get(18)?,
        main_revision: row.get(19)?,
        status_changed_at: row.get(20)?,
        status_changed_by: row.get(21)?,
    })
}

/// Inserts a new document row.
///
/// # Errors
///
/// Returns an error when the ID or live path is taken or the statement
/// fails.
pub fn insert_document(conn: &Connection, doc: &DocumentRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
            created_at, created_by, updated_at, updated_by, client, content_sha256,
            archived_at, archived_by, archive_reason, multifile, main_revision,
            status_changed_at, status_changed_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21)",
        params![
            doc.id,
            doc.project_id,
            doc.seq,
            doc.doc_type,
            doc.title,
            doc.path,
            doc.status,
            doc.revision,
            doc.created_at,
            doc.created_by,
            doc.updated_at,
            doc.updated_by,
            doc.client,
            doc.content_sha256,
            doc.archived_at,
            doc.archived_by,
            doc.archive_reason,
            doc.multifile,
            doc.main_revision,
            doc.status_changed_at,
            doc.status_changed_by,
        ],
    )?;
    Ok(())
}

/// Writes every mutable column of an existing document row.
///
/// # Errors
///
/// Returns an error when the live path is taken or the statement fails.
pub fn save_document(conn: &Connection, doc: &DocumentRow) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE documents SET type = ?2, title = ?3, path = ?4, status = ?5, revision = ?6,
            updated_at = ?7, updated_by = ?8, client = ?9, content_sha256 = ?10,
            archived_at = ?11, archived_by = ?12, archive_reason = ?13, multifile = ?14,
            main_revision = ?15, status_changed_at = ?16, status_changed_by = ?17
         WHERE id = ?1",
        params![
            doc.id,
            doc.doc_type,
            doc.title,
            doc.path,
            doc.status,
            doc.revision,
            doc.updated_at,
            doc.updated_by,
            doc.client,
            doc.content_sha256,
            doc.archived_at,
            doc.archived_by,
            doc.archive_reason,
            doc.multifile,
            doc.main_revision,
            doc.status_changed_at,
            doc.status_changed_by,
        ],
    )?;
    Ok(())
}

/// The document with this ID, archived or not.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn get_document(conn: &Connection, id: &str) -> rusqlite::Result<Option<DocumentRow>> {
    conn.query_row(&format!("{SELECT} WHERE d.id = ?1"), [id], from_row)
        .optional()
}

/// Every live document, by ID.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn live_documents(conn: &Connection) -> rusqlite::Result<Vec<DocumentRow>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE d.archived_at IS NULL ORDER BY d.project_id, d.seq"
    ))?;
    stmt.query_map([], from_row)?.collect()
}

/// The live documents of one project, by sequence number.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn live_documents_in(conn: &Connection, project_id: i64) -> rusqlite::Result<Vec<DocumentRow>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE d.archived_at IS NULL AND d.project_id = ?1 ORDER BY d.seq"
    ))?;
    stmt.query_map([project_id], from_row)?.collect()
}

/// Whether a live document other than `except` uses `path`, compared
/// without ASCII case so that case-insensitive file systems cannot clash.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn path_taken(conn: &Connection, path: &str, except: Option<&str>) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM documents
         WHERE archived_at IS NULL AND path = ?1 COLLATE NOCASE AND id IS NOT ?2)",
        params![path, except],
        |row| row.get(0),
    )
}

/// Listing order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Most recently updated first.
    #[default]
    UpdatedDesc,
    /// Least recently updated first.
    UpdatedAsc,
    /// Newest first.
    CreatedDesc,
    /// Oldest first.
    CreatedAsc,
    /// By title, A to Z.
    Title,
    /// By title, Z to A.
    TitleDesc,
    /// By type, A to Z.
    TypeAsc,
    /// By type, Z to A.
    TypeDesc,
    /// By status, A to Z.
    StatusAsc,
    /// By status, Z to A.
    StatusDesc,
    /// Fewest revisions first.
    RevisionAsc,
    /// Most revisions first.
    RevisionDesc,
    /// By document ID: project key, then number.
    IdAsc,
    /// By document ID, last first.
    IdDesc,
}

impl Sort {
    fn order_by(self) -> &'static str {
        match self {
            // Ties break by project, then number, in the sort's direction;
            // within one project that is the number alone, as before.
            Self::UpdatedDesc => "d.updated_at DESC, d.project_id DESC, d.seq DESC",
            Self::UpdatedAsc => "d.updated_at ASC, d.project_id ASC, d.seq ASC",
            Self::CreatedDesc => "d.seq DESC, d.project_id DESC",
            Self::CreatedAsc => "d.seq ASC, d.project_id ASC",
            Self::Title => "d.title COLLATE NOCASE ASC, d.project_id ASC, d.seq ASC",
            Self::TitleDesc => "d.title COLLATE NOCASE DESC, d.project_id DESC, d.seq DESC",
            Self::TypeAsc => "d.type ASC, d.project_id ASC, d.seq ASC",
            Self::TypeDesc => "d.type DESC, d.project_id DESC, d.seq DESC",
            Self::StatusAsc => "d.status ASC, d.project_id ASC, d.seq ASC",
            Self::StatusDesc => "d.status DESC, d.project_id DESC, d.seq DESC",
            Self::RevisionAsc => "d.revision ASC, d.project_id ASC, d.seq ASC",
            Self::RevisionDesc => "d.revision DESC, d.project_id DESC, d.seq DESC",
            Self::IdAsc => "p.key ASC, d.seq ASC",
            Self::IdDesc => "p.key DESC, d.seq DESC",
        }
    }
}

/// Which live documents to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery<'a> {
    /// Project row ID.
    pub project_id: i64,
    /// Only this type, if set.
    pub doc_type: Option<&'a str>,
    /// Only this status, if set.
    pub status: Option<&'a str>,
    /// Order.
    pub sort: Sort,
    /// Rows to skip.
    pub offset: u64,
    /// Most rows to return.
    pub limit: u64,
}

/// One page of live documents and the total number matching.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn list_documents(
    conn: &Connection,
    query: &ListQuery<'_>,
) -> rusqlite::Result<(Vec<DocumentRow>, u64)> {
    list_documents_across(
        conn,
        &ListAcrossQuery {
            project_ids: &[query.project_id],
            doc_types: query.doc_type.as_slice(),
            statuses: query.status.as_slice(),
            marked: None,
            sort: query.sort,
            offset: query.offset,
            limit: query.limit,
        },
    )
}

/// Which live documents of several projects to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListAcrossQuery<'a> {
    /// Project row IDs; none lists nothing.
    pub project_ids: &'a [i64],
    /// Only these types; every type when empty.
    pub doc_types: &'a [&'a str],
    /// Only these statuses; every status when empty.
    pub statuses: &'a [&'a str],
    /// Only the documents this user put this mark on, as `(user ID,
    /// mark)` (the web interface's starred filter, JD-84).
    pub marked: Option<(&'a str, &'a str)>,
    /// Order.
    pub sort: Sort,
    /// Rows to skip.
    pub offset: u64,
    /// Most rows to return.
    pub limit: u64,
}

/// One page of the live documents of several projects, and the total
/// number matching.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn list_documents_across(
    conn: &Connection,
    query: &ListAcrossQuery<'_>,
) -> rusqlite::Result<(Vec<DocumentRow>, u64)> {
    if query.project_ids.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut values: Vec<SqlValue> = Vec::new();
    let marks = |n: usize| vec!["?"; n].join(", ");
    let mut filter = format!(
        "WHERE d.archived_at IS NULL AND d.project_id IN ({})",
        marks(query.project_ids.len())
    );
    values.extend(query.project_ids.iter().map(|id| SqlValue::Integer(*id)));
    for (column, wanted) in [("d.type", query.doc_types), ("d.status", query.statuses)] {
        if !wanted.is_empty() {
            let _ = write!(filter, " AND {column} IN ({})", marks(wanted.len()));
            values.extend(wanted.iter().map(|v| SqlValue::Text((*v).to_owned())));
        }
    }
    if let Some((user_id, mark)) = query.marked {
        filter.push_str(
            " AND d.id IN (SELECT document_id FROM user_marks WHERE user_id = ? AND mark = ?)",
        );
        values.push(SqlValue::Text(user_id.to_owned()));
        values.push(SqlValue::Text(mark.to_owned()));
    }
    let total = conn.query_row(
        &format!("SELECT count(*) FROM documents d {filter}"),
        params_from_iter(&values),
        |row| row.get(0),
    )?;
    values.push(SqlValue::Integer(
        i64::try_from(query.limit).unwrap_or(i64::MAX),
    ));
    values.push(SqlValue::Integer(
        i64::try_from(query.offset).unwrap_or(i64::MAX),
    ));
    let mut stmt = conn.prepare(&format!(
        "{SELECT} {filter} ORDER BY {} LIMIT ? OFFSET ?",
        query.sort.order_by()
    ))?;
    let rows = stmt
        .query_map(params_from_iter(&values), from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((rows, total))
}

/// One revision of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionRow {
    /// Document ID.
    pub document_id: String,
    /// Revision number.
    pub revision: u64,
    /// History commit holding this revision.
    pub commit_id: String,
    /// Vault-relative path at this revision.
    pub path: String,
    /// What happened, e.g. `create` or `rename`.
    pub action: String,
    /// Key name.
    pub author: String,
    /// MCP client name.
    pub client: String,
    /// Commit subject.
    pub summary: String,
    /// Time.
    pub created_at: String,
}

/// Inserts a revision row.
///
/// # Errors
///
/// Returns an error when the revision exists or the statement fails.
pub fn insert_revision(conn: &Connection, rev: &RevisionRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO revisions (document_id, revision, commit_id, path, action, author, client,
            summary, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            rev.document_id,
            rev.revision,
            rev.commit_id,
            rev.path,
            rev.action,
            rev.author,
            rev.client,
            rev.summary,
            rev.created_at,
        ],
    )?;
    Ok(())
}

const REVISION_COLUMNS: &str = "document_id, revision, commit_id, path, action, author, client,
    summary, created_at";

fn revision_from_row(row: &Row<'_>) -> rusqlite::Result<RevisionRow> {
    Ok(RevisionRow {
        document_id: row.get(0)?,
        revision: row.get(1)?,
        commit_id: row.get(2)?,
        path: row.get(3)?,
        action: row.get(4)?,
        author: row.get(5)?,
        client: row.get(6)?,
        summary: row.get(7)?,
        created_at: row.get(8)?,
    })
}

/// A page of a document's revisions, newest first.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn list_revisions(
    conn: &Connection,
    document_id: &str,
    offset: u64,
    limit: u64,
) -> rusqlite::Result<Vec<RevisionRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {REVISION_COLUMNS} FROM revisions WHERE document_id = ?1
         ORDER BY revision DESC LIMIT ?2 OFFSET ?3"
    ))?;
    stmt.query_map(params![document_id, limit, offset], revision_from_row)?
        .collect()
}

/// The revisions of a document that did one of `actions`, oldest first.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn revisions_by_action(
    conn: &Connection,
    document_id: &str,
    actions: &[&str],
) -> rusqlite::Result<Vec<RevisionRow>> {
    let marks = vec!["?"; actions.len()].join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT {REVISION_COLUMNS} FROM revisions WHERE document_id = ? AND action IN ({marks})
         ORDER BY revision"
    ))?;
    let values = std::iter::once(document_id).chain(actions.iter().copied());
    stmt.query_map(rusqlite::params_from_iter(values), revision_from_row)?
        .collect()
}

/// Archived documents, most recently archived first, optionally of one
/// project.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn archived_documents(
    conn: &Connection,
    project_id: Option<i64>,
    doc_type: Option<&str>,
) -> rusqlite::Result<Vec<DocumentRow>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE d.archived_at IS NOT NULL AND (?1 IS NULL OR d.project_id = ?1)
         AND (?2 IS NULL OR d.type = ?2)
         ORDER BY d.archived_at DESC, d.project_id, d.seq DESC"
    ))?;
    stmt.query_map(params![project_id, doc_type], from_row)?
        .collect()
}

/// One revision of a document.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn get_revision(
    conn: &Connection,
    document_id: &str,
    revision: u64,
) -> rusqlite::Result<Option<RevisionRow>> {
    conn.query_row(
        &format!(
            "SELECT {REVISION_COLUMNS} FROM revisions WHERE document_id = ?1 AND revision = ?2"
        ),
        params![document_id, revision],
        revision_from_row,
    )
    .optional()
}

/// Live and archived document counts per project, by project name.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn document_counts(conn: &Connection) -> rusqlite::Result<Vec<(String, String, u64, u64)>> {
    let mut stmt = conn.prepare(
        "SELECT p.name, p.key,
                COUNT(d.id) FILTER (WHERE d.archived_at IS NULL),
                COUNT(d.id) FILTER (WHERE d.archived_at IS NOT NULL)
         FROM projects p LEFT JOIN documents d ON d.project_id = p.id
         GROUP BY p.id ORDER BY p.name",
    )?;
    stmt.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?
    .collect()
}

/// When the latest revision was recorded, if any.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn last_change_at(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT MAX(created_at) FROM revisions", [], |row| {
        row.get(0)
    })
}

/// The live document whose title, or one of whose aliases, is `target`
/// (ignoring case), for a wiki link. A document in `project` wins, then a
/// title over an alias, then the oldest.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn find_by_title(
    conn: &Connection,
    project: &str,
    target: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT d.id FROM documents d JOIN projects p ON p.id = d.project_id
         WHERE d.archived_at IS NULL
           AND (d.title = ?2 COLLATE NOCASE
                OR EXISTS (SELECT 1 FROM doc_fields f
                           WHERE f.document_id = d.id AND f.file_id IS NULL
                             AND f.key = 'aliases' AND f.value = ?2))
         ORDER BY p.name = ?1 DESC, d.title = ?2 COLLATE NOCASE DESC, d.project_id, d.seq
         LIMIT 1",
        [project, target],
        |row| row.get(0),
    )
    .optional()
}

/// The archived document whose title is `target` (ignoring case): the one
/// archived last, then one in `project`. The index has no aliases of what is
/// in the archive.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn find_archived_by_title(
    conn: &Connection,
    project: &str,
    target: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT d.id FROM documents d JOIN projects p ON p.id = d.project_id
         WHERE d.archived_at IS NOT NULL AND d.title = ?2 COLLATE NOCASE
         ORDER BY d.archived_at DESC, p.name = ?1 DESC, d.project_id, d.seq DESC
         LIMIT 1",
        [project, target],
        |row| row.get(0),
    )
    .optional()
}

/// The live files of `document_id` whose path is `target`, or ends with
/// `/<target>` (ignoring case), for a wiki link.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn find_files(
    conn: &Connection,
    document_id: &str,
    target: &str,
) -> rusqlite::Result<Vec<String>> {
    let escaped = target
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let mut stmt = conn.prepare(
        "SELECT path FROM document_files
         WHERE document_id = ?1 AND archived_at IS NULL
           AND (path = ?2 COLLATE NOCASE OR path LIKE '%/' || ?3 ESCAPE '\\')
         ORDER BY path",
    )?;
    let rows = stmt.query_map([document_id, target, &escaped], |row| row.get(0))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{insert_project, open_in_memory};

    fn doc(project_id: i64, seq: u64, path: &str, updated: &str) -> DocumentRow {
        DocumentRow {
            id: format!("JD-{seq}"),
            project_id,
            project: "joedocs".into(),
            seq,
            doc_type: "plans".into(),
            title: format!("Doc {seq}"),
            path: path.into(),
            status: "draft".into(),
            revision: 1,
            created_at: "t".into(),
            created_by: "laptop".into(),
            updated_at: updated.into(),
            updated_by: "laptop".into(),
            client: "test".into(),
            content_sha256: vec![0; 32],
            archived_at: None,
            archived_by: None,
            archive_reason: None,
            multifile: false,
            main_revision: 1,
            status_changed_at: None,
            status_changed_by: None,
        }
    }

    #[test]
    fn live_paths_are_unique_without_case_until_archived() {
        let conn = open_in_memory().unwrap();
        let p = insert_project(&conn, "joedocs", "JD", "JoeDocs", "t").unwrap();
        let mut first = doc(p, 1, "joedocs/plans/A.md", "1");
        insert_document(&conn, &first).unwrap();
        assert!(path_taken(&conn, "joedocs/plans/a.md", None).unwrap());
        assert!(!path_taken(&conn, "joedocs/plans/a.md", Some("JD-1")).unwrap());
        assert!(insert_document(&conn, &doc(p, 2, "joedocs/plans/a.MD", "1")).is_err());

        first.archived_at = Some("t".into());
        save_document(&conn, &first).unwrap();
        assert!(!path_taken(&conn, "joedocs/plans/A.md", None).unwrap());
        insert_document(&conn, &doc(p, 2, "joedocs/plans/A.md", "1")).unwrap();
        assert_eq!(get_document(&conn, "JD-1").unwrap(), Some(first));
        assert_eq!(get_document(&conn, "JD-9").unwrap(), None);
    }

    #[test]
    fn listing_filters_sorts_and_pages() {
        let conn = open_in_memory().unwrap();
        let p = insert_project(&conn, "joedocs", "JD", "JoeDocs", "t").unwrap();
        for (seq, updated) in [(1, "3"), (2, "1"), (3, "2")] {
            insert_document(&conn, &doc(p, seq, &format!("x/{seq}.md"), updated)).unwrap();
        }
        let mut other = doc(p, 4, "x/4.md", "9");
        other.doc_type = "ideas".into();
        other.status = "done".into();
        insert_document(&conn, &other).unwrap();

        let ids = |query: &ListQuery<'_>| {
            let (rows, total) = list_documents(&conn, query).unwrap();
            (rows.into_iter().map(|d| d.seq).collect::<Vec<_>>(), total)
        };
        let mut query = ListQuery {
            project_id: p,
            doc_type: Some("plans"),
            status: None,
            sort: Sort::UpdatedDesc,
            offset: 0,
            limit: 10,
        };
        assert_eq!(ids(&query), (vec![1, 3, 2], 3));
        query.sort = Sort::UpdatedAsc;
        assert_eq!(ids(&query), (vec![2, 3, 1], 3));
        query.sort = Sort::CreatedDesc;
        assert_eq!(ids(&query), (vec![3, 2, 1], 3));
        query.sort = Sort::Title;
        query.offset = 1;
        query.limit = 1;
        assert_eq!(ids(&query), (vec![2], 3));
        query.sort = Sort::CreatedAsc;
        query.doc_type = None;
        query.status = Some("done");
        query.offset = 0;
        assert_eq!(ids(&query), (vec![4], 1));
    }

    #[test]
    fn every_column_order_breaks_ties_by_sequence_in_its_direction() {
        let conn = open_in_memory().unwrap();
        let p = insert_project(&conn, "joedocs", "JD", "JoeDocs", "t").unwrap();
        // `(seq, title, type, status, revision)`; seq 9 and 10 compare as
        // numbers, not as the text of their IDs.
        for (seq, title, doc_type, status, revision) in [
            (10, "b", "plans", "draft", 2),
            (9, "B", "ideas", "done", 1),
            (2, "a", "plans", "draft", 2),
        ] {
            let mut row = doc(p, seq, &format!("x/{seq}.md"), "1");
            row.title = title.into();
            row.doc_type = doc_type.into();
            row.status = status.into();
            row.revision = revision;
            insert_document(&conn, &row).unwrap();
        }
        let seqs = |sort| {
            let query = ListQuery {
                project_id: p,
                doc_type: None,
                status: None,
                sort,
                offset: 0,
                limit: 10,
            };
            let (rows, _) = list_documents(&conn, &query).unwrap();
            rows.into_iter().map(|d| d.seq).collect::<Vec<_>>()
        };
        assert_eq!(seqs(Sort::CreatedAsc), [2, 9, 10]);
        assert_eq!(seqs(Sort::CreatedDesc), [10, 9, 2]);
        assert_eq!(seqs(Sort::Title), [2, 9, 10]);
        assert_eq!(seqs(Sort::TitleDesc), [10, 9, 2]);
        assert_eq!(seqs(Sort::TypeAsc), [9, 2, 10]);
        assert_eq!(seqs(Sort::TypeDesc), [10, 2, 9]);
        assert_eq!(seqs(Sort::StatusAsc), [9, 2, 10]);
        assert_eq!(seqs(Sort::StatusDesc), [10, 2, 9]);
        assert_eq!(seqs(Sort::RevisionAsc), [9, 2, 10]);
        assert_eq!(seqs(Sort::RevisionDesc), [10, 2, 9]);
    }

    #[test]
    fn revisions_round_trip() {
        let conn = open_in_memory().unwrap();
        let p = insert_project(&conn, "joedocs", "JD", "JoeDocs", "t").unwrap();
        insert_document(&conn, &doc(p, 1, "x/1.md", "1")).unwrap();
        let rev = RevisionRow {
            document_id: "JD-1".into(),
            revision: 1,
            commit_id: "abc".into(),
            path: "x/1.md".into(),
            action: "create".into(),
            author: "laptop".into(),
            client: "test".into(),
            summary: "Create JD-1".into(),
            created_at: "t".into(),
        };
        insert_revision(&conn, &rev).unwrap();
        assert!(insert_revision(&conn, &rev).is_err());
        assert_eq!(get_revision(&conn, "JD-1", 1).unwrap(), Some(rev));
        assert_eq!(get_revision(&conn, "JD-1", 2).unwrap(), None);
    }
}
