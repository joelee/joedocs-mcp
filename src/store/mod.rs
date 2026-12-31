//! Document use cases behind every MCP tool and admin command (create, get,
//! update, edit, append, rename, move, change front matter, restore a
//! revision, archive and unarchive, list, search, history and diff;
//! projects and API keys; reindex and check), the single-writer lock, and
//! the ordering of the vault file, history and database steps.
//!
//! Every document change runs in this order (see `docs/plan.md` section 11):
//!
//! 1. take the write lock and check the index matches the history;
//! 2. open a database transaction and validate the change;
//! 3. check the file on disk is the one the index recorded (the integrity
//!    guard);
//! 4. write the vault files, remembering how to undo each write;
//! 5. commit to history;
//! 6. record the revision and the new history head, and commit the
//!    transaction.
//!
//! A failure before step 5 undoes the file writes and rolls the
//! transaction back, so nothing changes.

mod admin_files;
mod admin_tokens;
mod answer_status;
mod answers;
mod approval_replay;
mod approvals;
mod approving;
mod archive;
mod attention;
mod audit;
mod backup;
mod beside;
mod changes;
mod check;
mod comment_changes;
mod comment_list;
mod comment_replay;
mod comments;
mod convert_all;
mod documents;
mod editing;
mod file_changes;
mod files;
mod folders;
mod identity;
mod index_file;
mod journal;
mod key_files;
mod key_fix;
mod key_rename;
mod legacy_keys;
mod linked;
mod links;
mod marks;
mod principal;
mod project_fields;
mod project_files;
mod registry;
mod reindex;
mod relink;
mod revisions;
mod roles;
mod search;
mod search_links;
mod settings;
mod sign_in;
mod stated;
mod suggest;
mod summary;
mod text_filters;
mod throttle;
mod users;
mod variables;
mod vault;
mod workflow;

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use admin_files::{MoveOptions, MovedFile};
pub use admin_tokens::{
    AdminRefusal, CreatedAdminToken, LOCK_SECONDS, MAX_FAILED_LOGINS, OpenedSession, WebSession,
};
pub use answer_status::{
    AnswerFrom, AnswerStatus, AnsweredFile, EarlierAnswer, FormQuestion, ShownAnswer, StandingSet,
    Waiting, WaitingQuestion,
};
pub use answers::{
    AnswerChange, AnswerForm, AnswerPage, AnswersResponse, ChangedAnswers, SaidLine, SaveAnswers,
    SendAnswers, question_address, said_lines, set_opening,
};
pub use approvals::{
    APPROVAL_KEYS, APPROVALS_DIR, APPROVALS_PATTERN, Approval, ApprovalId, ApprovalPage,
    ApprovalsRequest, ApprovedText, InvalidApprovalId,
};
pub use approving::{AnsweredRequest, ApprovalRequested, ApprovedRequest, RequestShown};
pub use archive::ArchivedInfo;
pub use attention::{AttentionShown, ResolvedAttention};
pub use audit::{AuditPage, AuditRequest, MAX_AUDIT_LIMIT};
pub use backup::Snapshot;
pub use changes::{
    AttentionChange, Changes, DocumentChange, Followed, MAX_CHECKED_DOCUMENTS,
    MAX_FOLLOWED_REVIEWS, MAX_LISTED_CHANGES, NewAnswersMade, NewApprovalMade, NewCommentMade,
    NewRevision, Position, Standing, Stands, StatusChange,
};
pub use check::CheckReport;
pub use comment_changes::{EditedComment, RemovedComment, RestoredComment};
pub use comment_list::{CommentPage, CommentsRequest, ListedComment, MAX_COMMENT_LIMIT};
pub use comments::{
    AddedComment, COMMENT_KEYS, COMMENTS_DIR, COMMENTS_PATTERN, CommentId, InvalidCommentId,
    NewComment,
};
pub use convert_all::{ConversionPreview, ConvertedAll, ConvertedDocument};
pub use documents::{
    Archived, Changed, DocumentInfo, Fetched, FrontMatterChange, ListAcross, ListRequest, Listing,
    MAX_LIST_LIMIT, NewDocument, RevisionInfo, Update,
};
pub use editing::{MAX_EDITS, Replacement};
pub use file_changes::{FileWrite, WriteFiles, WrittenFile, WrittenFiles};
pub use files::{FileInfo, FileMatch, LinkFiles, NewFile};
pub use folders::ArchivedFile;
pub use key_files::{KeyFileWritten, KeyListView, KeyScope};
pub use key_fix::{KeyChange, KeyFix, PreviewedKeyFix, ProjectKeyFix, key_fix_digest};
pub use key_rename::{KeyRenamed, KeyRenamedDocument};
pub use linked::{
    Arrow, Direction, Edge, LinkGraph, LinkKind, Node, Side, Style, Succession, TextLink, Way,
    is_document_id, succession,
};
pub use marks::{RECENT_VIEWS, STARRED, VIEWED};
pub use principal::{Admin, SelfChange};
pub use project_fields::{FieldChange, ProjectFields, ProjectFieldsChange, ProjectFieldsSet};
pub use project_files::{
    AgentsNotice, ProjectDiff, ProjectFile, ProjectFiles, ProjectRevision, ProjectWrite,
    ProjectWritten,
};
pub use registry::CreatedKey;
pub use reindex::Reindexed;
pub use relink::{Relinked, RenameOptions, Renamed};
pub use revisions::{Diff, HistoryPage, MAX_DIFF_CONTEXT, MAX_HISTORY_LIMIT};
pub use roles::{
    Capability, GlobalRole, GlobalRoleSet, ProjectRoleListing, Role, Roles, effective_role,
};
pub use search::{MAX_SEARCH_LIMIT, SearchHit, SearchRequest, SearchResults};
pub use search_links::LinkTarget;
pub use settings::{ALL_PROJECTS, MAX_SET_NAME_CHARS, ProjectSet, ProjectSets, ThemeChoice};
pub use sign_in::{
    NewDevice, NewTotp, SETUP_MINUTES, SetupBegin, SetupView, SignInBegin, SignInRequest, SignedIn,
    UserSession,
};
pub use suggest::{
    MAX_NEWEST_ROWS, MAX_TEXT_ROWS, MAX_TITLE_ROWS, MIN_QUERY_CHARS, Suggestion, Suggestions,
};
pub use summary::{ProjectCount, Summary};
pub use text_filters::{FilterValues, TextFilters};
pub use users::{CreatedUser, INITIAL_PASSWORD_HOURS, UserListing, UserState};

use crate::AppId;
use crate::clock::Clock;
use crate::config::{Config, ConfigError};
use crate::db::{self, Connection, DbError};
pub use crate::db::{AdminTokenRow, CommentRow, KeyRow, ProjectRow, Sort};
use crate::env::Env;
use crate::history::{History, HistoryError};

/// A store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An argument broke a rule.
    #[error("invalid {field}: {message}")]
    Invalid {
        /// The argument at fault.
        field: &'static str,
        /// What is wrong with it.
        message: String,
    },
    /// No document has this ID.
    #[error("document {0} does not exist")]
    NotFound(String),
    /// The document has no live file at this path (at that revision).
    #[error("document {id} has no file {file}{at}")]
    FileNotFound {
        /// Document ID.
        id: String,
        /// The file, as asked for.
        file: String,
        /// `" at revision N"` when an earlier revision was asked for.
        at: String,
    },
    /// The document is archived.
    #[error("document {0} is archived")]
    Archived(String),
    /// No project has this name.
    #[error("project {0} does not exist")]
    ProjectNotFound(String),
    /// No API key has this name.
    #[error("API key {0} does not exist")]
    KeyNotFound(String),
    /// No user has this name.
    #[error("user {0} does not exist")]
    UserNotFound(String),
    /// Something with this name already exists.
    #[error("{0} already exists")]
    AlreadyExists(String),
    /// No comment has this ID (JD-137 D-07).
    #[error("comment {0} does not exist")]
    CommentNotFound(String),
    /// No approval has this ID (JD-173 D-15).
    #[error("approval {0} does not exist")]
    ApprovalNotFound(String),
    /// The comment is removed (JD-137 D-06): refused as `archived`.
    #[error("comment {0} is removed; an administrator can restore it")]
    CommentRemoved(String),
    /// A comment change the actor may not make (JD-137 D-05, D-07):
    /// refused as `permission_denied`.
    #[error("{0}")]
    CommentDenied(String),
    /// A person's answers do not stand as the call needs them, or changed
    /// since the page showed them (JD-179 D-14, D-17): refused as
    /// `conflict`.
    #[error("{message}")]
    AnswersConflict {
        /// The document's ID.
        document: String,
        /// The ID of the comment that holds the answers, when it is about
        /// sent ones.
        comment: Option<String>,
        /// Where those stand.
        status: Option<AnswerStatus>,
        /// What stands in the way.
        message: String,
    },
    /// The person's role does not allow it (JD-148 D-08): refused as
    /// `403 role_required`, with the role needed.
    #[error("{0}")]
    RoleRequired(String),
    /// A key had this name before: names are never used again (JD-102
    /// D-01). Refused as `already_exists`.
    #[error("API key name {0} was used by a key before; names are never used again")]
    KeyNameRetired(String),
    /// The document changed since the client read it.
    #[error(
        "document {id} is at revision {current}, not {expected}; read it again and reapply the change"
    )]
    Conflict {
        /// Document ID.
        id: String,
        /// Revision the client expected.
        expected: u64,
        /// Current revision.
        current: u64,
    },
    /// A file of a multi-file document changed after the revision the
    /// client read, or the client's revision is ahead of the document.
    #[error(
        "document {id}: file {file} changed at revision {file_revision}, and the document is at revision {current}, so revision {expected} is stale; read it again and reapply the change"
    )]
    FileConflict {
        /// Document ID.
        id: String,
        /// The file.
        file: String,
        /// Revision the client expected.
        expected: u64,
        /// The document revision at which the file last changed.
        file_revision: u64,
        /// Current document revision.
        current: u64,
    },
    /// The attention flag a person answered is not the one the document has
    /// now (JD-159 D-17).
    #[error(
        "document {id}: its attention flag {}; read the document again",
        .now.as_ref().map_or_else(|| "is already gone".to_owned(), |text| format!("changed, and now says \"{text}\""))
    )]
    AttentionChanged {
        /// Document ID.
        id: String,
        /// The flag's text now, if there is one.
        now: Option<String>,
    },
    /// What a person was about to approve, or to answer, is not what the
    /// page showed them (JD-173 D-12): the file or its request changed.
    #[error(
        "document {id}: {} is at revision {revision} and {}; read it again",
        .file.as_deref().map_or_else(|| "its main file".to_owned(), |file| format!("file {file}")),
        .now.as_ref().map_or_else(|| "asks for no approval".to_owned(), |text| format!("asks \"{text}\""))
    )]
    RequestChanged {
        /// Document ID.
        id: String,
        /// The file, when it is not the main file.
        file: Option<String>,
        /// The revision that last changed the file.
        revision: u64,
        /// What it asks now, if anything.
        now: Option<String>,
    },
    /// A project's files changed since the client read them.
    #[error(
        "project {project} is at revision {current}, not {expected}; read it again with get_project and reapply the change"
    )]
    ProjectConflict {
        /// Project name.
        project: String,
        /// Revision the client expected.
        expected: u64,
        /// Current project revision.
        current: u64,
    },
    /// A write set a front matter key the key list does not allow, or a
    /// value it does not allow (JD-124 D-11).
    #[error("{message}")]
    FrontMatterKey {
        /// The key at fault.
        key: String,
        /// The official key to use, when `key` is an old name.
        use_key: Option<String>,
        /// What is wrong, naming every problem found.
        message: String,
    },
    /// A key file write named an older revision than the current one.
    #[error(
        "{path} is at revision {current}, not {expected}; read it again and reapply the change"
    )]
    KeyFileConflict {
        /// Vault-relative path.
        path: String,
        /// Revision the caller expected.
        expected: u64,
        /// Current revision.
        current: u64,
    },
    /// The server key file on disk is not the one the store last committed.
    #[error("{path} was changed, added or removed outside JoeDocs, so it will not be overwritten")]
    KeyFileIntegrity {
        /// Vault-relative path.
        path: String,
    },
    /// A project's file on disk is not the one the store last committed.
    #[error(
        "project {project}: {path} was changed, added or removed outside JoeDocs, so it will not be overwritten"
    )]
    ProjectIntegrity {
        /// Project name.
        project: String,
        /// Vault-relative path.
        path: String,
    },
    /// The file on disk is not the one the store last wrote.
    #[error(
        "document {id}: {path} was changed, added or removed outside JoeDocs, so it will not be overwritten"
    )]
    Integrity {
        /// Document ID.
        id: String,
        /// Vault-relative path.
        path: String,
    },
    /// The document would exceed `server.max_document_bytes`.
    #[error(
        "the document would be {size} bytes, over the limit of {limit} (server.max_document_bytes)"
    )]
    TooLarge {
        /// Size of the serialised document.
        size: u64,
        /// The configured limit.
        limit: u64,
    },
    /// A comment that holds answers would leave no room for an accept and a
    /// revoke (JD-179 AMD01-D-10).
    #[error(
        "the comment that holds the answers would be {size} bytes, over the limit of {limit} \
         (server.max_document_bytes, less what an accept and a revoke add)"
    )]
    AnswersTooLarge {
        /// Size of the comment.
        size: u64,
        /// The limit for it.
        limit: u64,
    },
    /// `joedocs init` has not been run.
    #[error("JoeDocs is not initialised (state directory {0}); run `joedocs init`")]
    NotInitialised(PathBuf),
    /// `storage.home` has files but no history.
    #[error(
        "{0} is not empty and has no JoeDocs history; choose an empty directory for storage.home"
    )]
    HomeNotEmpty(PathBuf),
    /// The database index does not match the history.
    #[error(
        "the index records history commit {index} but the history is at {history}; \
         a previous write was interrupted, so writes are refused until the index is rebuilt \
         (run `joedocs reindex`, or restart `joedocs serve`, which rebuilds it)"
    )]
    OutOfSync {
        /// Commit the index records.
        index: String,
        /// Commit the history is at.
        history: String,
    },
    /// The history cannot be replayed into the index.
    #[error("cannot rebuild the index from history commit {commit}: {message}")]
    Rebuild {
        /// The commit at fault.
        commit: String,
        /// What is wrong with it.
        message: String,
    },
    /// The write lock could not be taken.
    #[error("cannot lock {path}: {source}")]
    Lock {
        /// Lock file.
        path: PathBuf,
        /// Cause.
        source: io::Error,
    },
    /// A vault or state file could not be read or written.
    #[error("cannot {action} {path}: {source}")]
    Io {
        /// What was being done, e.g. `write`.
        action: &'static str,
        /// The file.
        path: PathBuf,
        /// Cause.
        source: io::Error,
    },
    /// An admin login or session was refused.
    #[error(transparent)]
    AdminRefused(AdminRefusal),
    /// The database failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// The history failed.
    #[error(transparent)]
    History(#[from] HistoryError),
    /// Random bytes were unavailable.
    #[error(transparent)]
    Random(#[from] crate::auth::RandomError),
    /// A password could not be hashed.
    #[error("cannot hash the password: {0}")]
    Hashing(String),
}

impl From<crate::password::HashError> for Error {
    fn from(error: crate::password::HashError) -> Self {
        match error {
            crate::password::HashError::Random(random) => Self::Random(random),
            crate::password::HashError::Hash(message) => Self::Hashing(message),
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(DbError::Sqlite(error))
    }
}

impl Error {
    /// Whether the caller can fix this by changing the request (as opposed
    /// to a fault in the server, its files or its tools).
    #[must_use]
    pub fn is_user_error(&self) -> bool {
        matches!(
            self,
            Self::Invalid { .. }
                | Self::NotFound(_)
                | Self::FileNotFound { .. }
                | Self::FileConflict { .. }
                | Self::Archived(_)
                | Self::ProjectNotFound(_)
                | Self::KeyNotFound(_)
                | Self::UserNotFound(_)
                | Self::AlreadyExists(_)
                | Self::CommentDenied(_)
                | Self::RoleRequired(_)
                | Self::CommentNotFound(_)
                | Self::ApprovalNotFound(_)
                | Self::CommentRemoved(_)
                | Self::KeyNameRetired(_)
                | Self::Conflict { .. }
                | Self::AttentionChanged { .. }
                | Self::RequestChanged { .. }
                | Self::AnswersConflict { .. }
                | Self::ProjectConflict { .. }
                | Self::KeyFileConflict { .. }
                | Self::FrontMatterKey { .. }
                | Self::TooLarge { .. }
                | Self::AnswersTooLarge { .. }
                | Self::NotInitialised(_)
                | Self::HomeNotEmpty(_)
        )
    }

    /// The refusal for a role without `capability`, on `project` when one
    /// decides it (JD-148 D-08): "This needs the writer role or above on
    /// project joedocs."
    #[must_use]
    pub fn role_required(capability: Capability, project: Option<&str>) -> Self {
        let on = project.map_or_else(String::new, |p| format!(" on project {p}"));
        Self::RoleRequired(format!("This needs {}{on}.", capability.needs()))
    }

    pub(crate) fn invalid(field: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            field,
            message: message.into(),
        }
    }

    pub(crate) fn io(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> Self {
        let path = path.to_owned();
        move |source| Self::Io {
            action,
            path,
            source,
        }
    }
}

/// Where the vault and the state live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The vault (`storage.home`).
    pub home: PathBuf,
    /// Database, history and lock (`storage.state_dir`).
    pub state_dir: PathBuf,
}

impl Paths {
    /// Resolves the paths from configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Missing`] when `storage.home` is unset, or when
    /// no state directory can be derived.
    pub fn from_config(config: &Config, app: &AppId, env: &dyn Env) -> Result<Self, ConfigError> {
        Ok(Self {
            home: config.storage.require_home(app)?.to_owned(),
            state_dir: config.storage.resolve_state_dir(app, env)?,
        })
    }

    /// The SQLite database.
    #[must_use]
    pub fn db(&self) -> PathBuf {
        self.state_dir.join("joedocs.db")
    }

    /// The git directory.
    #[must_use]
    pub fn git_dir(&self) -> PathBuf {
        self.state_dir.join("history.git")
    }

    /// The lock file that serialises writers.
    #[must_use]
    pub fn lock_file(&self) -> PathBuf {
        self.state_dir.join("joedocs.lock")
    }
}

/// The document rules taken from configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Allowed document types.
    pub types: Vec<String>,
    /// Allowed statuses.
    pub statuses: Vec<String>,
    /// Type used when none is given.
    pub default_type: String,
    /// Status used when none is given.
    pub default_status: String,
    /// Largest serialised document, in bytes.
    pub max_document_bytes: u64,
    /// Most live sub-files a multi-file document may hold.
    pub max_files: u64,
    /// What a write does with a key the key list does not allow.
    pub front_matter_keys: crate::config::FrontMatterKeys,
    /// The status workflow (JD-128): transitions, starting statuses and
    /// reasons, checked while it is enabled.
    pub status_workflow: crate::config::StatusWorkflowConfig,
    /// How long a session lasts unused, in hours
    /// (`admin.auth_session_idle_expiry`, JD-148 D-06).
    pub session_idle_hours: u32,
    /// Whether approving and withdrawing in the web interface need an
    /// authenticator code (`approvals.require_totp`, JD-173 D-21).
    pub approvals_require_totp: bool,
}

impl Settings {
    /// Takes the settings from validated configuration.
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        Self {
            types: config.documents.types.clone(),
            statuses: config.documents.statuses.clone(),
            default_type: config.documents.default_type.clone(),
            default_status: config.documents.default_status.clone(),
            max_document_bytes: config.server.max_document_bytes,
            max_files: u64::from(config.documents.max_files),
            front_matter_keys: config.documents.front_matter_keys,
            status_workflow: config.status_workflow.clone(),
            session_idle_hours: config.admin.auth_session_idle_expiry,
            approvals_require_totp: config.approvals.require_totp,
        }
    }
}

/// Longest client name kept, in characters.
const MAX_CLIENT_CHARS: usize = 64;

/// Who is making a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    name: String,
    client: String,
    key_id: Option<String>,
    user_id: Option<String>,
}

impl Actor {
    /// `name` is the API key name (trusted); `client` is what the MCP client
    /// calls itself, tidied to one short line.
    #[must_use]
    pub fn new(name: impl Into<String>, client: &str) -> Self {
        let client: String = client
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_CLIENT_CHARS)
            .collect();
        Self {
            name: name.into(),
            client: if client.is_empty() {
                "unknown".to_owned()
            } else {
                client
            },
            key_id: None,
            user_id: None,
        }
    }

    /// The actor writing with the API key `key_id`, which its writes record
    /// in `created_by_key` and `updated_by_key` (JD-108). Writes with no API
    /// key (the web interface, the admin API, the CLI) have none.
    #[must_use]
    pub fn with_key(mut self, key_id: impl Into<String>) -> Self {
        self.key_id = Some(key_id.into());
        self
    }

    /// The actor writing as the signed-in user `user_id`, which a comment
    /// records as `created_by_user`, so only that user can edit it (JD-137
    /// D-05).
    #[must_use]
    pub fn with_user(mut self, user_id: impl Into<String>) -> Self {
        self.user_id = Some(user_id.into());
        self
    }

    /// The ID of the signed-in user writing, if any.
    #[must_use]
    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }

    /// The ID of the API key writing, if any.
    #[must_use]
    pub fn key_id(&self) -> Option<&str> {
        self.key_id.as_deref()
    }

    /// The API key name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The client name.
    #[must_use]
    pub fn client(&self) -> &str {
        &self.client
    }
}

/// What [`Store::init`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitOutcome {
    /// Created the vault, database and history.
    Created,
    /// Everything already existed; the database schema was brought up to
    /// date.
    AlreadyInitialised,
}

/// The document store.
pub struct Store {
    paths: Paths,
    settings: Settings,
    conn: Connection,
    history: Box<dyn History>,
    clock: Arc<dyn Clock>,
    /// Failed sign-ins of names that are not users, in memory only.
    unknown_names: std::sync::Mutex<throttle::UnknownNames>,
    /// The project-file revisions, read from the history (JD-89).
    project_log: std::sync::Mutex<project_files::ProjectLog>,
    key_lists: key_files::KeyListCache,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("paths", &self.paths)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// Holds the write lock until dropped.
#[derive(Debug)]
struct WriteLock(File);

impl Drop for WriteLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "cannot release the write lock");
        }
    }
}

/// Creates `dir` (and missing parents) with mode `0700`, so no other
/// account can read the database or the admin TOTP secrets in it.
fn create_private_dir(dir: &Path) -> Result<(), Error> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(Error::io("create", dir))
}

/// Makes the state directory `0700` and the database files `0600` when
/// group or other can access them. Existing installs predate the rule, so
/// each change is logged (`quiet` only for files this run just created). A
/// change that fails is logged with the fix, and the store still opens.
fn protect_state(paths: &Paths, quiet: bool) {
    let files = ["joedocs.db", "joedocs.db-wal", "joedocs.db-shm"]
        .map(|name| (paths.state_dir.join(name), 0o600));
    for (path, private) in std::iter::once((paths.state_dir.clone(), 0o700)).chain(files) {
        make_private(&path, private, quiet);
    }
}

fn make_private(path: &Path, private: u32, quiet: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    let mode = meta.permissions().mode() & 0o777;
    if mode.trailing_zeros() >= 6 {
        return;
    }
    match fs::set_permissions(path, fs::Permissions::from_mode(private)) {
        Ok(()) if quiet => {
            tracing::debug!(path = %path.display(), "made private");
        }
        Ok(()) => tracing::warn!(
            path = %path.display(),
            old_mode = format!("{mode:o}"),
            "made {} private: it holds API key hashes and admin TOTP secrets",
            path.display()
        ),
        Err(error) => tracing::warn!(
            path = %path.display(),
            %error,
            "{} is readable by other accounts; fix it with: chmod {private:o} '{}'",
            path.display(),
            path.display()
        ),
    }
}

fn lock(paths: &Paths) -> Result<WriteLock, Error> {
    let path = paths.lock_file();
    let lock_error = |source| Error::Lock {
        path: path.clone(),
        source,
    };
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(lock_error)?;
    file.lock().map_err(lock_error)?;
    Ok(WriteLock(file))
}

impl Store {
    /// Creates the vault and state directories, the database and the
    /// history. Running it again on an initialised store only migrates the
    /// database.
    ///
    /// # Errors
    ///
    /// Returns [`Error::HomeNotEmpty`] when the vault directory already has
    /// files but no history, and I/O, database or history errors.
    pub fn init(paths: &Paths, history: &dyn History) -> Result<InitOutcome, Error> {
        create_private_dir(&paths.state_dir)?;
        let _lock = lock(paths)?;
        let existed = history.exists() && paths.db().is_file();
        if !history.exists() && has_entries(&paths.home)? {
            return Err(Error::HomeNotEmpty(paths.home.clone()));
        }
        fs::create_dir_all(&paths.home).map_err(Error::io("create", &paths.home))?;
        history.init()?;
        index_file::exclude_from_history(&paths.git_dir())?;
        let conn = db::open(&paths.db())?;
        protect_state(paths, !existed);
        if history.head()?.is_none() {
            // An empty history needs no rebuild.
            db::set_index_format(&conn)?;
            db::set_key_files_head(&conn, "")?;
        }
        Ok(if existed {
            InitOutcome::AlreadyInitialised
        } else {
            InitOutcome::Created
        })
    }

    /// Opens an initialised store.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotInitialised`] before `init`, and database or
    /// history errors.
    pub fn open(
        paths: Paths,
        settings: Settings,
        history: Box<dyn History>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Error> {
        if !paths.db().is_file() || !history.exists() || !paths.home.is_dir() {
            return Err(Error::NotInitialised(paths.state_dir));
        }
        let conn = db::open(&paths.db())?;
        protect_state(&paths, false);
        // Older installs predate the rule; it only tidies `git status`.
        if let Err(error) = index_file::exclude_from_history(&paths.git_dir()) {
            tracing::warn!(%error, "could not add INDEX.md to the history's exclude file");
        }
        let unknown_names = throttle::UnknownNames::new(&crate::auth::OsRandom)?;
        Ok(Self {
            paths,
            settings,
            conn,
            history,
            clock,
            unknown_names: std::sync::Mutex::new(unknown_names),
            project_log: std::sync::Mutex::default(),
            key_lists: key_files::KeyListCache::default(),
        })
    }

    /// The paths this store uses.
    #[must_use]
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// The rules this store enforces.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// A marker that changes whenever a revision is recorded: the history
    /// commit the index reflects, read from the database, so a write by
    /// another process (a local `joedocs` command) shows too. `None` before
    /// the first commit. Cheap: one indexed read.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn change_marker(&self) -> Result<Option<String>, Error> {
        Ok(db::history_head(&self.conn)?)
    }

    /// The store clock's current time, formatted as in the database.
    #[must_use]
    pub fn now(&self) -> String {
        crate::clock::format_timestamp(self.clock.now())
    }
}

/// Takes the write lock and checks the index matches the history.
fn begin_write(
    paths: &Paths,
    conn: &Connection,
    history: &dyn History,
) -> Result<WriteLock, Error> {
    let guard = lock(paths)?;
    let index = db::history_head(conn)?;
    let head = history.head()?;
    if index != head {
        return Err(Error::OutOfSync {
            index: index.unwrap_or_else(|| "(none)".to_owned()),
            history: head.unwrap_or_else(|| "(none)".to_owned()),
        });
    }
    Ok(guard)
}

fn has_entries(dir: &Path) -> Result<bool, Error> {
    match fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::io("read", dir)(error)),
    }
}

#[cfg(test)]
mod tests;
