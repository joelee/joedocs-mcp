//! SQLite access: connection setup, embedded migrations versioned with
//! `PRAGMA user_version`, and queries for projects, API keys, documents and
//! revisions.
//!
//! Queries are free functions over a [`Connection`], so callers can run
//! them inside a transaction (which dereferences to a connection). See
//! `docs/plan.md` section 10.

mod admin;
mod answers;
mod approvals;
mod comments;
mod documents;
mod files;
mod keys;
mod links;
mod marks;
mod projects;
mod roles;
mod search;
mod settings;
mod suggest;
mod users;

use std::path::Path;

pub use admin::{
    AdminSecrets, AdminTokenRow, SessionKind, SessionRow, admin_secrets, find_admin_token_by_id,
    find_admin_token_by_name, find_session, insert_admin_token, insert_session, list_admin_tokens,
    record_failed_login, record_login, revoke_admin_token, revoke_session, touch_session,
};
pub use answers::{
    AnswerSet, AnswerSetRow, Asked, Given, QuestionRow, SentAnswer, Signed, UnsentRow,
    answer_sets_of, clear_unsent_of_document, clear_unsent_of_user, documents_with_questions,
    index_questions, insert_answer_set, is_answer_set, last_answers_seq, questions_of,
    save_answer_set, set_answers, set_last_answers_seq, set_unsent_answers, unindex_file_questions,
    unindex_main_questions, unsent_answers,
};
pub use approvals::{
    ApprovalAction, ApprovalKind, ApprovalRow, document_approvals, insert_approval,
    last_approval_seq, set_last_approval_seq,
};
pub use comments::{
    CommentRow, document_comments, get_comment, index_comment, insert_comment, last_before,
    last_comment_seq, live_comment_counts, save_comment, set_last_comment_seq, unindex_comment,
};
pub use documents::{
    DocumentRow, ListAcrossQuery, ListQuery, RevisionRow, Sort, archived_documents,
    document_counts, find_archived_by_title, find_by_title, find_files, get_document, get_revision,
    insert_document, insert_revision, last_change_at, list_documents, list_documents_across,
    list_revisions, live_documents, live_documents_in, path_taken, revisions_by_action,
    save_document,
};
pub use files::{
    FileChange, FileRow, RevisionFileRow, count_live_files, file_by_id, files_of, find_live_file,
    insert_file, insert_revision_file, live_files, revision_files, save_file,
};
pub use keys::{
    KeyNameRows, KeyRow, PastName, find_key_by_id, find_key_by_name, find_key_by_past_name,
    insert_key, insert_past_name, key_name_rows, key_name_taken, key_secret, list_keys, past_names,
    reactivate_key, remove_grant, revoke_key, set_grant, set_key_name, set_key_secret, touch_key,
};
pub use links::{
    FieldLink, IncomingTextLink, documents_naming, file_field, file_headings, files_quick_linking,
    files_wiki_linking, incoming_fields, incoming_text_links, index_comment_links,
    index_file_links, index_main_links, key_values, main_field, outgoing_fields,
    unindex_comment_links, unindex_file_links, unindex_main_links,
};
pub use marks::{
    clear_mark, clear_marks_of, count_marked_in, has_mark, marked_among, marked_by, record_latest,
    set_mark,
};
pub use projects::{
    ProjectRow, allocate_seq, find_project, find_project_by_id, insert_project, list_projects,
    raise_next_seq, set_project_owner, set_project_title,
};
pub use roles::{
    GlobalRole, Role, clear_project_role, clear_project_roles_of, project_role, project_roles_of,
    project_roles_on, projects_owned_by, set_project_role, set_user_role,
};
pub use rusqlite::{Connection, Error as SqlError};
use rusqlite::{OptionalExtension as _, params};
pub use search::{
    ColumnFilter, CommentHitRow, DocumentColumn, LinkFilter, SearchQuery, SearchRow,
    clear_documents, file_fts_rowid, files_mentioning, fts_rowid, index_document, index_file,
    main_writer_keys, search_comments, search_documents, unindex_document, unindex_file,
};
pub use settings::{
    MAX_PROJECT_SETS, MAX_WEB_UI_CONFIG_BYTES, Saved, SetRefusal, clear_web_ui_config,
    create_project_set, delete_project_set, is_set_id, save_seen_project_set,
    set_active_project_set, set_themes, update_project_set, web_ui_config,
};
pub use suggest::{
    Entry, Narrow, documents_by_number, newest, text_matches, title_matches, title_word_held,
    title_words,
};
pub use users::{
    DeviceRow, ThrottleRow, UserRow, UserSecrets, UserSessionRow, clear_totp, confirm_totp,
    devices_of, end_setup, find_device, find_user_by_id, find_user_by_name, find_user_session,
    insert_device, insert_user, insert_user_session, list_users, record_device_failure,
    record_totp_step, record_user_login, rehash_password, renew_device, revoke_all_of,
    revoke_device, revoke_others, revoke_user_session, set_initial_password, set_password,
    set_user_disabled, set_user_email, set_user_removed, start_setup, throttle_clear,
    throttle_failure, throttle_of, throttle_rows, touch_device, touch_user_session, user_secrets,
};

/// Schema migrations, applied in order. The schema version
/// (`PRAGMA user_version`) is the number applied.
const MIGRATIONS: &[&str] = &[
    include_str!("migrations/0001_core.sql"),
    include_str!("migrations/0002_audit.sql"),
    include_str!("migrations/0003_search.sql"),
    include_str!("migrations/0004_admin.sql"),
    include_str!("migrations/0005_files.sql"),
    include_str!("migrations/0006_web_sessions.sql"),
    include_str!("migrations/0007_users.sql"),
    include_str!("migrations/0008_sign_in_lock.sql"),
    include_str!("migrations/0009_user_marks.sql"),
    include_str!("migrations/0010_web_ui_config.sql"),
    include_str!("migrations/0011_key_names.sql"),
    include_str!("migrations/0012_titles.sql"),
    include_str!("migrations/0013_project_owner.sql"),
    include_str!("migrations/0014_status_changed.sql"),
    include_str!("migrations/0015_comments.sql"),
    include_str!("migrations/0016_doc_links.sql"),
    include_str!("migrations/0017_roles.sql"),
    include_str!("migrations/0018_file_created_key.sql"),
    include_str!("migrations/0019_approvals.sql"),
    include_str!("migrations/0020_answers.sql"),
];

/// The schema version this build expects.
pub const SCHEMA_VERSION: usize = MIGRATIONS.len();

/// A database operation failed.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// SQLite reported an error.
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The database was written by a newer version of this program.
    #[error("database schema version {found} is newer than this build supports ({supported})")]
    NewerSchema {
        /// Version found in the file.
        found: usize,
        /// Latest version this build knows.
        supported: usize,
    },
}

/// Opens (creating if needed) the database at `path` and migrates it.
///
/// # Errors
///
/// Returns an error when SQLite cannot open or migrate the file.
pub fn open(path: &Path) -> Result<Connection, DbError> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    configure(conn)
}

/// Opens an in-memory database, migrated. For tests.
///
/// # Errors
///
/// Returns an error when SQLite fails.
pub fn open_in_memory() -> Result<Connection, DbError> {
    configure(Connection::open_in_memory()?)
}

fn configure(mut conn: Connection) -> Result<Connection, DbError> {
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<(), DbError> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let found = usize::try_from(found).unwrap_or(usize::MAX);
    if found > SCHEMA_VERSION {
        return Err(DbError::NewerSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(found) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// One audited tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry<'a> {
    /// Time of the call.
    pub at: &'a str,
    /// API key ID.
    pub api_key_id: &'a str,
    /// API key name.
    pub key_name: &'a str,
    /// MCP client name.
    pub client: &'a str,
    /// Tool name.
    pub tool: &'a str,
    /// Document the call targeted, if any.
    pub document_id: Option<&'a str>,
    /// `ok` or an error code.
    pub outcome: &'a str,
}

/// Appends an audit entry.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn insert_audit(conn: &Connection, entry: &AuditEntry<'_>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO audit_log (at, api_key_id, key_name, client, tool, document_id, outcome)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            entry.at,
            entry.api_key_id,
            entry.key_name,
            entry.client,
            entry.tool,
            entry.document_id,
            entry.outcome
        ],
    )?;
    Ok(())
}

/// Appends an audit entry for an admin API or web interface call, naming
/// the signed-in user when there is one (migration 7). MCP calls use
/// [`insert_audit`], which leaves the user columns empty.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn insert_admin_audit(
    conn: &Connection,
    entry: &AuditEntry<'_>,
    user: Option<(&str, &str)>,
    target_key_id: Option<&str>,
) -> rusqlite::Result<()> {
    let (user_id, user_name) = user.unzip();
    conn.execute(
        "INSERT INTO audit_log (at, api_key_id, key_name, client, tool, document_id, outcome,
             user_id, user_name, target_key_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            entry.at,
            entry.api_key_id,
            entry.key_name,
            entry.client,
            entry.tool,
            entry.document_id,
            entry.outcome,
            user_id,
            user_name,
            target_key_id
        ],
    )?;
    Ok(())
}

/// The newest `limit` audit entries of the key `key_id`: its own calls and
/// the admin actions done to it (migration 11, JD-102 D-02).
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn key_audit(conn: &Connection, key_id: &str, limit: u64) -> rusqlite::Result<Vec<AuditRow>> {
    let mut stmt = conn.prepare(
        "SELECT at, api_key_id, key_name, client, tool, document_id, outcome, user_name,
                rowid AS seq
         FROM audit_log WHERE api_key_id = ?1
         UNION ALL
         SELECT at, api_key_id, key_name, client, tool, document_id, outcome, user_name, rowid
         FROM audit_log WHERE target_key_id = ?1 AND api_key_id <> ?1
         ORDER BY at DESC, seq DESC LIMIT ?2",
    )?;
    stmt.query_map(params![key_id, limit], audit_row)?.collect()
}

fn audit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditRow> {
    Ok(AuditRow {
        at: row.get(0)?,
        api_key_id: row.get(1)?,
        key_name: row.get(2)?,
        client: row.get(3)?,
        tool: row.get(4)?,
        document_id: row.get(5)?,
        outcome: row.get(6)?,
        user_name: row.get(7)?,
    })
}

/// Conditions of an audit log read; `None` means any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditQuery<'a> {
    /// Only entries at or after this time (`YYYY-MM-DDTHH:MM:SSZ`).
    pub since: Option<&'a str>,
    /// Only entries before this time.
    pub until: Option<&'a str>,
    /// Only this key name.
    pub key_name: Option<&'a str>,
    /// Only this tool.
    pub tool: Option<&'a str>,
    /// Only tools that start with this text (matched exactly, case
    /// included).
    pub tool_prefix: Option<&'a str>,
    /// Only this document.
    pub document_id: Option<&'a str>,
    /// Only this outcome (`ok` or an error code).
    pub outcome: Option<&'a str>,
    /// Every outcome but this one (`ok` for the refusals).
    pub outcome_not: Option<&'a str>,
    /// Every tool but this one.
    pub tool_not: Option<&'a str>,
    /// Every tool that does not start with this text (case included).
    pub tool_not_prefix: Option<&'a str>,
    /// Entries to skip.
    pub offset: u64,
    /// Most entries to return.
    pub limit: u64,
}

/// One stored audit entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    /// Time of the call.
    pub at: String,
    /// API key or admin token ID.
    pub api_key_id: String,
    /// Key or token name.
    pub key_name: String,
    /// Client name.
    pub client: String,
    /// Tool name, `admin:<operation>` for the admin API.
    pub tool: String,
    /// Document the call targeted, if any.
    pub document_id: Option<String>,
    /// `ok` or an error code.
    pub outcome: String,
    /// The signed-in user who made an admin call, if one did (0.5.1).
    pub user_name: Option<String>,
}

/// A page of audit entries, newest first, and how many match.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn list_audit(
    conn: &Connection,
    query: &AuditQuery<'_>,
) -> rusqlite::Result<(Vec<AuditRow>, u64)> {
    let filter = "WHERE (?1 IS NULL OR at >= ?1) AND (?2 IS NULL OR at < ?2)
        AND (?3 IS NULL OR key_name = ?3) AND (?4 IS NULL OR tool = ?4)
        AND (?5 IS NULL OR substr(tool, 1, length(?5)) = ?5)
        AND (?6 IS NULL OR document_id = ?6) AND (?7 IS NULL OR outcome = ?7)
        AND (?8 IS NULL OR outcome <> ?8) AND (?9 IS NULL OR tool <> ?9)
        AND (?10 IS NULL OR substr(tool, 1, length(?10)) <> ?10)";
    let conditions = params![
        query.since,
        query.until,
        query.key_name,
        query.tool,
        query.tool_prefix,
        query.document_id,
        query.outcome,
        query.outcome_not,
        query.tool_not,
        query.tool_not_prefix,
    ];
    let total = conn.query_row(
        &format!("SELECT count(*) FROM audit_log {filter}"),
        conditions,
        |row| row.get(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT at, api_key_id, key_name, client, tool, document_id, outcome, user_name
         FROM audit_log {filter} ORDER BY at DESC, rowid DESC LIMIT ?11 OFFSET ?12"
    ))?;
    let rows = stmt
        .query_map(
            params![
                query.since,
                query.until,
                query.key_name,
                query.tool,
                query.tool_prefix,
                query.document_id,
                query.outcome,
                query.outcome_not,
                query.tool_not,
                query.tool_not_prefix,
                query.limit,
                query.offset,
            ],
            |row| {
                Ok(AuditRow {
                    at: row.get(0)?,
                    api_key_id: row.get(1)?,
                    key_name: row.get(2)?,
                    client: row.get(3)?,
                    tool: row.get(4)?,
                    document_id: row.get(5)?,
                    outcome: row.get(6)?,
                    user_name: row.get(7)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((rows, total))
}

/// Meta key holding the history commit the index was last updated to.
const HISTORY_HEAD: &str = "history_head";

/// Meta key holding the history commit that last changed a key file
/// (`.joedocs.toml`), the server's or a project's; empty when none has
/// (JD-164 REQ-11).
const KEY_FILES_HEAD: &str = "key_files_head";

/// Meta key holding the [`INDEX_FORMAT`] the index was last rebuilt with.
const INDEX_FORMAT_KEY: &str = "index_format";

/// The layout of the rebuildable index (documents, revisions and search).
/// A database recording another value is rebuilt by `joedocs reindex`,
/// which `serve` runs on start. Bump it when the index gains data that
/// only a rebuild can fill in: 3 (0.7.2) for the links table and the
/// sub-files' headings (JD-138 D-13), and 4 (0.7.7) for the quick links to
/// headings, which were read differently before (JD-164 D-18).
pub const INDEX_FORMAT: &str = "4";

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// The history commit the index reflects, or `None` before the first.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn history_head(conn: &Connection) -> rusqlite::Result<Option<String>> {
    meta(conn, HISTORY_HEAD)
}

/// The `meta` key prefix of a project's reviewed `AGENTS.md` revision
/// (JD-89 D-04): kept beside the history head, never touched by `reindex`.
const AGENTS_REVIEWED: &str = "agents_reviewed:";

/// The project revision a signed-in user last marked `project`'s
/// `AGENTS.md` reviewed at, 0 when never.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn agents_reviewed(conn: &Connection, project: &str) -> rusqlite::Result<u64> {
    Ok(meta(conn, &format!("{AGENTS_REVIEWED}{project}"))?
        .and_then(|value| value.parse().ok())
        .unwrap_or(0))
}

/// Records that `project`'s `AGENTS.md` was reviewed at `revision`.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_agents_reviewed(
    conn: &Connection,
    project: &str,
    revision: u64,
) -> rusqlite::Result<()> {
    set_meta(
        conn,
        &format!("{AGENTS_REVIEWED}{project}"),
        &revision.to_string(),
    )
}

/// Records the history commit the index now reflects.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_history_head(conn: &Connection, commit: &str) -> rusqlite::Result<()> {
    set_meta(conn, HISTORY_HEAD, commit)
}

/// Forgets the history commit, for an index rebuilt from an empty history.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_history_head(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM meta WHERE key = ?1", [HISTORY_HEAD])?;
    Ok(())
}

/// The history commit that last changed a key file, empty when none has.
/// `None` in a database from before 0.7.7 that no rebuild has filled in.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn key_files_head(conn: &Connection) -> rusqlite::Result<Option<String>> {
    meta(conn, KEY_FILES_HEAD)
}

/// Records the history commit that last changed a key file, empty for none.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_key_files_head(conn: &Connection, commit: &str) -> rusqlite::Result<()> {
    set_meta(conn, KEY_FILES_HEAD, commit)
}

/// Whether the index was built with this build's [`INDEX_FORMAT`].
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn index_format_current(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(meta(conn, INDEX_FORMAT_KEY)?.as_deref() == Some(INDEX_FORMAT))
}

/// Records that the index matches this build's [`INDEX_FORMAT`].
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_index_format(conn: &Connection) -> rusqlite::Result<()> {
    set_meta(conn, INDEX_FORMAT_KEY, INDEX_FORMAT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_set_the_schema_version_and_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        drop(conn);
        open(&path).unwrap();
    }

    #[test]
    fn a_version_4_database_migrates_to_multi_file_documents_with_its_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..4] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 4).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256)
                 VALUES ('JD-1', 1, 1, 'plans', 'Plan', 'joedocs/plans/Plan.md', 'draft', 3,
                 't', 'laptop', 'u', 'laptop', 'test', x'00');
             INSERT INTO doc_fields (document_id, key, value) VALUES ('JD-1', 'status', 'draft');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let row = get_document(&conn, "JD-1").unwrap().unwrap();
        assert_eq!(
            (row.revision, row.main_revision, row.multifile),
            (3, 3, false)
        );
        let fields: (String, Option<i64>) = conn
            .query_row("SELECT value, file_id FROM doc_fields", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(fields, ("draft".to_owned(), None));
        assert_eq!(live_files(&conn, "JD-1").unwrap(), []);
        assert!(!index_format_current(&conn).unwrap(), "a reindex follows");
    }

    #[test]
    fn a_version_5_database_gains_session_kinds_with_existing_sessions_as_api() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..5] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 5).unwrap();
        tx.execute_batch(
            "INSERT INTO admin_tokens (id, name, secret_sha256, totp_secret, created_at)
                 VALUES ('a1', 'laptop', x'00', x'00', 't');
             INSERT INTO admin_sessions (id, admin_token_id, secret_sha256, created_at, expires_at)
                 VALUES ('s1', 'a1', x'00', 't', 'u');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let session = find_session(&conn, "s1").unwrap().unwrap();
        assert_eq!(session.kind, SessionKind::Api);
        assert!(
            conn.execute(
                "UPDATE admin_sessions SET kind = 'other' WHERE id = 's1'",
                []
            )
            .is_err(),
            "kind is api or web"
        );
    }

    #[test]
    fn a_version_6_database_gains_users_with_its_tokens_sessions_keys_and_audit_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..6] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 6).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO api_keys (id, name, secret_sha256, created_at)
                 VALUES ('k1', 'laptop', x'01', 't');
             INSERT INTO grants (api_key_id, project_id, permission) VALUES ('k1', 1, 'write');
             INSERT INTO admin_tokens (id, name, secret_sha256, totp_secret, created_at)
                 VALUES ('a1', 'ops', x'00', x'00', 't');
             INSERT INTO admin_sessions (id, admin_token_id, secret_sha256, created_at, expires_at, kind)
                 VALUES ('s1', 'a1', x'00', 't', 'u', 'api'), ('w1', 'a1', x'00', 't', 'u', 'web');
             INSERT INTO audit_log (at, api_key_id, key_name, client, tool, document_id, outcome)
                 VALUES ('t', 'k1', 'laptop', 'c', 'new_document', 'JD-1', 'ok');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(SCHEMA_VERSION, 20);
        assert_eq!(find_key_by_name(&conn, "laptop").unwrap().unwrap().id, "k1");
        assert_eq!(
            find_admin_token_by_name(&conn, "ops").unwrap().unwrap().id,
            "a1"
        );
        assert_eq!(
            find_session(&conn, "s1").unwrap().unwrap().kind,
            SessionKind::Api
        );
        assert_eq!(
            find_session(&conn, "w1").unwrap().unwrap().kind,
            SessionKind::Web
        );
        let audit: (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT key_name, user_id, user_name FROM audit_log",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(audit, ("laptop".to_owned(), None, None));
        assert_eq!(list_users(&conn).unwrap(), []);
    }

    #[test]
    fn a_version_10_database_gains_key_names_and_audit_targets_with_its_rows_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..10] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 10).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO api_keys (id, name, secret_sha256, created_at, revoked_at)
                 VALUES ('k1', 'laptop', x'01', 't', NULL), ('k2', 'old', x'02', 't', 'r');
             INSERT INTO grants (api_key_id, project_id, permission) VALUES ('k1', 1, 'write');
             INSERT INTO audit_log (at, api_key_id, key_name, client, tool, document_id, outcome)
                 VALUES ('t', 'k1', 'laptop', 'c', 'new_document', 'JD-1', 'ok');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let key = find_key_by_name(&conn, "laptop").unwrap().unwrap();
        assert_eq!(key.id, "k1");
        assert_eq!(key.grants.len(), 1);
        assert_eq!(list_keys(&conn).unwrap().len(), 2);
        let audit: (String, Option<String>) = conn
            .query_row("SELECT key_name, target_key_id FROM audit_log", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(audit, ("laptop".to_owned(), None));
        assert_eq!(past_names(&conn, "k1").unwrap(), []);
        assert!(
            key_name_taken(&conn, "old").unwrap(),
            "a revoked key's name"
        );
        assert!(!key_name_taken(&conn, "new").unwrap());
    }

    #[test]
    fn a_version_12_database_gains_a_project_owner_column_left_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..12] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 12).unwrap();
        tx.execute(
            "INSERT INTO projects (name, key, title, created_at) VALUES ('p', 'P', 'P', 't')",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let project = find_project(&conn, "p").unwrap().unwrap();
        assert_eq!(project.owner_id, None);
        // The owner must be a user.
        assert!(set_project_owner(&conn, project.id, Some("no-such-user")).is_err());
        assert_eq!(find_project(&conn, "p").unwrap().unwrap().owner_id, None);
    }

    #[test]
    fn a_version_15_database_gains_the_links_table_and_file_headings_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..15] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 15).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256, multifile)
                 VALUES ('JD-1', 1, 1, 'plans', 'Plan', 'joedocs/plans/Plan/Plan.md',
                 'approved', 2, 't', 'laptop', 'u', 'laptop', 'test', x'00', 1);
             INSERT INTO document_files (document_id, path, revision, created_at, created_by,
                 updated_at, updated_by, client, content_sha256)
                 VALUES ('JD-1', 'notes/a', 2, 't', 'laptop', 't', 'laptop', 'test', x'00');",
        )
        .unwrap();
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('index_format', '2')",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let heading: Option<String> = conn
            .query_row("SELECT heading FROM document_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(heading, None);
        let links: i64 = conn
            .query_row("SELECT count(*) FROM doc_links", [], |r| r.get(0))
            .unwrap();
        assert_eq!(links, 0);
        // Only a rebuild fills them: the old index format asks for one.
        assert_eq!(INDEX_FORMAT, "4");
        assert!(!index_format_current(&conn).unwrap());
    }

    #[test]
    fn a_version_13_database_gains_provenance_columns_left_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..13] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 13).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256)
                 VALUES ('JD-1', 1, 1, 'plans', 'Plan', 'joedocs/plans/Plan/Plan.md',
                 'approved', 3, 't', 'laptop', 'u', 'laptop', 'test', x'00');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let row = get_document(&conn, "JD-1").unwrap().unwrap();
        assert_eq!((row.status_changed_at, row.status_changed_by), (None, None));
        assert_eq!((row.status.as_str(), row.revision), ("approved", 3));
    }

    #[test]
    fn a_version_14_database_gains_comments_with_no_comment_numbers_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..14] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 14).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256)
                 VALUES ('JD-1', 1, 1, 'plans', 'Plan', 'joedocs/plans/Plan/Plan.md',
                 'approved', 3, 't', 'laptop', 'u', 'laptop', 'test', x'00');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(last_comment_seq(&conn, "JD-1").unwrap(), 0);
        assert_eq!(document_comments(&conn, "JD-1").unwrap(), []);
        // Nor any approval number, since 0.7.9 (JD-173).
        assert_eq!(last_approval_seq(&conn, "JD-1").unwrap(), 0);
        assert_eq!(document_approvals(&conn, "JD-1").unwrap(), []);
        // Nor any question or answer, since 0.7.10 (JD-179).
        assert_eq!(last_answers_seq(&conn, "JD-1").unwrap(), 0);
        assert_eq!(questions_of(&conn, "JD-1").unwrap(), []);
        assert_eq!(answer_sets_of(&conn, "JD-1").unwrap(), []);
        let row = get_document(&conn, "JD-1").unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.revision), ("approved", 3));
    }

    #[test]
    fn a_version_17_database_gains_file_creation_keys_left_empty() {
        // JD-154 MED-01, JD-153 AMD01-D-03: no file from before 0.7.4 has a
        // creating key ID the server recorded.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..17] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 17).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO documents (id, project_id, seq, type, title, path, status, revision,
                 created_at, created_by, updated_at, updated_by, client, content_sha256)
                 VALUES ('JD-1', 1, 1, 'plans', 'Plan', 'joedocs/plans/Plan/Plan.md',
                 'approved', 3, 't', 'laptop', 'u', 'laptop', 'test', x'00');
             INSERT INTO document_files (document_id, path, revision, created_at, created_by,
                 updated_at, updated_by, client, content_sha256)
                 VALUES ('JD-1', 'notes', 2, 't', 'laptop', 'u', 'laptop', 'test', x'00');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!((version, SCHEMA_VERSION), (20, 20));
        let files = live_files(&conn, "JD-1").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            (
                files[0].created_by.as_str(),
                files[0].created_by_key.as_deref()
            ),
            ("laptop", None)
        );
    }

    #[test]
    fn a_version_16_database_makes_every_user_a_global_admin_with_no_project_roles_or_email() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..16] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 16).unwrap();
        tx.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'joedocs', 'JD', 'JoeDocs', 't');
             INSERT INTO users (id, name, password_hash, created_at, updated_at)
                 VALUES ('u1', 'alice', 'phc', 't', 't'), ('u2', 'bob', 'phc', 't', 't');
             UPDATE users SET removed_at = 't' WHERE name = 'bob';",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let read = |conn: &Connection| -> Vec<(String, String, Option<String>, Option<String>)> {
            conn.prepare("SELECT name, role, email, email_validated_on FROM users ORDER BY name")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            read(&conn),
            [
                ("alice".into(), "admin".into(), None, None),
                ("bob".into(), "admin".into(), None, None),
            ]
        );
        let roles: i64 = conn
            .query_row("SELECT count(*) FROM project_roles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(roles, 0);
        // A user created after the upgrade has no email either.
        insert_user(&conn, "u3", "carol", "phc", "t", "t").unwrap();
        set_user_role(&conn, "u3", GlobalRole::Reader, "t").unwrap();
        assert_eq!(
            read(&conn)[2],
            ("carol".into(), "reader".into(), None, None)
        );
        // Only the stored names are accepted.
        assert!(
            conn.execute("UPDATE users SET role = 'owner' WHERE id = 'u1'", [])
                .is_err()
        );
        assert!(
            conn.execute(
                "INSERT INTO project_roles (user_id, project_id, role, set_at, set_by)
                 VALUES ('u1', 1, 'everything', 't', 'x')",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn a_version_11_database_gains_the_title_index_filled_from_its_search_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..11] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 11).unwrap();
        tx.execute(
            "INSERT INTO doc_fts (rowid, title, body) VALUES (?1, ?2, 'Rate limits'), (-5, ?3, 'One')",
            rusqlite::params![
                search::fts_rowid(1, 7),
                "Delivery plan - Rate limiting\nThrottling",
                "items/backlog-one"
            ],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let rows = |table: &str| -> Vec<(i64, String)> {
            conn.prepare(&format!("SELECT rowid, title FROM {table} ORDER BY rowid"))
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(rows("doc_titles"), rows("doc_fts"));
        assert_eq!(rows("doc_titles").len(), 2);
        let terms: Vec<String> = conn
            .prepare("SELECT term FROM doc_title_terms ORDER BY term")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(terms.contains(&"delivery".to_owned()), "{terms:?}");
        assert!(
            terms.contains(&"limiting".to_owned()),
            "unstemmed: {terms:?}"
        );
        assert!(
            terms.contains(&"throttling".to_owned()),
            "aliases: {terms:?}"
        );
        assert!(!terms.contains(&"deliveri".to_owned()), "{terms:?}");
        let found: i64 = conn
            .query_row(
                "SELECT count(*) FROM doc_titles WHERE doc_titles MATCH '\"deli\"*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 1);
    }

    #[test]
    fn a_keys_audit_is_its_own_entries_and_those_aimed_at_it_newest_first() {
        let conn = open_in_memory().unwrap();
        let entry = |at: &'static str, key: &'static str, tool: &'static str| AuditEntry {
            at,
            api_key_id: key,
            key_name: key,
            client: "c",
            tool,
            document_id: None,
            outcome: "ok",
        };
        insert_audit(&conn, &entry("t1", "k1", "new_document")).unwrap();
        insert_audit(&conn, &entry("t2", "k2", "new_document")).unwrap();
        insert_admin_audit(
            &conn,
            &entry("t3", "a1", "admin:keys.rotate"),
            None,
            Some("k1"),
        )
        .unwrap();
        insert_admin_audit(
            &conn,
            &entry("t4", "a1", "admin:keys.revoke"),
            None,
            Some("k2"),
        )
        .unwrap();
        insert_admin_audit(&conn, &entry("t5", "a1", "admin:status"), None, None).unwrap();
        let tools = |limit| -> Vec<(String, String)> {
            key_audit(&conn, "k1", limit)
                .unwrap()
                .into_iter()
                .map(|row| (row.at, row.tool))
                .collect()
        };
        assert_eq!(
            tools(20),
            [
                ("t3".to_owned(), "admin:keys.rotate".to_owned()),
                ("t1".to_owned(), "new_document".to_owned()),
            ]
        );
        assert_eq!(tools(1).len(), 1);
    }

    #[test]
    fn a_version_7_database_keys_its_sign_in_lock_by_user_and_keeps_its_users() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for sql in &MIGRATIONS[..7] {
            tx.execute_batch(sql).unwrap();
        }
        tx.pragma_update(None, "user_version", 7).unwrap();
        tx.execute_batch(
            "INSERT INTO users (id, name, password_hash, created_at, updated_at)
                 VALUES ('u1', 'alice', 'h', 't', 't');
             INSERT INTO sign_in_throttle (name, failures, locked_until, updated_at)
                 VALUES ('alice', 0, 'later', 't'), ('a typed password', 3, NULL, 't');",
        )
        .unwrap();
        tx.commit().unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let version: usize = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        // 0010 (0.6.3, JD-100): an existing user's settings are `{}`.
        assert_eq!(
            web_ui_config(&conn, &list_users(&conn).unwrap()[0].id)
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        // 0009 (0.6.0, JD-84): users' marks on documents, empty.
        let marks: i64 = conn
            .query_row("SELECT count(*) FROM user_marks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(marks, 0);
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('sign_in_throttle') ORDER BY cid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            columns,
            ["user_id", "failures", "locked_until", "updated_at"]
        );
        assert_eq!(throttle_rows(&conn).unwrap(), 0, "old rows are dropped");
        assert_eq!(list_users(&conn).unwrap()[0].name, "alice");
        let index: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'sign_in_throttle_updated'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    #[test]
    fn admin_audit_entries_name_the_user_and_mcp_entries_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("joedocs.db")).unwrap();
        let entry = |key: &'static str| AuditEntry {
            at: "t",
            api_key_id: key,
            key_name: key,
            client: "c",
            tool: "admin:status",
            document_id: None,
            outcome: "ok",
        };
        insert_audit(&conn, &entry("k1")).unwrap();
        insert_admin_audit(&conn, &entry("a1"), None, None).unwrap();
        insert_admin_audit(&conn, &entry("u1"), Some(("u1", "alice")), None).unwrap();
        let mut stmt = conn
            .prepare("SELECT api_key_id, user_id, user_name FROM audit_log ORDER BY rowid")
            .unwrap();
        let rows: Vec<(String, Option<String>, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                ("k1".to_owned(), None, None),
                ("a1".to_owned(), None, None),
                (
                    "u1".to_owned(),
                    Some("u1".to_owned()),
                    Some("alice".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn newer_schemas_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joedocs.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        let err = open(&path).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "database schema version 99 is newer than this build supports ({SCHEMA_VERSION})"
            )
        );
    }

    #[test]
    fn unopenable_paths_are_sqlite_errors() {
        let dir = tempfile::tempdir().unwrap();
        let err = open(&dir.path().join("missing/joedocs.db")).unwrap_err();
        assert!(err.to_string().starts_with("database error: "), "{err}");
    }

    #[test]
    fn audit_entries_are_stored() {
        let conn = open_in_memory().unwrap();
        let entry = AuditEntry {
            at: "t",
            api_key_id: "k",
            key_name: "laptop",
            client: "c",
            tool: "update_document",
            document_id: Some("JD-1"),
            outcome: "conflict",
        };
        insert_audit(&conn, &entry).unwrap();
        let outcome: String = conn
            .query_row("SELECT outcome FROM audit_log", [], |row| row.get(0))
            .unwrap();
        assert_eq!(outcome, "conflict");
    }

    /// An in-memory database with five audit entries over three days.
    fn audit_fixture() -> Connection {
        let conn = open_in_memory().unwrap();
        for (at, key, tool, doc, outcome) in [
            (
                "2026-11-09T10:00:00Z",
                "laptop",
                "new_document",
                Some("JD-1"),
                "ok",
            ),
            (
                "2026-11-10T00:00:00Z",
                "laptop",
                "update_document",
                Some("JD-1"),
                "conflict",
            ),
            ("2026-11-10T09:00:00Z", "admin", "admin:status", None, "ok"),
            ("2026-11-10T12:00:00Z", "ci", "admin:x", None, "ok"),
            (
                "2026-11-11T00:00:00Z",
                "laptop",
                "adm_n:y",
                Some("JD-2"),
                "ok",
            ),
        ] {
            let entry = AuditEntry {
                at,
                api_key_id: "id",
                key_name: key,
                client: "c",
                tool,
                document_id: doc,
                outcome,
            };
            insert_audit(&conn, &entry).unwrap();
        }
        conn
    }

    #[test]
    fn audit_entries_are_read_newest_first_with_filters() {
        let conn = audit_fixture();
        let read = |query: &AuditQuery<'_>| {
            let (rows, total) = list_audit(&conn, query).unwrap();
            (rows.into_iter().map(|r| r.tool).collect::<Vec<_>>(), total)
        };
        let all = AuditQuery {
            limit: 10,
            ..AuditQuery::default()
        };
        assert_eq!(
            read(&all),
            (
                vec![
                    "adm_n:y".into(),
                    "admin:x".into(),
                    "admin:status".into(),
                    "update_document".into(),
                    "new_document".into()
                ],
                5
            )
        );
        let day = AuditQuery {
            since: Some("2026-11-10T00:00:00Z"),
            until: Some("2026-11-11T00:00:00Z"),
            ..all.clone()
        };
        assert_eq!(read(&day).1, 3, "since is inclusive, until exclusive");
        let prefix = AuditQuery {
            tool_prefix: Some("admin:"),
            ..all.clone()
        };
        assert_eq!(read(&prefix).0, ["admin:x", "admin:status"]);
        let literal = AuditQuery {
            tool_prefix: Some("adm_n:"),
            ..all.clone()
        };
        assert_eq!(read(&literal).0, ["adm_n:y"], "`_` is literal");
        let percent = AuditQuery {
            tool_prefix: Some("%"),
            ..all.clone()
        };
        assert_eq!(read(&percent).1, 0, "`%` is literal");
        let not_admin = AuditQuery {
            tool_not_prefix: Some("admin:"),
            ..all.clone()
        };
        let (left, total) = read(&not_admin);
        assert_eq!(total, 3, "{left:?}");
        assert!(left.iter().all(|t| !t.starts_with("admin:")), "{left:?}");
        let upper = AuditQuery {
            tool_prefix: Some("ADMIN:"),
            ..all.clone()
        };
        assert_eq!(read(&upper).1, 0, "prefixes match case");
        let exact = AuditQuery {
            tool: Some("admin:status"),
            key_name: Some("admin"),
            outcome: Some("ok"),
            ..all.clone()
        };
        assert_eq!(read(&exact).0, ["admin:status"]);
        let by_document = AuditQuery {
            document_id: Some("JD-1"),
            ..all.clone()
        };
        assert_eq!(read(&by_document).0, ["update_document", "new_document"]);
        let refused = AuditQuery {
            outcome_not: Some("ok"),
            ..all.clone()
        };
        assert_eq!(
            read(&refused).0,
            ["update_document"],
            "every outcome but ok"
        );
        let page = AuditQuery {
            offset: 1,
            limit: 2,
            ..all
        };
        assert_eq!(
            read(&page),
            (vec!["admin:x".into(), "admin:status".into()], 5)
        );
        let (rows, _) = list_audit(&conn, &by_document).unwrap();
        assert_eq!(rows[0].document_id.as_deref(), Some("JD-1"));
        assert_eq!(rows[0].key_name, "laptop");
    }

    #[test]
    fn history_head_round_trips() {
        let conn = open_in_memory().unwrap();
        assert_eq!(history_head(&conn).unwrap(), None);
        set_history_head(&conn, "abc").unwrap();
        set_history_head(&conn, "def").unwrap();
        assert_eq!(history_head(&conn).unwrap().as_deref(), Some("def"));
        clear_history_head(&conn).unwrap();
        assert_eq!(history_head(&conn).unwrap(), None);
    }

    #[test]
    fn the_index_format_is_recorded() {
        let conn = open_in_memory().unwrap();
        assert!(!index_format_current(&conn).unwrap());
        set_index_format(&conn).unwrap();
        assert!(index_format_current(&conn).unwrap());
        conn.execute("UPDATE meta SET value = '0' WHERE key = 'index_format'", [])
            .unwrap();
        assert!(!index_format_current(&conn).unwrap());
    }
}
