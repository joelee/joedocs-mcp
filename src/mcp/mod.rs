//! MCP server: tool schemas and handlers, the Streamable HTTP transport,
//! bearer API key and `Host`/`Origin` checks, and mapping of errors to MCP
//! results.
//!
//! `POST/GET/DELETE /mcp` is the MCP endpoint and needs
//! `Authorization: Bearer jd_...`. `GET /health` answers `ok` without
//! authentication, for proxies and service managers. See `docs/plan.md`
//! sections 3 and 8.
//!
//! All store access goes through one mutex on a blocking thread, so the
//! store keeps a single writer and SQLite and git never block the async
//! runtime.

mod admin_api;
mod answer_tools;
mod approval_tools;
mod auth;
mod change_tools;
mod comment_tools;
mod errors;
mod event_streams;
mod events_extension;
mod skills_extension;
pub(crate) mod tools;

use std::future::Future;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub use admin_api::{AdminOptions, BODY_LIMIT, SESSION_HEADER};
pub(crate) use admin_api::{backup_download, classify, host_allowed, strip_port};
pub use auth::Caller;
pub use errors::ToolError;
pub use tools::JoeDocsServer;

use crate::change_signal::ChangeSignal;
use crate::config::Config;
use crate::store::{Settings, Store};

/// Extra request body allowance over `4 × max_document_bytes`, for the
/// JSON-RPC envelope and other arguments.
const BODY_SLACK_BYTES: u64 = 64 * 1024;

/// HTTP settings taken from configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerOptions {
    /// Listen address.
    pub bind: SocketAddr,
    /// Accepted `Host` values.
    pub allowed_hosts: Vec<String>,
    /// Accepted `Origin` values, with explicit ports.
    pub allowed_origins: Vec<String>,
    /// Largest request body. JSON escaping can grow a document up to
    /// several times, so this is `4 × max_document_bytes` plus slack; the
    /// store still enforces `max_document_bytes` on the result.
    pub max_request_bytes: usize,
    /// The admin API, when `admin.enabled` is on.
    pub admin: Option<AdminOptions>,
    /// `admin.device_days`: how long an unused device credential lasts.
    pub device_days: u32,
    /// `admin.token_login`: whether admin tokens may still be used.
    pub token_login: bool,
    /// The admin web interface, when `admin.enabled` and `admin.web_ui`
    /// are both on.
    pub web: Option<crate::web::WebOptions>,
    /// Configuration problems that did not stop the server, as
    /// `key: message`: logged at start-up, reported by `check` and `status`.
    pub config_warnings: Vec<String>,
    /// The theme keys, for the admin API's `check`, which reads the themes
    /// directory again.
    pub themes: crate::web::themes::Settings,
    /// The `[skills]` keys, for the admin API's `check`, which reads the
    /// override directory again.
    pub skills: crate::skills::Settings,
    /// The skills served: the built-in ones until `run` loads the override
    /// directory's.
    pub catalogue: crate::skills::Catalogue,
    /// The MCP Events extension (beta).
    pub events: EventsOptions,
}

/// How the MCP Events extension (beta, JD-164) is served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventsOptions {
    /// `events.extension`: whether it is served at all.
    pub extension: bool,
    /// How long a stream waits after a change for more (D-09).
    pub settle: Duration,
    /// The heartbeat a client may choose: the longest unless it asks for
    /// less.
    pub heartbeat: RangeInclusive<Duration>,
}

impl EventsOptions {
    /// The extension served or not, with the server's own times.
    #[must_use]
    pub fn new(extension: bool) -> Self {
        Self {
            extension,
            settle: Duration::from_secs(2),
            heartbeat: Duration::from_secs(10)..=Duration::from_secs(30),
        }
    }
}

impl ServerOptions {
    /// Takes the HTTP settings from validated configuration.
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        let max = config
            .server
            .max_document_bytes
            .saturating_mul(4)
            .saturating_add(BODY_SLACK_BYTES);
        Self {
            bind: config.server.bind,
            allowed_hosts: config.server.allowed_hosts.clone(),
            allowed_origins: config
                .server
                .allowed_origins
                .iter()
                .map(|o| with_default_port(o))
                .collect(),
            max_request_bytes: usize::try_from(max).unwrap_or(usize::MAX),
            device_days: config.admin.device_days,
            token_login: config.admin.token_login,
            admin: config.admin.enabled.then_some(AdminOptions {
                session_hours: config.admin.auth_session_lifetime_expiry,
                config_file: None,
            }),
            web: (config.admin.enabled && config.admin.web_ui).then(|| crate::web::WebOptions {
                session_hours: config.admin.auth_session_lifetime_expiry,
                // `run` looks for the `plantuml` command (`choose_diagrams`).
                diagrams: crate::web::plantuml::Diagrams::server_or_source(
                    &config.admin.web_plantuml_url,
                ),
                diagram_timeout: crate::web::plantuml::DRAW_TIMEOUT,
                board: crate::web::BoardOptions {
                    closed_statuses: config.documents.closed_statuses(),
                    active_statuses: config.documents.active_statuses(),
                    refresh_ms: config.admin.board_refresh_ms,
                    preview_ms: config.admin.board_preview_ms,
                    keep_alive: Duration::from_secs(15),
                },
                text_width: config.admin.web_text_width,
                toc_depth: config.admin.web_toc_depth,
                current_key_names: config.admin.web_current_key_names,
                editable_types: config.documents.editable_types(),
                code_highlighting: config.admin.web_code_highlighting,
                pinned_projects: config.admin.web_pinned_projects as usize,
                themes: std::sync::Arc::new(crate::web::themes::Catalogue::bundled(
                    &crate::web::themes::Settings::of(&config.admin),
                )),
                theme_settings: crate::web::themes::Settings::of(&config.admin),
                skill_settings: crate::skills::Settings::of(&config.skills),
                config_warnings: crate::config::warning_lines(config),
            }),
            config_warnings: crate::config::warning_lines(config),
            themes: crate::web::themes::Settings::of(&config.admin),
            skills: crate::skills::Settings::of(&config.skills),
            // The built-in skills always load (a test checks them); an
            // empty catalogue is the fallback the type needs.
            catalogue: crate::skills::Catalogue::built_in()
                .unwrap_or_else(|_| crate::skills::Catalogue::from_entries(Vec::new())),
            events: EventsOptions::new(config.events.extension),
        }
    }
}

impl ServerOptions {
    /// Chooses how the web interface draws `PlantUML` diagrams (see
    /// [`crate::web::plantuml::Diagrams::choose`]), logging a warning when
    /// `admin.use_plantuml_cli` is on but no `plantuml` is on `PATH`.
    pub fn choose_diagrams(
        &mut self,
        config: &Config,
        env: &dyn crate::env::Env,
        fs: &dyn crate::fs::FileSystem,
    ) {
        let Some(web) = &mut self.web else {
            return;
        };
        let (diagrams, warning) = crate::web::plantuml::Diagrams::choose(
            config.admin.use_plantuml_cli,
            &config.admin.web_plantuml_url,
            env,
            fs,
        );
        if let Some(warning) = warning {
            tracing::warn!("configuration: {warning}");
        }
        web.diagrams = diagrams;
    }
}

/// `https://host` → `https://host:443`, `http://host` → `http://host:80`, so
/// an origin entry matches only the scheme's default port.
pub(crate) fn with_default_port(origin: &str) -> String {
    let (scheme, rest, port) = if let Some(rest) = origin.strip_prefix("https://") {
        ("https", rest, 443)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        ("http", rest, 80)
    } else {
        return origin.to_owned();
    };
    let has_port = if let Some(after_bracket) = rest.rsplit_once(']') {
        after_bracket.1.starts_with(':')
    } else {
        rest.contains(':')
    };
    if has_port {
        origin.to_owned()
    } else {
        format!("{scheme}://{rest}:{port}")
    }
}

/// State shared by every request.
pub struct Shared {
    store: Mutex<Store>,
    settings: Settings,
    /// Password hashing, kept off the store lock and to two at a time.
    hashing: crate::password::Gate,
    /// The open streams of the MCP Events extension.
    streams: Arc<event_streams::Streams>,
}

impl Shared {
    /// Wraps a store for concurrent use.
    #[must_use]
    pub fn new(store: Store) -> Arc<Self> {
        let settings = store.settings().clone();
        Arc::new(Self {
            store: Mutex::new(store),
            settings,
            hashing: crate::password::Gate::default(),
            streams: event_streams::Streams::new(),
        })
    }

    /// The password hashing gate, shared by the admin API and the web
    /// interface. Hash only through it, and never while holding
    /// [`Shared::store`]'s lock.
    pub(crate) fn hashing(&self) -> &crate::password::Gate {
        &self.hashing
    }

    /// The store's lock, for the web interface's handlers, which run on
    /// blocking threads.
    pub(crate) fn store(&self) -> &Mutex<Store> {
        &self.store
    }

    /// The server's change signal over this store. The pages hear of
    /// changes at most once per `window`; the watcher stops at `shutdown`.
    fn change_signal(
        self: &Arc<Self>,
        window: Duration,
        shutdown: CancellationToken,
    ) -> Arc<ChangeSignal> {
        let shared = Arc::clone(self);
        let read = move || shared.store.lock().ok()?.change_marker().ok().flatten();
        ChangeSignal::new(Arc::new(read), window, shutdown)
    }

    /// Runs `f` with exclusive access to the store on a blocking thread.
    async fn with_store<T, F>(self: &Arc<Self>, f: F) -> Result<T, ToolError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> Result<T, ToolError> + Send + 'static,
    {
        let shared = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let mut store = shared
                .store
                .lock()
                .map_err(|_| ToolError::internal("the store lock is poisoned"))?;
            f(&mut store)
        })
        .await
        .map_err(|error| ToolError::internal(format!("store task failed: {error}")))?
    }
}

/// The HTTP application: `/mcp` behind bearer authentication, and
/// `/health`. Cancelling `ct` ends every MCP session.
pub fn router(shared: &Arc<Shared>, options: &ServerOptions, ct: &CancellationToken) -> Router {
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(options.allowed_hosts.clone())
        .with_allowed_origins(options.allowed_origins.clone())
        .enforce_origin_validation()
        .with_max_request_body_bytes(options.max_request_bytes)
        .with_cancellation_token(ct.child_token());
    let for_sessions = Arc::clone(shared);
    let skills = options.catalogue.clone();
    let instructions = tools::instructions(&skills);
    let extension = options.skills.extension;
    // One watcher serves the web interface's live pages and the event
    // streams.
    let window = options.web.as_ref().map_or(1000, |w| w.board.refresh_ms);
    let window = Duration::from_millis(u64::from(window));
    let changes = shared.change_signal(window, ct.child_token());
    let events = events_extension::Events::new(shared, &changes, &options.events);
    let service = StreamableHttpService::new(
        move || {
            Ok(JoeDocsServer::new(
                Arc::clone(&for_sessions),
                skills.clone(),
                Arc::clone(&instructions),
            )
            .with_skills_extension(extension)
            .with_events(events.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let mcp = Router::new()
        .nest_service("/mcp", service)
        .layer(axum::middleware::from_fn(event_streams::keep_place))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(shared),
            auth::require_key,
        ));
    let mut app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(mcp);
    if let Some(web) = &options.web {
        app = app.merge(crate::web::routes(shared, web, options, &changes));
    }
    match &options.admin {
        Some(admin) => app.nest("/admin/v1", admin_api::routes(shared, admin, options)),
        // Without this, the MCP router's key check would answer these paths
        // with 401, as for any other unknown path; a disabled admin API is
        // simply not there.
        None => app
            .route("/admin/v1", axum::routing::any(not_found))
            .route("/admin/v1/{*rest}", axum::routing::any(not_found)),
    }
}

async fn not_found() -> axum::http::StatusCode {
    axum::http::StatusCode::NOT_FOUND
}

/// Serves on `listener` until `shutdown` completes, then closes every MCP
/// session and waits for open requests to finish.
///
/// # Errors
///
/// Returns an error when the server fails.
pub async fn serve(
    listener: TcpListener,
    shared: Arc<Shared>,
    options: &ServerOptions,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    for warning in &options.config_warnings {
        tracing::warn!("configuration: {warning} (the server still starts)");
    }
    let ct = CancellationToken::new();
    let app = router(&shared, options, &ct);
    let streams = Arc::clone(&shared.streams);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            tracing::info!("shutting down");
            // First, since the token cuts every reply short.
            streams.end().await;
            ct.cancel();
        })
        .await
}

/// Runs the server for `joedocs serve`: binds `server.bind`, prints the
/// endpoint to `out`, and serves until Ctrl-C or `SIGTERM`.
///
/// # Errors
///
/// Returns [`crate::Error::Serve`] when the runtime cannot start, the
/// address cannot be bound, or the server fails, and
/// [`crate::Error::Output`] when writing to `out` fails.
pub fn run(
    store: Store,
    config: &Config,
    config_file: Option<&std::path::Path>,
    (env, fs): (&dyn crate::env::Env, &dyn crate::fs::FileSystem),
    out: &mut dyn Write,
) -> Result<(), crate::Error> {
    let mut options = ServerOptions::from_config(config);
    if let Some(admin) = &mut options.admin {
        admin.config_file = config_file.map(std::path::Path::to_path_buf);
    }
    let themes = crate::web::themes::Catalogue::load(&options.themes, config_file, fs)?;
    let added = themes.from_directory();
    if !added.is_empty() {
        tracing::info!(
            "themes: {} from the themes directory: {}",
            added.len(),
            added.join(", ")
        );
    }
    if let Some(web) = &mut options.web {
        web.themes = std::sync::Arc::new(themes);
    }
    let skills = crate::skills::Catalogue::load(
        &options.skills,
        &crate::skills::protected(store.paths()),
        fs,
    )?;
    let overrides = skills.overrides();
    if !overrides.is_empty() {
        tracing::info!(
            "skills: {} from the override directory: {}",
            overrides.len(),
            overrides.join(", ")
        );
    }
    options.catalogue = skills;
    options.choose_diagrams(config, env, fs);
    let addr = options.bind;
    let failed = |source| crate::Error::Serve { addr, source };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(failed)?;
    runtime.block_on(async {
        let listener = TcpListener::bind(addr).await.map_err(failed)?;
        let local = listener.local_addr().map_err(failed)?;
        // Before the address is printed: whoever reads it may stop us.
        let shutdown = shutdown_signal();
        writeln!(out, "JoeDocs MCP endpoint: http://{local}/mcp")?;
        if options.admin.is_some() {
            writeln!(out, "JoeDocs admin API: http://{local}/admin/v1/")?;
        }
        if options.web.is_some() {
            writeln!(out, "JoeDocs web interface: http://{local}/admin/")?;
        }
        out.flush()?;
        tracing::info!(%local, version = %env!("CARGO_PKG_VERSION"), "listening");
        serve(listener, Shared::new(store), &options, shutdown)
            .await
            .map_err(failed)
    })
}

/// Completes on Ctrl-C or `SIGTERM`. Both are caught from this call on, not
/// from the future's first poll: axum polls it in a task of its own, which
/// can start after the first request is answered, and a signal before that
/// would kill the process instead of stopping the server.
fn shutdown_signal() -> impl Future<Output = ()> + Send + 'static {
    use tokio::signal::unix::{SignalKind, signal};

    let caught = |kind, name| {
        signal(kind)
            .inspect_err(|error| tracing::warn!(%error, "cannot listen for {name}"))
            .ok()
    };
    let interrupt = caught(SignalKind::interrupt(), "Ctrl-C");
    let terminate = caught(SignalKind::terminate(), "SIGTERM");
    async move {
        tokio::select! {
            () = received(interrupt) => {}
            () = received(terminate) => {}
        }
    }
}

/// Completes when `signal` arrives; never, when it cannot be listened for.
async fn received(signal: Option<tokio::signal::unix::Signal>) {
    match signal {
        Some(mut signal) => {
            signal.recv().await;
        }
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_get_the_scheme_default_port() {
        assert_eq!(with_default_port("https://a.net"), "https://a.net:443");
        assert_eq!(with_default_port("http://a.net"), "http://a.net:80");
        assert_eq!(with_default_port("http://a.net:8080"), "http://a.net:8080");
        assert_eq!(with_default_port("http://[::1]"), "http://[::1]:80");
        assert_eq!(with_default_port("http://[::1]:9"), "http://[::1]:9");
        assert_eq!(with_default_port("null"), "null");
    }

    #[test]
    fn options_come_from_config() {
        let mut config = Config::default();
        config.server.allowed_origins = vec!["https://docs.example.net".into()];
        config.server.max_document_bytes = 10;
        let options = ServerOptions::from_config(&config);
        assert_eq!(options.allowed_origins, ["https://docs.example.net:443"]);
        assert_eq!(options.allowed_hosts, ["localhost", "127.0.0.1", "::1"]);
        assert_eq!(options.max_request_bytes, 40 + 64 * 1024);
        assert_eq!(options.bind, config.server.bind);
    }

    #[test]
    fn the_web_interface_takes_the_editable_types_in_effect() {
        let mut config = Config::default();
        config.admin.enabled = true;
        config.admin.web_ui = true;
        config.documents.types = vec!["home".into(), "notes".into()];
        let options = ServerOptions::from_config(&config);
        assert_eq!(options.web.unwrap().editable_types, ["notes"]);
    }
}
