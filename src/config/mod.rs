//! Non-secret configuration: the schema, its defaults, and resolution.
//!
//! Effective configuration is layered, highest precedence first: CLI flags,
//! per-key environment overrides, the selected config file, and built-in
//! defaults. See `docs/configuration.md` for the full rules.

mod resolve;
mod save;
mod show;
mod validate;
mod workflow;

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use resolve::{CliValue, Resolved, candidate_paths, resolve, select_file};
pub use save::{client_file, set_client_server};
pub use show::{render_paths, render_show};
pub use validate::Violation;
pub(crate) use validate::is_server_url;
pub use workflow::{StatusWorkflowConfig, TypeWorkflow};

use crate::app_id::AppId;
use crate::env::Env;

/// The complete non-secret configuration.
///
/// Every field must have a default so the application runs without a config
/// file, and so every key has a known type for environment overrides. Avoid
/// `Option` fields: a `None` default has no type to parse overrides against.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// Logging settings (`[log]`).
    pub log: LogConfig,
    /// MCP server settings (`[server]`).
    pub server: ServerConfig,
    /// Where documents and server state live (`[storage]`).
    pub storage: StorageConfig,
    /// Allowed document types and statuses (`[documents]`).
    pub documents: DocumentsConfig,
    /// The remote admin API (`[admin]`).
    pub admin: AdminConfig,
    /// This machine as a client of a remote server (`[client]`).
    pub client: ClientConfig,
    /// The skills served over MCP (`[skills]`, JD-153).
    pub skills: SkillsConfig,
    /// The MCP Events extension (`[events]`, JD-164).
    pub events: EventsConfig,
    /// Approvals in the web interface (`[approvals]`, JD-173).
    pub approvals: ApprovalsConfig,
    /// The status workflow (`[status_workflow]`, JD-128).
    pub status_workflow: StatusWorkflowConfig,
}

/// Logging settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LogConfig {
    /// Minimum level written to stderr.
    pub level: LogLevel,
}

/// What the server does with a front matter key the key list does not allow
/// (JD-124): `documents.front_matter_keys`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrontMatterKeys {
    /// Refuse the write.
    #[default]
    Reject,
    /// Accept the write and return the problems as warnings.
    Warn,
    /// Check nothing.
    Off,
}

impl FrontMatterKeys {
    /// The name in the configuration: `reject`, `warn` or `off`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Warn => "warn",
            Self::Off => "off",
        }
    }
}

/// Log verbosity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// Errors only.
    Error,
    /// Warnings and errors.
    Warn,
    /// Informational messages and above.
    #[default]
    Info,
    /// Debug messages and above.
    Debug,
    /// Everything.
    Trace,
}

impl LogLevel {
    /// The equivalent `tracing` filter.
    #[must_use]
    pub fn as_filter(self) -> tracing::level_filters::LevelFilter {
        use tracing::level_filters::LevelFilter;
        match self {
            Self::Error => LevelFilter::ERROR,
            Self::Warn => LevelFilter::WARN,
            Self::Info => LevelFilter::INFO,
            Self::Debug => LevelFilter::DEBUG,
            Self::Trace => LevelFilter::TRACE,
        }
    }

    /// The lowercase name used in config files and on the command line.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// Default port for the MCP server.
pub const DEFAULT_PORT: u16 = 8750;

/// MCP server settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    /// Address and port the HTTP server listens on.
    pub bind: SocketAddr,
    /// `Host` header values to accept (DNS-rebinding protection), as
    /// `host` or `host:port`. Add the public name when behind a proxy.
    pub allowed_hosts: Vec<String>,
    /// `Origin` header values to accept, such as
    /// `https://docs.example.net`. Requests without an `Origin` are allowed;
    /// any other `Origin` is refused.
    pub allowed_origins: Vec<String>,
    /// Largest accepted document (front matter and body), in bytes.
    pub max_document_bytes: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_PORT)),
            allowed_hosts: vec!["localhost".into(), "127.0.0.1".into(), "::1".into()],
            allowed_origins: Vec::new(),
            max_document_bytes: 1024 * 1024,
        }
    }
}

/// Where documents and server state live. Empty paths mean "not set".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StorageConfig {
    /// The content directory (`$JOEDOCS_HOME`): `<project>/<type>/*.md`.
    pub home: PathBuf,
    /// The state directory holding the database and the history git
    /// directory. Empty means the platform data directory (see
    /// [`StorageConfig::resolve_state_dir`]).
    pub state_dir: PathBuf,
}

impl StorageConfig {
    /// The content directory.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Missing`] when `storage.home` is not set.
    pub fn require_home(&self, app: &AppId) -> Result<&Path, ConfigError> {
        if self.home.as_os_str().is_empty() {
            return Err(ConfigError::Missing {
                key: "storage.home".to_owned(),
                hint: format!(
                    "set it in config.toml or with {}STORAGE__HOME",
                    app.override_prefix()
                ),
            });
        }
        Ok(&self.home)
    }

    /// The state directory: `storage.state_dir` when set, otherwise
    /// `$XDG_DATA_HOME/<app>` (only when `XDG_DATA_HOME` is absolute), otherwise
    /// `$HOME/.local/share/<app>`, which is also used on macOS.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Missing`] when it is not set and neither
    /// variable gives a usable base directory.
    pub fn resolve_state_dir(&self, app: &AppId, env: &dyn Env) -> Result<PathBuf, ConfigError> {
        if !self.state_dir.as_os_str().is_empty() {
            return Ok(self.state_dir.clone());
        }
        if let Some(xdg) = env.non_empty("XDG_DATA_HOME") {
            let xdg = PathBuf::from(xdg);
            if xdg.is_absolute() {
                return Ok(xdg.join(app.name()));
            }
        }
        if let Some(home) = env.non_empty("HOME") {
            return Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(app.name()));
        }
        Err(ConfigError::Missing {
            key: "storage.state_dir".to_owned(),
            hint: format!(
                "neither XDG_DATA_HOME nor HOME is set; set it in config.toml or with {}STORAGE__STATE_DIR",
                app.override_prefix()
            ),
        })
    }
}

/// Allowed document types and statuses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DocumentsConfig {
    /// Document types; each is a folder under every project.
    pub types: Vec<String>,
    /// Allowed values of the `status` front matter key.
    pub statuses: Vec<String>,
    /// Type used when a new document names none; must be in `types`.
    pub default_type: String,
    /// Status used when a new document names none; must be in `statuses`.
    pub default_status: String,
    /// Deprecated (JD-84 REQ-04): `INDEX.md` is no longer maintained, so
    /// this has no effect. It is still accepted, with a warning, so an older
    /// config file still starts the server; removed in 1.0.
    pub index_file: bool,
    /// Whether a layer other than the defaults set [`Self::index_file`],
    /// which [`Config::warnings`] then reports. Set by the resolver, never
    /// read from or written to a file.
    #[serde(skip)]
    pub index_file_set: bool,
    /// Most live sub-files a multi-file document may hold, besides its main
    /// file.
    pub max_files: u32,
    /// Statuses the web interface's Board hides unless asked: work that is
    /// closed. An empty list, or a name not in `statuses`, is a warning,
    /// not an error (see [`DocumentsConfig::closed_statuses`]).
    pub closed_statuses: Vec<String>,
    /// Statuses the web interface's Board lights by default (its Active
    /// only button): work not finished. Must not be empty, and every name
    /// must be in `statuses`, except that the default's names a server does
    /// not list are dropped (see [`DocumentsConfig::active_statuses`]).
    pub active_statuses: Vec<String>,
    /// Types whose documents signed-in users may create and edit in the
    /// web interface (JD-141 D-02). Every name must be in `types`, except
    /// that the default's names a server does not list are dropped (see
    /// [`DocumentsConfig::editable_types`]).
    pub editable_types: Vec<String>,
    /// Whether a layer other than the defaults set
    /// [`Self::editable_types`], which validation then checks in full
    /// (JD-147 LOW-01). Set by the resolver, never read from or written to
    /// a file.
    #[serde(skip)]
    pub editable_types_set: bool,
    /// What to do with a front matter key the key list does not allow:
    /// refuse the write, warn, or check nothing.
    pub front_matter_keys: FrontMatterKeys,
}

/// `config.warnings()` as `key: message` lines, for reports.
#[must_use]
pub fn warning_lines(config: &Config) -> Vec<String> {
    config.warnings().iter().map(ToString::to_string).collect()
}

/// The default of `documents.closed_statuses`.
pub const DEFAULT_CLOSED_STATUSES: [&str; 3] = ["done", "rejected", "superseded"];

/// The default of `documents.editable_types` (JD-141 D-02).
pub const DEFAULT_EDITABLE_TYPES: [&str; 2] = ["briefs", "notes"];

/// The default of `documents.active_statuses` (JD-128 D-17).
pub const DEFAULT_ACTIVE_STATUSES: [&str; 4] = ["draft", "review", "approved", "in-progress"];

impl DocumentsConfig {
    /// The closed statuses in effect: the configured list, or the default
    /// when it is empty, keeping only names in `statuses`, in that order.
    #[must_use]
    pub fn closed_statuses(&self) -> Vec<String> {
        let chosen: Vec<&str> = if self.closed_statuses.is_empty() {
            DEFAULT_CLOSED_STATUSES.to_vec()
        } else {
            self.closed_statuses.iter().map(String::as_str).collect()
        };
        self.statuses
            .iter()
            .filter(|s| chosen.contains(&s.as_str()))
            .cloned()
            .collect()
    }

    /// The editable types in effect, in `types` order: the configured
    /// list, whose names validation keeps to `types`, or the default's
    /// names the server lists, so a server that set `types` before
    /// `briefs` existed still starts.
    #[must_use]
    pub fn editable_types(&self) -> Vec<String> {
        self.types
            .iter()
            .filter(|t| self.editable_types.contains(t))
            .cloned()
            .collect()
    }

    /// The active statuses in effect, in `statuses` order: the configured
    /// list, whose names validation keeps to `statuses`; or, for the
    /// default, its names the server lists, and when it lists none of
    /// them, every status that is not closed (0.7.0's Board default).
    #[must_use]
    pub fn active_statuses(&self) -> Vec<String> {
        let chosen = |s: &&String| self.active_statuses.iter().any(|a| a == *s);
        let active: Vec<String> = self.statuses.iter().filter(chosen).cloned().collect();
        if !active.is_empty() || self.active_statuses != DEFAULT_ACTIVE_STATUSES {
            return active;
        }
        let closed = self.closed_statuses();
        self.statuses
            .iter()
            .filter(|s| !closed.contains(s))
            .cloned()
            .collect()
    }
}

impl Default for DocumentsConfig {
    fn default() -> Self {
        let owned = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect();
        Self {
            types: owned(&[
                "home", "plans", "ideas", "issues", "reviews", "research", "specs", "notes",
                "briefs",
            ]),
            statuses: owned(&[
                "draft",
                "review",
                "approved",
                "in-progress",
                "done",
                "parked",
                "superseded",
                "rejected",
            ]),
            default_type: "home".to_owned(),
            default_status: "draft".to_owned(),
            index_file: true,
            index_file_set: false,
            max_files: 500,
            closed_statuses: owned(&DEFAULT_CLOSED_STATUSES),
            active_statuses: owned(&DEFAULT_ACTIVE_STATUSES),
            editable_types: owned(&DEFAULT_EDITABLE_TYPES),
            editable_types_set: false,
            front_matter_keys: FrontMatterKeys::Reject,
        }
    }
}

/// The remote admin API, served by `joedocs serve` under `/admin/v1/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is an independent on/off configuration key"
)]
pub struct AdminConfig {
    /// Whether to serve the admin API. Off by default.
    pub enabled: bool,
    /// Deprecated (JD-148 D-05): replaced by
    /// [`Self::auth_session_lifetime_expiry`] and
    /// [`Self::auth_session_idle_expiry`], so this has no effect. It is
    /// still accepted, with a warning, so an older config file still starts
    /// the server; removed in 1.0.
    pub session_hours: u32,
    /// Whether a layer other than the defaults set [`Self::session_hours`],
    /// which [`Config::warnings`] then reports. Set by the resolver, never
    /// read from or written to a file.
    #[serde(skip)]
    pub session_hours_set: bool,
    /// The longest a session opened by `joedocs auth login`, the web
    /// sign-in or `joedocs login` lasts, in hours (1 to 8760), however much
    /// it is used (JD-148 D-06).
    pub auth_session_lifetime_expiry: u32,
    /// How long such a session lasts unused, in hours (1 to 8760, and not
    /// above the lifetime): every request made with it counts as use
    /// (JD-148 D-06, D-07).
    pub auth_session_idle_expiry: u32,
    /// Whether to serve the admin web interface under `/admin/`. Off by
    /// default; needs `enabled`.
    pub web_ui: bool,
    /// A `PlantUML` server that draws diagrams for the web interface, such as
    /// `https://www.plantuml.com/plantuml`. Empty shows diagrams as source.
    /// The admin's browser sends the diagram text to it.
    pub web_plantuml_url: String,
    /// Whether the web interface draws `PlantUML` diagrams on the server with
    /// the `plantuml` command on `PATH`, keeping the images in a cache under
    /// the state directory. No diagram text leaves the server. When no
    /// `plantuml` is found, `web_plantuml_url` (or source) is used instead.
    pub use_plantuml_cli: bool,
    /// How many days a device credential issued by `joedocs auth login`
    /// lasts without use (1 to 365).
    pub device_days: u32,
    /// Whether admin tokens may still sign in (deprecated in 0.5.1). When
    /// off, every request carrying an admin token is refused, on the admin
    /// API and the web interface alike.
    pub token_login: bool,
    /// The Board's refresh window in milliseconds (500 to 10000): it takes
    /// the first change at once, then at most one refresh per window.
    pub board_refresh_ms: u32,
    /// How long a pointer rests on a Board card, or keyboard focus stays on
    /// it, before its preview opens, in milliseconds (0 to 10000; 0 turns
    /// hover and focus previews off).
    pub board_preview_ms: u32,
    /// The longest line of a document's text in the web interface, in
    /// characters (`ch`; 40 to 400, 0.6.5): paragraphs, lists, headings and
    /// quotes stop there, while tables, code and diagrams use the page's
    /// whole width. 0 turns the cap off.
    pub web_text_width: u32,
    /// How many heading levels "On this page" lists beside a document or a
    /// skill (1 to 6, 0.7.9): 3 lists levels 1 to 3.
    pub web_toc_depth: u32,
    /// The web interface's light theme when a user has not chosen one
    /// (0.6.6): `joedocs`, a bundled light theme, or one from the themes
    /// directory.
    pub web_theme_light: String,
    /// The web interface's dark theme when a user has not chosen one
    /// (0.6.6), as `web_theme_light`.
    pub web_theme_dark: String,
    /// A directory of theme palettes (0.6.6), each a `<name>.css` file in
    /// the format `docs/theme.md` describes, read when the server starts.
    /// Empty means the `themes` directory beside the selected config file,
    /// and none without a config file.
    pub web_themes_dir: PathBuf,
    /// Whether the web interface shows a renamed API key's current name
    /// where documents and history record an earlier one (0.6.7): on the
    /// Board and its preview, a document's page, the Documents list and
    /// History, with the recorded name kept in view. Stored data, search and
    /// filters are unchanged.
    pub web_current_key_names: bool,
    /// Whether the web interface colours fenced code blocks that name a
    /// language, with highlight.js loaded only when a page has one (0.7.3,
    /// JD-141 amendment 01 D-10). Off, code shows as in 0.7.2.
    pub web_code_highlighting: bool,
    /// The most projects a user may pin to the web interface's side menu
    /// (0 to 10; 0.7.6, JD-159 D-11). 0 turns pinning off.
    pub web_pinned_projects: u32,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            session_hours: 8,
            session_hours_set: false,
            auth_session_lifetime_expiry: 168,
            auth_session_idle_expiry: 24,
            web_ui: false,
            web_plantuml_url: String::new(),
            use_plantuml_cli: false,
            device_days: 30,
            token_login: true,
            board_refresh_ms: 1000,
            board_preview_ms: 2000,
            web_text_width: 100,
            web_toc_depth: 3,
            web_theme_light: "joedocs".to_owned(),
            web_theme_dark: "joedocs".to_owned(),
            web_themes_dir: PathBuf::new(),
            web_current_key_names: false,
            web_code_highlighting: true,
            web_pinned_projects: 3,
        }
    }
}

/// This machine as a client of a server's admin API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ClientConfig {
    /// The server's base URL, e.g. `https://docs.example.ts.net`. When set,
    /// admin commands run on that server instead of the local store. Empty
    /// means local.
    pub server: String,
    /// The user `joedocs auth login` signs in as, and whose device
    /// credential remote commands use. Empty means none chosen.
    pub user: String,
}

/// The skills the server serves over MCP (`[skills]`, JD-153 D-05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SkillsConfig {
    /// The server admin's override directory: an absolute path, or empty
    /// for none. Each `<dir>/<name>/SKILL.md` in it replaces the built-in
    /// skill of that name, or adds one.
    pub dir: PathBuf,
    /// Whether to serve the MCP Skills extension (beta). The tools
    /// `list_skills` and `get_skill` work either way.
    pub extension: bool,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::new(),
            extension: true,
        }
    }
}

/// The MCP Events extension (`[events]`, JD-164 D-26).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EventsConfig {
    /// Whether to serve the MCP Events extension (beta). The tool
    /// `check_for_changes` works either way.
    pub extension: bool,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self { extension: true }
    }
}

/// Approvals in the web interface (`[approvals]`, JD-173 D-21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ApprovalsConfig {
    /// Whether approving a document, and withdrawing an approval, need a
    /// fresh code from the user's authenticator.
    pub require_totp: bool,
}

impl Default for ApprovalsConfig {
    fn default() -> Self {
        Self { require_totp: true }
    }
}

/// Where a configuration value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The built-in default.
    Default,
    /// The selected config file.
    File(PathBuf),
    /// A per-key environment override, named by its variable.
    Env(String),
    /// A command-line flag.
    Cli(String),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::File(path) => write!(f, "file {}", path.display()),
            Self::Env(var) => write!(f, "env {var}"),
            Self::Cli(flag) => write!(f, "cli {flag}"),
        }
    }
}

/// Errors raised while resolving configuration. Each names the source at
/// fault so the user can fix it.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A config file named explicitly does not exist.
    #[error("config file {} (from {origin}) does not exist", path.display())]
    NotFound {
        /// The missing path.
        path: PathBuf,
        /// What named it: `--config` or the `<PREFIX>_CONFIG_FILE` variable.
        origin: String,
    },
    /// The selected config file could not be read.
    #[error("cannot read config file {}: {error}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// The underlying I/O error.
        error: std::io::Error,
    },
    /// The selected config file is not valid TOML.
    #[error("cannot parse config file {}: {message}", path.display())]
    Parse {
        /// The file.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// The merged configuration does not match the schema.
    #[error("invalid configuration{context}: {message}")]
    Invalid {
        /// Optional ` in <file>` suffix.
        context: String,
        /// The schema error.
        message: String,
    },
    /// An override variable does not correspond to a config key.
    #[error("unknown config override {var}: no such key")]
    UnknownOverride {
        /// The variable name.
        var: String,
    },
    /// An override variable's value cannot be used for its key.
    #[error("invalid value for {var}: {message}")]
    InvalidOverride {
        /// The variable name.
        var: String,
        /// Why the value was rejected.
        message: String,
    },
    /// An override for a non-string key is empty.
    #[error("{var} is empty; only string keys accept an empty value")]
    EmptyOverride {
        /// The variable name.
        var: String,
    },
    /// A value has the right type but breaks a rule, such as a default type
    /// that is not in the list of types.
    #[error("invalid {key} (from {origin}): {message}")]
    InvalidValue {
        /// Dotted key at fault, e.g. `documents.default_type`.
        key: String,
        /// The layer that supplied the value.
        origin: Source,
        /// The rule that was broken.
        message: String,
    },
    /// A key that a command needs has no value.
    #[error("{key} is not set: {hint}")]
    Missing {
        /// Dotted key, e.g. `storage.home`.
        key: String,
        /// How to set it.
        hint: String,
    },
    /// The built-in defaults could not be serialised (a bug in the schema).
    #[error("internal error: cannot serialise default configuration: {0}")]
    Defaults(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::env::MapEnv;

    #[test]
    fn defaults_are_deterministic_and_valid() {
        let config = Config::default();
        assert_eq!(config.log.level, LogLevel::Info);
        assert_eq!(config.server.bind, "127.0.0.1:8750".parse().unwrap());
        assert_eq!(config.server.allowed_origins, Vec::<String>::new());
        assert_eq!(config.server.max_document_bytes, 1_048_576);
        assert_eq!(config.storage, StorageConfig::default());
        assert_eq!(config.documents.types.len(), 9);
        assert_eq!(config.documents.default_type, "home");
        assert_eq!(config.documents.default_status, "draft");
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn default_statuses_put_in_progress_between_approved_and_done() {
        // JD-128 REQ-13: replaces `default_statuses_end_with_parked` (an
        // expected change: the default order changed).
        assert_eq!(
            Config::default().documents.statuses,
            [
                "draft",
                "review",
                "approved",
                "in-progress",
                "done",
                "parked",
                "superseded",
                "rejected"
            ]
        );
    }

    #[test]
    fn active_statuses_default_to_the_unfinished_work() {
        let docs = Config::default().documents;
        assert_eq!(
            docs.active_statuses,
            ["draft", "review", "approved", "in-progress"]
        );
        assert_eq!(
            docs.active_statuses(),
            ["draft", "review", "approved", "in-progress"]
        );
        assert_eq!(
            docs.closed_statuses(),
            ["done", "superseded", "rejected"],
            "closed_statuses keeps its default names"
        );
    }

    #[test]
    fn briefs_is_the_last_default_type_and_editable_with_notes() {
        // JD-141 D-02, D-03.
        let docs = Config::default().documents;
        assert_eq!(
            docs.types,
            [
                "home", "plans", "ideas", "issues", "reviews", "research", "specs", "notes",
                "briefs"
            ]
        );
        assert_eq!(docs.editable_types, ["briefs", "notes"]);
        assert_eq!(docs.editable_types(), ["notes", "briefs"]);
    }

    #[test]
    fn the_default_editable_types_keep_only_the_types_a_server_lists() {
        // A server that set its own types before 0.7.3, without briefs.
        let docs = DocumentsConfig {
            types: ["home", "plans", "notes"].map(String::from).to_vec(),
            ..DocumentsConfig::default()
        };
        assert_eq!(docs.editable_types(), ["notes"]);
        // A configured list is taken as written, in `types` order.
        let docs = DocumentsConfig {
            editable_types: ["notes", "plans"].map(String::from).to_vec(),
            ..DocumentsConfig::default()
        };
        assert_eq!(docs.editable_types(), ["plans", "notes"]);
        // An empty list: nothing is editable.
        let docs = DocumentsConfig {
            editable_types: Vec::new(),
            ..DocumentsConfig::default()
        };
        assert_eq!(docs.editable_types(), Vec::<String>::new());
    }

    #[test]
    fn the_default_active_statuses_keep_only_the_names_a_server_lists() {
        // A server with its own statuses (0.7.0's, without in-progress).
        let mut docs = DocumentsConfig {
            statuses: [
                "draft",
                "review",
                "approved",
                "rejected",
                "superseded",
                "done",
                "parked",
            ]
            .map(String::from)
            .to_vec(),
            ..DocumentsConfig::default()
        };
        assert_eq!(docs.active_statuses(), ["draft", "review", "approved"]);
        // None left: every status not closed, as in 0.7.0.
        docs.statuses = ["open", "shut", "done"].map(String::from).to_vec();
        assert_eq!(docs.active_statuses(), ["open", "shut"]);
        // A configured list is taken as written, in `statuses` order.
        let docs = DocumentsConfig {
            active_statuses: ["parked", "draft"].map(String::from).to_vec(),
            ..DocumentsConfig::default()
        };
        assert_eq!(docs.active_statuses(), ["draft", "parked"]);
    }

    #[test]
    fn require_home_errors_until_set() {
        let app = AppId::new("my-app");
        let err = StorageConfig::default().require_home(&app).unwrap_err();
        assert_eq!(
            err.to_string(),
            "storage.home is not set: set it in config.toml or with MY_APP__STORAGE__HOME"
        );
        let storage = StorageConfig {
            home: PathBuf::from("/srv/docs"),
            ..StorageConfig::default()
        };
        assert_eq!(storage.require_home(&app).unwrap(), Path::new("/srv/docs"));
    }

    #[test]
    fn state_dir_prefers_config_then_xdg_then_home() {
        let app = AppId::new("my-app");
        let env = MapEnv::new()
            .with("XDG_DATA_HOME", "/xdg")
            .with("HOME", "/home/u");
        let explicit = StorageConfig {
            state_dir: PathBuf::from("/var/lib/my-app"),
            ..StorageConfig::default()
        };
        assert_eq!(
            explicit.resolve_state_dir(&app, &env).unwrap(),
            PathBuf::from("/var/lib/my-app")
        );

        let unset = StorageConfig::default();
        assert_eq!(
            unset.resolve_state_dir(&app, &env).unwrap(),
            PathBuf::from("/xdg/my-app")
        );
        let relative_xdg = MapEnv::new()
            .with("XDG_DATA_HOME", "relative")
            .with("HOME", "/home/u");
        assert_eq!(
            unset.resolve_state_dir(&app, &relative_xdg).unwrap(),
            PathBuf::from("/home/u/.local/share/my-app")
        );
        let err = unset.resolve_state_dir(&app, &MapEnv::new()).unwrap_err();
        assert!(
            matches!(err, ConfigError::Missing { ref key, .. } if key == "storage.state_dir"),
            "{err}"
        );
    }

    #[test]
    fn log_levels_map_to_filters_and_names() {
        use tracing::level_filters::LevelFilter;
        let cases = [
            (LogLevel::Error, LevelFilter::ERROR, "error"),
            (LogLevel::Warn, LevelFilter::WARN, "warn"),
            (LogLevel::Info, LevelFilter::INFO, "info"),
            (LogLevel::Debug, LevelFilter::DEBUG, "debug"),
            (LogLevel::Trace, LevelFilter::TRACE, "trace"),
        ];
        for (level, filter, name) in cases {
            assert_eq!(level.as_filter(), filter);
            assert_eq!(level.as_str(), name);
        }
    }

    #[test]
    fn sources_display_their_origin() {
        assert_eq!(Source::Default.to_string(), "default");
        assert_eq!(
            Source::File(PathBuf::from("/etc/a.toml")).to_string(),
            "file /etc/a.toml"
        );
        assert_eq!(Source::Env("A__B".into()).to_string(), "env A__B");
        assert_eq!(Source::Cli("--x".into()).to_string(), "cli --x");
    }

    #[test]
    fn errors_name_the_source_at_fault() {
        let err = ConfigError::NotFound {
            path: PathBuf::from("/missing.toml"),
            origin: "--config".into(),
        };
        assert_eq!(
            err.to_string(),
            "config file /missing.toml (from --config) does not exist"
        );
        let err = ConfigError::EmptyOverride { var: "A__B".into() };
        assert_eq!(
            err.to_string(),
            "A__B is empty; only string keys accept an empty value"
        );
        let err = ConfigError::InvalidValue {
            key: "documents.default_type".into(),
            origin: Source::Env("A__DOCUMENTS__DEFAULT_TYPE".into()),
            message: "\"x\" is not one of documents.types".into(),
        };
        assert_eq!(
            err.to_string(),
            "invalid documents.default_type (from env A__DOCUMENTS__DEFAULT_TYPE): \"x\" is not one of documents.types"
        );
        let err = ConfigError::Defaults("boom".into());
        assert!(err.to_string().contains("boom"));
    }
}
