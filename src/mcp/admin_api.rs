//! The remote admin API, `/admin/v1/`: served only when `admin.enabled` is
//! on, never as MCP tools. Every request needs an admin token
//! (`Authorization: Bearer jda_...`); everything but login also needs a
//! session (`JoeDocs-Session: jds_...`) that `POST /admin/v1/session` opened
//! with the token and a current TOTP code. Every call, refused or not,
//! writes one audit row (`admin:<operation>`), and no token or code is ever
//! logged.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use secrecy::SecretString;
use serde_json::{Value, json};

use super::{ServerOptions, Shared, with_default_port};
use crate::auth::OsRandom;
use crate::store::Admin;
use crate::store::{self, AdminRefusal, Store};

/// The header that carries an admin session token.
pub const SESSION_HEADER: &str = "joedocs-session";

/// Admin API settings, from `[admin]` and the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminOptions {
    /// The longest a session lasts, in hours:
    /// `admin.auth_session_lifetime_expiry` (JD-148 D-06).
    pub session_hours: u32,
    /// The config file in use, for `status`.
    pub config_file: Option<PathBuf>,
}

/// A test hook run between staging and compressing a remote backup, or
/// while a password is hashed.
#[cfg(test)]
type StagingHook = Arc<dyn Fn(&Shared) + Send + Sync>;

#[path = "user_api.rs"]
mod user_api;

struct ApiState {
    shared: Arc<Shared>,
    /// Called by a remote backup between staging and compressing (tests).
    #[cfg(test)]
    after_staging: Option<StagingHook>,
    /// Called while a password is hashed (tests).
    #[cfg(test)]
    during_hash: Option<StagingHook>,
    session_hours: u32,
    /// `admin.device_days`.
    device_days: u32,
    /// `admin.token_login`.
    token_login: bool,
    config_file: Option<PathBuf>,
    bind: SocketAddr,
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    web_ui: bool,
    /// How the web interface draws `PlantUML` diagrams, for `status`.
    diagrams: String,
    /// `ServerOptions::config_warnings`, for `check` and `status`.
    config_warnings: Vec<String>,
    /// The theme keys, for `check`.
    themes: crate::web::themes::Settings,
    /// The `[skills]` keys, for `check`.
    skills: crate::skills::Settings,
}

/// The routes, to be nested under `/admin/v1`.
pub(super) fn routes(
    shared: &Arc<Shared>,
    admin: &AdminOptions,
    options: &ServerOptions,
) -> Router {
    let state = Arc::new(ApiState {
        shared: Arc::clone(shared),
        #[cfg(test)]
        after_staging: None,
        #[cfg(test)]
        during_hash: None,
        session_hours: admin.session_hours,
        device_days: options.device_days,
        token_login: options.token_login,
        config_file: admin.config_file.clone(),
        bind: options.bind,
        allowed_hosts: options.allowed_hosts.clone(),
        allowed_origins: options.allowed_origins.clone(),
        web_ui: options.web.is_some(),
        diagrams: options
            .web
            .as_ref()
            .map(|web| web.diagrams.describe())
            .unwrap_or_default(),
        config_warnings: options.config_warnings.clone(),
        themes: options.themes.clone(),
        skills: options.skills.clone(),
    });
    Router::new()
        .route("/", axum::routing::any(dispatch))
        .route("/{*rest}", axum::routing::any(dispatch))
        .with_state(state)
}

/// A refusal or failure, sent as `{"error": {"code", "message"}}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after: None,
        }
    }

    fn unauthorized() -> Self {
        Self::from(&store::Error::AdminRefused(AdminRefusal::Unauthorized))
    }

    fn no_session() -> Self {
        Self::from(&store::Error::AdminRefused(AdminRefusal::NoSession))
    }
}

/// The HTTP status and error code for a store error, shared by the admin
/// API and the web interface. A failure that is not the caller's is logged
/// and reported as `internal`.
pub(crate) fn classify(error: &store::Error) -> (StatusCode, &'static str) {
    use store::Error as E;
    match error {
        E::AdminRefused(AdminRefusal::Unauthorized) => (StatusCode::UNAUTHORIZED, "unauthorized"),
        E::AdminRefused(AdminRefusal::NoSession) => (StatusCode::UNAUTHORIZED, "no_session"),
        E::AdminRefused(AdminRefusal::DeviceInvalid) => {
            (StatusCode::UNAUTHORIZED, "device_invalid")
        }
        E::AdminRefused(AdminRefusal::SessionExpired) => {
            (StatusCode::UNAUTHORIZED, "session_expired")
        }
        E::AdminRefused(AdminRefusal::Locked { .. }) => (StatusCode::TOO_MANY_REQUESTS, "locked"),
        E::NotFound(_)
        | E::FileNotFound { .. }
        | E::ProjectNotFound(_)
        | E::KeyNotFound(_)
        | E::UserNotFound(_)
        | E::CommentNotFound(_)
        | E::ApprovalNotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        E::Archived(_) | E::CommentRemoved(_) => (StatusCode::CONFLICT, "archived"),
        E::CommentDenied(_) => (StatusCode::FORBIDDEN, "permission_denied"),
        E::RoleRequired(_) => (StatusCode::FORBIDDEN, "role_required"),
        E::AlreadyExists(_) | E::KeyNameRetired(_) => (StatusCode::CONFLICT, "already_exists"),
        E::Conflict { .. }
        | E::AttentionChanged { .. }
        | E::RequestChanged { .. }
        | E::AnswersConflict { .. }
        | E::FileConflict { .. }
        | E::ProjectConflict { .. }
        | E::KeyFileConflict { .. } => (StatusCode::CONFLICT, "conflict"),
        other if other.is_user_error() => (StatusCode::BAD_REQUEST, "invalid_argument"),
        other => {
            tracing::error!(error = %other, "admin API store failure");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

impl From<&store::Error> for ApiError {
    fn from(error: &store::Error) -> Self {
        let (status, code) = classify(error);
        if code == "internal" {
            return Self::new(status, code, "internal error");
        }
        let mut api = Self::new(status, code, error.to_string());
        if let store::Error::AdminRefused(AdminRefusal::Locked { retry_after, .. }) = error {
            api.retry_after = Some(*retry_after);
        }
        api
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({"error": {"code": self.code, "message": self.message}});
        let mut response = (self.status, axum::Json(body)).into_response();
        if let Some(seconds) = self.retry_after
            && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        if self.status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer realm=\"joedocs-admin\""),
            );
        }
        response
    }
}

/// What a request carries, read once.
#[derive(Clone)]
struct Call {
    operation: &'static str,
    client: String,
    token: Option<SecretString>,
    session: Option<SecretString>,
    allowed: Result<(), ApiError>,
    /// `admin.device_days`, for checking a device credential.
    device_days: u32,
    /// `admin.token_login`: whether an admin token may be used at all.
    token_login: bool,
    /// The name of the API key the call acts on, for the audit log's
    /// target (JD-102 D-02).
    target_key: Option<String>,
    /// The document the call acts on, for the audit log (JD-137: the
    /// comment routes).
    target_document: Option<String>,
    /// What the route needs of the caller's role (JD-148 REQ-09).
    need: Need,
}

/// What a route needs of the caller's role, checked once the caller is
/// known (JD-148 REQ-09). An admin token is a global admin.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Need {
    /// Nothing more than signing in, or the handler checks (a route that
    /// filters what it reads, or names its projects in its body).
    Nothing,
    /// A capability anywhere: [`store::Capability::ManageServer`].
    Anywhere(store::Capability),
    /// A capability on the project named, by name or key.
    OnProject(store::Capability, String),
    /// A capability on the project of the document named.
    OnDocument(store::Capability, String),
    /// A capability on the project of the comment named (`JD-3-2`).
    OnComment(store::Capability, String),
}

impl Call {
    fn new(state: &ApiState, operation: &'static str, headers: &HeaderMap) -> Self {
        let text = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
        };
        let token = text(header::AUTHORIZATION.as_str())
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()
            })
            .map(|(_, token)| SecretString::from(token.trim().to_owned()));
        let session = text(SESSION_HEADER)
            .filter(|s| !s.is_empty())
            .map(|s| SecretString::from(s.to_owned()));
        let client = text(header::USER_AGENT.as_str())
            .unwrap_or("unknown")
            .to_owned();
        Self {
            operation,
            client,
            token,
            session,
            allowed: check_origin(state, headers),
            device_days: state.device_days,
            token_login: state.token_login,
            target_key: None,
            target_document: None,
            need: Need::Nothing,
        }
    }
}

/// Refuses a `Host` outside `server.allowed_hosts` and an `Origin` outside
/// `server.allowed_origins` (DNS rebinding and browser requests).
fn check_origin(state: &ApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    if !host_allowed(&state.allowed_hosts, headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "this Host is not allowed",
        ));
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let origin = with_default_port(origin.to_str().unwrap_or(""));
        if !state.allowed_origins.contains(&origin) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "this Origin is not allowed",
            ));
        }
    }
    Ok(())
}

/// Whether the request's `Host` is one of `allowed_hosts` (DNS-rebinding
/// protection), with or without its port.
pub(crate) fn host_allowed(allowed_hosts: &[String], headers: &HeaderMap) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let bare = strip_port(host);
    allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host) || allowed.eq_ignore_ascii_case(bare))
}

/// `host:port` → `host`, `[::1]:80` → `::1`.
pub(crate) fn strip_port(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => {
            host
        }
        _ => authority,
    }
}

/// Runs `work` on the store for an authenticated session, and writes the
/// audit row for the call whatever happens.
async fn authorized<F>(state: Arc<ApiState>, call: Call, work: F) -> Response
where
    F: FnOnce(&mut Store, &ApiState, &Admin) -> Result<Response, ApiError> + Send + 'static,
{
    run(state, call, move |store, state, call| {
        match authenticate(store, call) {
            Ok(admin) => {
                let result =
                    check_need(store, &admin, &call.need).and_then(|()| work(store, state, &admin));
                Ok((Some(admin), result))
            }
            Err(refusal) => Ok((refusal.who, Err(refusal.error))),
        }
    })
    .await
}

/// What `admin` may do: an admin token is a global admin.
fn roles_of(store: &Store, admin: &Admin) -> Result<store::Roles, ApiError> {
    store.roles(admin).map_err(|e| ApiError::from(&e))
}

/// Checks `need` for `admin` (JD-148 REQ-09): a hidden project, and its
/// documents and comments, answer as missing ones do (D-04); a role without
/// the capability is `403 role_required` (D-08). A project or document
/// that does not exist is left to the handler, which says so.
fn check_need(store: &Store, admin: &Admin, need: &Need) -> Result<(), ApiError> {
    let stored = |e: store::Error| ApiError::from(&e);
    let roles = roles_of(store, admin)?;
    let on = |project: &str, capability: store::Capability, missing: store::Error| {
        if !roles.sees(project) {
            Err(stored(missing))
        } else if roles.allows(project, capability) {
            Ok(())
        } else {
            Err(stored(store::Error::role_required(
                capability,
                Some(project),
            )))
        }
    };
    match need {
        Need::Nothing => Ok(()),
        Need::Anywhere(capability) => {
            if roles.allows_anywhere(*capability) {
                Ok(())
            } else {
                Err(stored(store::Error::role_required(*capability, None)))
            }
        }
        Need::OnProject(capability, name) => match store.project_name(name).map_err(stored)? {
            Some(project) => on(
                &project,
                *capability,
                store::Error::ProjectNotFound(name.clone()),
            ),
            None => Ok(()),
        },
        Need::OnDocument(capability, id) => match store.document_project(id).map_err(stored)? {
            Some(project) => on(&project, *capability, store::Error::NotFound(id.clone())),
            None => Ok(()),
        },
        Need::OnComment(capability, comment) => {
            let Ok(parsed) = comment.trim().parse::<store::CommentId>() else {
                return Ok(());
            };
            let document = parsed.document().to_string();
            match store.document_project(&document).map_err(stored)? {
                Some(project) => on(
                    &project,
                    *capability,
                    store::Error::CommentNotFound(comment.clone()),
                ),
                None => Ok(()),
            }
        }
    }
}

/// Checks that `admin` sees `project` and has `capability` there, for a
/// route that names its projects in its body or query.
fn require_on(
    store: &Store,
    admin: &Admin,
    project: &str,
    capability: store::Capability,
) -> Result<(), ApiError> {
    check_need(
        store,
        admin,
        &Need::OnProject(capability, project.to_owned()),
    )
}

/// The projects `admin` sees, or `None` when they see every one.
fn visible_to(
    store: &Store,
    admin: &Admin,
) -> Result<Option<std::collections::BTreeSet<String>>, ApiError> {
    let roles = roles_of(store, admin)?;
    Ok((!roles.sees_all()).then(|| roles.visible()))
}

/// A refused call, and who made it when the admin token is valid.
struct Refused {
    who: Option<Admin>,
    error: ApiError,
}

fn refused(who: Option<Admin>, error: ApiError) -> Box<Refused> {
    Box::new(Refused { who, error })
}

/// The admin token and session of `call`, or the refusal and who called
/// (when the token is valid).
fn authenticate(store: &Store, call: &Call) -> Result<Admin, Box<Refused>> {
    if user_api::has_device(call) {
        return user_api::authenticate(store, call).map(|(admin, _)| admin);
    }
    let token = call
        .token
        .as_ref()
        .ok_or_else(|| refused(None, ApiError::unauthorized()))?;
    if !call.token_login {
        return Err(refused(None, tokens_off()));
    }
    let admin = store
        .admin_token_for(token)
        .map_err(|e| refused(None, ApiError::from(&e)))?
        .ok_or_else(|| refused(None, ApiError::unauthorized()))?;
    let checked = call
        .session
        .as_ref()
        .ok_or_else(ApiError::no_session)
        .and_then(|session| {
            store
                .admin_session(token, session)
                .map_err(|e| ApiError::from(&e))
        });
    // A session can only be renewed by logging in, so say at once that the
    // token is locked rather than inviting a code.
    checked.map(Admin::Token).map_err(|error| {
        let lock = locked(store, &admin).unwrap_or(error);
        refused(Some(Admin::Token(admin.clone())), lock)
    })
}

/// `401 unauthorized` for an admin token while `admin.token_login` is off.
fn tokens_off() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "admin tokens are switched off on this server (admin.token_login = false); sign in as a user with `joedocs auth login --user NAME`",
    )
}

/// The `Deprecation` date of admin tokens (RFC 9745): 2026-11-12T00:00:00Z,
/// the day of the 0.5.1 release that deprecates them.
const TOKENS_DEPRECATED: &str = "@1794441600";
/// Where the deprecation is explained.
const DEPRECATION_LINK: &str =
    "<https://github.com/joelee/joedocs-mcp/blob/main/docs/upgrading.md>; rel=\"deprecation\"";

/// `POST /admin/v1/keys/{name}/rename` with `{"name": "<new>"}`.
async fn keys_rename(state: Arc<ApiState>, call: Call, name: String, body: Bytes) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = crate::cli::KeyCommand::Rename {
            name,
            new_name: field(&body_json(&body)?, "name")?,
        };
        text(|out| crate::admin::key(store, &command, &OsRandom, out))
    })
    .await
}

/// Marks a reply to an admin-token request as deprecated (RFC 9745).
fn mark_deprecated(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert("deprecation", HeaderValue::from_static(TOKENS_DEPRECATED));
    headers.append(header::LINK, HeaderValue::from_static(DEPRECATION_LINK));
}

/// Writes the audit row for `call`.
fn write_audit(
    store: &Store,
    who: Option<&Admin>,
    call: &Call,
    outcome: &str,
    target_key_id: Option<&str>,
) {
    if let Err(error) = store.audit_admin(
        who,
        &call.client,
        call.operation,
        outcome,
        target_key_id,
        call.target_document.as_deref(),
    ) {
        tracing::error!(%error, "cannot write the admin audit entry");
    }
}

/// The lock refusal for `admin`, when it is locked now.
fn locked(store: &Store, admin: &crate::db::AdminTokenRow) -> Option<ApiError> {
    let until = admin.locked_until.as_ref()?;
    let now = store.now();
    if *until <= now {
        return None;
    }
    let seconds = |t: &str| {
        t.parse::<jiff::Timestamp>()
            .map_or(0, jiff::Timestamp::as_second)
    };
    let retry_after = u64::try_from(seconds(until) - seconds(&now))
        .unwrap_or(1)
        .max(1);
    Some(ApiError::from(&store::Error::AdminRefused(
        AdminRefusal::Locked {
            until: until.clone(),
            retry_after,
        },
    )))
}

/// Runs `work` on the store in a blocking task, after the `Host`/`Origin`
/// check, and audits the call. `work` returns who called (if known) and the
/// response.
async fn run<F>(state: Arc<ApiState>, call: Call, work: F) -> Response
where
    F: FnOnce(
            &mut Store,
            &ApiState,
            &Call,
        ) -> Result<(Option<Admin>, Result<Response, ApiError>), ApiError>
        + Send
        + 'static,
{
    let shared = Arc::clone(&state.shared);
    let task = tokio::task::spawn_blocking(move || {
        let Ok(mut store) = shared.store.lock() else {
            return ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
            .into_response();
        };
        // Resolved before the work, so a rename's entry names the key it
        // renamed.
        let target = call
            .target_key
            .as_deref()
            .and_then(|name| store.key_id(name).ok().flatten());
        let (who, result) = match &call.allowed {
            Err(refused) => {
                let who = call
                    .token
                    .as_ref()
                    .and_then(|t| store.admin_token_for(t).ok().flatten())
                    .map(Admin::Token);
                (who, Err(refused.clone()))
            }
            Ok(()) => match work(&mut store, &state, &call) {
                Ok((who, result)) => (who, result),
                Err(refused) => (None, Err(refused)),
            },
        };
        let outcome = match &result {
            Ok(_) => "ok",
            Err(error) => error.code,
        };
        write_audit(&store, who.as_ref(), &call, outcome, target.as_deref());
        result.unwrap_or_else(IntoResponse::into_response)
    });
    match task.await {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(%error, "admin API task failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
            .into_response()
        }
    }
}

/// The largest request body the admin API reads.
pub const BODY_LIMIT: usize = 64 * 1024;

/// One admin API route, with its path parameter.
enum Route {
    Login,
    Logout,
    AuthLogin,
    AuthSetup,
    Me,
    MePassword,
    Devices,
    DeviceRevoke(String),
    Users(UserRoute),
    Status,
    ProjectsList,
    ProjectsAdd,
    ProjectsTitle(String),
    ProjectsFields(String),
    /// `GET /admin/v1/projects/{name}/roles` (JD-148 REQ-09).
    ProjectsRoles(String),
    /// `POST /admin/v1/projects/{name}/roles` with `{"user", "role"}`.
    ProjectsRole(String),
    /// `GET /admin/v1/projects/{name}/keys` (`?available=true`; D-03).
    ProjectsKeys(String),
    FrontMatterShow,
    FrontMatterGet(Option<String>),
    FrontMatterPut(Option<String>),
    FrontMatterRename(String),
    FrontMatterCheck,
    FrontMatterFix,
    KeysList,
    KeysCreate,
    KeysGrant(String),
    KeysUngrant(String),
    KeysRotate(String),
    KeysRevoke(String),
    KeysReactivate(String),
    KeysRename(String),
    ArchiveList,
    ArchiveRestore(String),
    CommentRemove(String),
    CommentRestore(String),
    Check,
    Reindex,
    DocumentsList,
    Search,
    History(String),
    Diff(String),
    Audit,
    Document(String),
    DocumentConvert(String),
    FileMove(String),
    FileRestore(String),
    Backup,
    Unknown,
}

impl Route {
    /// The route for `method` and `path` (relative to `/admin/v1`).
    fn of(method: &axum::http::Method, path: &str) -> Self {
        use axum::http::Method as M;
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let get = *method == M::GET;
        let post = *method == M::POST;
        let put = *method == M::PUT;
        match parts.as_slice() {
            ["session"] if post => Self::Login,
            ["session"] if *method == M::DELETE => Self::Logout,
            ["auth", "login"] if post => Self::AuthLogin,
            ["auth", "setup"] if post => Self::AuthSetup,
            ["me"] if get => Self::Me,
            ["me", "password"] if post => Self::MePassword,
            ["me", "devices"] if get => Self::Devices,
            ["me", "devices", name, "revoke"] if post => Self::DeviceRevoke(percent_decode(name)),
            ["users"] if get => Self::Users(UserRoute::List),
            ["users"] if post => Self::Users(UserRoute::Create),
            ["users", name, action] if post => match UserRoute::action(action, name) {
                Some(route) => Self::Users(route),
                None => Self::Unknown,
            },
            ["status"] if get => Self::Status,
            ["projects"] if get => Self::ProjectsList,
            ["projects"] if post => Self::ProjectsAdd,
            ["projects", name, "title"] if post => Self::ProjectsTitle((*name).to_owned()),
            ["projects", name, "fields"] if post => Self::ProjectsFields(percent_decode(name)),
            ["projects", name, "roles"] if get => Self::ProjectsRoles(percent_decode(name)),
            ["projects", name, "roles"] if post => Self::ProjectsRole(percent_decode(name)),
            ["projects", name, "keys"] if get => Self::ProjectsKeys(percent_decode(name)),
            ["front-matter", "keys"] if get => Self::FrontMatterShow,
            ["front-matter", "check"] if get => Self::FrontMatterCheck,
            ["front-matter", "fix"] if post => Self::FrontMatterFix,
            ["front-matter"] if get => Self::FrontMatterGet(None),
            ["front-matter"] if put => Self::FrontMatterPut(None),
            ["projects", name, "front-matter"] if get => {
                Self::FrontMatterGet(Some(percent_decode(name)))
            }
            ["projects", name, "front-matter"] if put => {
                Self::FrontMatterPut(Some(percent_decode(name)))
            }
            ["projects", name, "front-matter", "rename"] if post => {
                Self::FrontMatterRename(percent_decode(name))
            }
            ["keys"] if get => Self::KeysList,
            ["keys"] if post => Self::KeysCreate,
            ["keys", name, "grants"] if post => Self::KeysGrant((*name).to_owned()),
            ["keys", name, "ungrant"] if post => Self::KeysUngrant(percent_decode(name)),
            ["keys", name, "rotate"] if post => Self::KeysRotate((*name).to_owned()),
            ["keys", name, "revoke"] if post => Self::KeysRevoke((*name).to_owned()),
            ["keys", name, "reactivate"] if post => Self::KeysReactivate(percent_decode(name)),
            ["keys", name, "rename"] if post => Self::KeysRename(percent_decode(name)),
            ["archive"] if get => Self::ArchiveList,
            ["archive", id, "restore"] if post => Self::ArchiveRestore((*id).to_owned()),
            ["comments", id, "remove"] if post => Self::CommentRemove(percent_decode(id)),
            ["comments", id, "restore"] if post => Self::CommentRestore(percent_decode(id)),
            ["check"] if get => Self::Check,
            ["reindex"] if post => Self::Reindex,
            ["documents"] if get => Self::DocumentsList,
            ["search"] if post => Self::Search,
            ["audit"] if get => Self::Audit,
            ["documents", id] if get => Self::Document((*id).to_owned()),
            ["documents", id, "history"] if get => Self::History(percent_decode(id)),
            ["documents", id, "diff"] if get => Self::Diff(percent_decode(id)),
            ["documents", id, "convert"] if post => Self::DocumentConvert((*id).to_owned()),
            ["documents", id, "files", "move"] if post => Self::FileMove((*id).to_owned()),
            ["documents", id, "files", "restore"] if post => Self::FileRestore((*id).to_owned()),
            ["backup"] if get => Self::Backup,
            _ => Self::Unknown,
        }
    }

    /// The audit log's tool name.
    /// The API key a key action acts on, by the name in its path.
    fn target_key(&self) -> Option<&str> {
        match self {
            Self::KeysGrant(name)
            | Self::KeysUngrant(name)
            | Self::KeysRotate(name)
            | Self::KeysRevoke(name)
            | Self::KeysReactivate(name)
            | Self::KeysRename(name) => Some(name),
            _ => None,
        }
    }

    /// What the route needs of the caller's role (JD-148 REQ-04, REQ-09).
    fn need(&self) -> Need {
        use store::Capability::{ManageProject, ManageServer, Read, Write};
        match self {
            Self::Login
            | Self::Logout
            | Self::AuthLogin
            | Self::AuthSetup
            | Self::Me
            | Self::MePassword
            | Self::Devices
            | Self::DeviceRevoke(_)
            // The user routes check in `user_api` (a global admin's).
            | Self::Users(_)
            // These filter what they read, or name their projects in
            // their body or query, and check there.
            | Self::ProjectsList
            | Self::FrontMatterShow
            | Self::FrontMatterCheck
            | Self::FrontMatterFix
            | Self::KeysGrant(_)
            | Self::KeysUngrant(_)
            | Self::ArchiveList
            | Self::DocumentsList
            | Self::Search
            | Self::Unknown => Need::Nothing,
            Self::Status
            | Self::ProjectsAdd
            | Self::FrontMatterGet(None)
            | Self::FrontMatterPut(None)
            | Self::KeysList
            | Self::KeysCreate
            | Self::KeysRotate(_)
            | Self::KeysRevoke(_)
            | Self::KeysReactivate(_)
            | Self::KeysRename(_)
            | Self::Check
            | Self::Reindex
            | Self::Audit
            | Self::Backup => Need::Anywhere(ManageServer),
            Self::ProjectsTitle(name)
            | Self::ProjectsFields(name)
            | Self::ProjectsRoles(name)
            | Self::ProjectsRole(name)
            | Self::ProjectsKeys(name)
            | Self::FrontMatterGet(Some(name))
            | Self::FrontMatterPut(Some(name))
            | Self::FrontMatterRename(name) => Need::OnProject(ManageProject, name.clone()),
            Self::History(id) | Self::Diff(id) | Self::Document(id) => {
                Need::OnDocument(Read, id.clone())
            }
            Self::ArchiveRestore(id) => Need::OnDocument(Write, id.clone()),
            Self::DocumentConvert(id) | Self::FileMove(id) | Self::FileRestore(id) => {
                Need::OnDocument(ManageProject, id.clone())
            }
            Self::CommentRemove(id) | Self::CommentRestore(id) => {
                Need::OnComment(ManageProject, id.clone())
            }
        }
    }

    /// The document a comment route acts on, from the comment's ID.
    fn target_document(&self) -> Option<String> {
        match self {
            Self::CommentRemove(id) | Self::CommentRestore(id) => id
                .trim()
                .parse::<store::CommentId>()
                .ok()
                .map(|id| id.document().to_string()),
            _ => None,
        }
    }

    fn operation(&self) -> &'static str {
        match self {
            Self::Login => "admin:session.create",
            Self::Logout => "admin:session.delete",
            Self::AuthLogin => "admin:auth.login",
            Self::AuthSetup => "admin:auth.setup",
            Self::Me => "admin:me.status",
            Self::MePassword => "admin:me.password",
            Self::Devices => "admin:devices.list",
            Self::DeviceRevoke(_) => "admin:devices.revoke",
            Self::Users(route) => route.operation(),
            Self::Status => "admin:status",
            Self::ProjectsList => "admin:projects.list",
            Self::ProjectsAdd => "admin:projects.add",
            Self::ProjectsTitle(_) => "admin:projects.title",
            Self::ProjectsFields(_) => "admin:projects.fields",
            Self::ProjectsRoles(_) => "admin:projects.roles",
            Self::ProjectsRole(_) => "admin:projects.role",
            Self::ProjectsKeys(_) => "admin:projects.keys",
            Self::FrontMatterShow => "admin:front_matter.show",
            Self::FrontMatterGet(_) => "admin:front_matter.get",
            Self::FrontMatterPut(_) => "admin:front_matter.put",
            Self::FrontMatterRename(_) => "admin:front_matter.rename",
            Self::FrontMatterCheck => "admin:front_matter.check",
            Self::FrontMatterFix => "admin:front_matter.fix",
            Self::KeysList => "admin:keys.list",
            Self::KeysCreate => "admin:keys.create",
            Self::KeysGrant(_) => "admin:keys.grant",
            Self::KeysUngrant(_) => "admin:keys.ungrant",
            Self::KeysRotate(_) => "admin:keys.rotate",
            Self::KeysRevoke(_) => "admin:keys.revoke",
            Self::KeysReactivate(_) => "admin:keys.reactivate",
            Self::KeysRename(_) => "admin:keys.rename",
            Self::ArchiveList => "admin:archive.list",
            Self::ArchiveRestore(_) => "admin:archive.restore",
            Self::CommentRemove(_) => "admin:comments.remove",
            Self::CommentRestore(_) => "admin:comments.restore",
            Self::Check => "admin:check",
            Self::Reindex => "admin:reindex",
            Self::DocumentsList => "admin:documents.list",
            Self::Search => "admin:documents.search",
            Self::History(_) => "admin:documents.history",
            Self::Diff(_) => "admin:documents.diff",
            Self::Audit => "admin:audit.list",
            Self::Document(_) => "admin:documents.get",
            Self::DocumentConvert(_) => "admin:document.convert",
            Self::FileMove(_) => "admin:document.move_file",
            Self::FileRestore(_) => "admin:document.restore_file",
            Self::Backup => "admin:backup",
            Self::Unknown => "admin:unknown",
        }
    }
}

/// A `/admin/v1/users` route. `remove` has none: it runs on the server only.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UserRoute {
    List,
    Create,
    /// `POST /admin/v1/users/{name}/create` with `role` (JD-148 AMD01-D-01).
    CreateNamed(String),
    Disable(String),
    Enable(String),
    Unlock(String),
    ResetPassword(String),
    ResetTotp(String),
    /// `POST /admin/v1/users/{name}/role` (JD-148 REQ-09).
    Role(String),
    /// `POST /admin/v1/users/{name}/email` (JD-148 AMD01-D-07).
    Email(String),
}

impl UserRoute {
    fn action(action: &str, name: &str) -> Option<Self> {
        let name = percent_decode(name);
        Some(match action {
            "create" => Self::CreateNamed(name),
            "disable" => Self::Disable(name),
            "enable" => Self::Enable(name),
            "unlock" => Self::Unlock(name),
            "reset-password" => Self::ResetPassword(name),
            "reset-totp" => Self::ResetTotp(name),
            "role" => Self::Role(name),
            "email" => Self::Email(name),
            _ => return None,
        })
    }

    fn operation(&self) -> &'static str {
        match self {
            Self::List => "admin:users.list",
            Self::Create | Self::CreateNamed(_) => "admin:users.create",
            Self::Disable(_) => "admin:users.disable",
            Self::Enable(_) => "admin:users.enable",
            Self::Unlock(_) => "admin:users.unlock",
            Self::ResetPassword(_) => "admin:users.reset_password",
            Self::ResetTotp(_) => "admin:users.reset_totp",
            Self::Role(_) => "admin:users.role",
            Self::Email(_) => "admin:users.email",
        }
    }
}

/// Every `/admin/v1/` request. It uses no extractor that can reject a
/// request before it is checked and audited: the request is read here,
/// with [`BODY_LIMIT`], and every outcome goes through [`run`].
async fn dispatch(State(state): State<Arc<ApiState>>, request: axum::extract::Request) -> Response {
    let (parts, body) = request.into_parts();
    let route = Route::of(&parts.method, parts.uri.path());
    let mut call = Call::new(&state, route.operation(), &parts.headers);
    call.target_key = route.target_key().map(str::to_owned);
    call.target_document = route.target_document();
    call.need = route.need();
    let deprecated = call.token.is_some() && !user_api::has_device(&call);
    let mut response = route_call(state, route, call, parts.uri, body).await;
    if deprecated {
        mark_deprecated(&mut response);
    }
    response
}

/// Runs the handler for `route`.
async fn route_call(
    state: Arc<ApiState>,
    route: Route,
    call: Call,
    uri: axum::http::Uri,
    body: axum::body::Body,
) -> Response {
    let Ok(body) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        let too_large = ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            format!("request bodies are limited to {BODY_LIMIT} bytes"),
        );
        return refuse(state, call, too_large).await;
    };
    match route {
        Route::Login => login(state, call, body).await,
        Route::Logout => logout(state, call).await,
        Route::AuthLogin => user_api::sign_in(state, call, body).await,
        Route::AuthSetup => user_api::setup(state, call, body).await,
        Route::Me => user_api::me(state, call).await,
        Route::MePassword => user_api::change_password(state, call, body).await,
        Route::Devices => user_api::devices(state, call).await,
        Route::DeviceRevoke(name) => user_api::revoke_device(state, call, name).await,
        Route::Users(command) => user_api::users(state, call, command, body).await,
        Route::Status => status(state, call).await,
        Route::ProjectsList => projects_list(state, call).await,
        Route::ProjectsAdd => projects_add(state, call, body).await,
        Route::ProjectsTitle(name) => projects_title(state, call, name, body).await,
        Route::ProjectsFields(name) => projects_fields(state, call, name, body).await,
        Route::ProjectsRoles(name) => projects_roles(state, call, name).await,
        Route::ProjectsRole(name) => projects_role(state, call, name, body).await,
        Route::ProjectsKeys(name) => projects_keys(state, call, name, uri).await,
        Route::FrontMatterShow => front_matter_show(state, call, uri).await,
        Route::FrontMatterGet(project) => front_matter_get(state, call, project).await,
        Route::FrontMatterPut(project) => front_matter_put(state, call, project, body).await,
        Route::FrontMatterRename(project) => front_matter_rename(state, call, project, body).await,
        Route::FrontMatterCheck => front_matter_check(state, call, uri).await,
        Route::FrontMatterFix => front_matter_fix(state, call, body).await,
        Route::KeysList => keys_list(state, call).await,
        Route::KeysCreate => keys_create(state, call, body).await,
        Route::KeysGrant(name) => keys_grant(state, call, name, body).await,
        Route::KeysUngrant(name) => keys_ungrant(state, call, name, body).await,
        Route::KeysRotate(name) => keys_rotate(state, call, name).await,
        Route::KeysRevoke(name) => keys_revoke(state, call, name).await,
        Route::KeysReactivate(name) => keys_reactivate(state, call, name).await,
        Route::KeysRename(name) => keys_rename(state, call, name, body).await,
        Route::ArchiveList => archive_list(state, call, uri).await,
        Route::ArchiveRestore(id) => archive_restore(state, call, id).await,
        Route::CommentRemove(id) => comment_command(state, call, id, Some(body)).await,
        Route::CommentRestore(id) => comment_command(state, call, id, None).await,
        Route::Check => check(state, call).await,
        Route::Reindex => reindex(state, call).await,
        Route::DocumentsList => documents_list(state, call, uri).await,
        Route::Search => search(state, call, body).await,
        Route::History(id) => history(state, call, id, uri).await,
        Route::Diff(id) => diff(state, call, id, uri).await,
        Route::Audit => audit(state, call, uri).await,
        Route::Document(id) => document(state, call, id, uri).await,
        Route::DocumentConvert(id) => document_command(state, call, id, body, "convert").await,
        Route::FileMove(id) => document_command(state, call, id, body, "move").await,
        Route::FileRestore(id) => document_command(state, call, id, body, "restore").await,
        Route::Backup => backup(state, call).await,
        Route::Unknown => {
            let missing = ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such admin API route",
            );
            refuse(state, call, missing).await
        }
    }
}

/// Answers `call` with `error` (after the `Host`/`Origin` check, which
/// takes precedence), naming the caller in the audit row when the token is
/// valid.
async fn refuse(state: Arc<ApiState>, call: Call, error: ApiError) -> Response {
    run(state, call, move |store, _, call| {
        let who = call
            .token
            .as_ref()
            .and_then(|t| store.admin_token_for(t).ok().flatten())
            .map(Admin::Token);
        Ok((who, Err(error)))
    })
    .await
}

/// `POST /admin/v1/session` with `{"code": "123456"}`: logs in.
async fn login(state: Arc<ApiState>, call: Call, body: Bytes) -> Response {
    run(state, call, move |store, state, call| {
        if user_api::has_device(call) {
            return Ok(user_api::renew(store, state, call, &body));
        }
        let token = call.token.as_ref().ok_or_else(ApiError::unauthorized)?;
        if !call.token_login {
            return Ok((None, Err(tokens_off())));
        }
        let who = store
            .admin_token_for(token)
            .map_err(|e| ApiError::from(&e))?
            .map(Admin::Token);
        let code = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("code").and_then(Value::as_str).map(str::to_owned));
        let Some(code) = code else {
            let missing = ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "send {\"code\": \"123456\"}",
            );
            return Ok((who, Err(missing)));
        };
        let result = store
            .admin_login(token, &code, state.session_hours, &OsRandom)
            .map(|opened| {
                use secrecy::ExposeSecret as _;
                axum::Json(json!({
                    "session": opened.token.expose_secret(),
                    "expires_at": opened.expires_at,
                    "idle_expires_at": opened.idle_expires_at,
                    "name": opened.admin.name,
                }))
                .into_response()
            })
            .map_err(|e| ApiError::from(&e));
        Ok((who, result))
    })
    .await
}

/// `DELETE /admin/v1/session`: logs out.
async fn logout(state: Arc<ApiState>, call: Call) -> Response {
    run(state, call, move |store, _, call| {
        if user_api::has_device(call) {
            return Ok(user_api::sign_out(store, call));
        }
        let token = call.token.as_ref().ok_or_else(ApiError::unauthorized)?;
        if !call.token_login {
            return Ok((None, Err(tokens_off())));
        }
        let who = store
            .admin_token_for(token)
            .map_err(|e| ApiError::from(&e))?
            .map(Admin::Token);
        if who.is_none() {
            return Err(ApiError::unauthorized());
        }
        let result = match &call.session {
            None => Err(ApiError::no_session()),
            Some(session) => store
                .end_admin_session(token, session)
                .map(|_| StatusCode::NO_CONTENT.into_response())
                .map_err(|e| ApiError::from(&e)),
        };
        Ok((who, result))
    })
    .await
}

/// `GET /admin/v1/status`: the `joedocs status` report.
async fn status(state: Arc<ApiState>, call: Call) -> Response {
    authorized(state, call, |store, state, _| {
        let mut report = crate::status::collect_parts(
            store,
            state.config_file.clone(),
            state.bind,
            true,
            state.web_ui,
            &crate::systemd::Systemctl,
        )
        .map_err(|e| match e {
            crate::Error::Store(error) => ApiError::from(&error),
            other => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                other.to_string(),
            ),
        })?;
        report.config_warnings.clone_from(&state.config_warnings);
        report.diagrams.clone_from(&state.diagrams);
        Ok(axum::Json(report).into_response())
    })
    .await
}

/// A command's text output as `{"output": ...}`, the same text the local
/// command prints. `check` problems are `{"output", "problems": n}`.
fn text(run: impl FnOnce(&mut Vec<u8>) -> Result<(), crate::Error>) -> Result<Response, ApiError> {
    let mut out = Vec::new();
    let problems = match run(&mut out) {
        Ok(()) => 0,
        Err(crate::Error::Problems(count)) => count,
        Err(error) => return Err(from_crate(&error)),
    };
    let output = String::from_utf8_lossy(&out).into_owned();
    Ok(axum::Json(json!({"output": output, "problems": problems})).into_response())
}

/// Maps a command error to the API error the client turns back into the
/// same message and exit code.
fn from_crate(error: &crate::Error) -> ApiError {
    match error {
        crate::Error::Store(error) => ApiError::from(error),
        crate::Error::Archived(_) => {
            ApiError::new(StatusCode::CONFLICT, "archived", error.to_string())
        }
        crate::Error::Backup(inner) if inner.is_user_error() => ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            error.to_string(),
        ),
        other => {
            tracing::error!(error = %other, "admin API command failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
        }
    }
}

/// The JSON body, or an `invalid_argument` refusal.
fn body_json(body: &[u8]) -> Result<Value, ApiError> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("invalid JSON: {e}"),
        )
    })
}

fn field(body: &Value, name: &str) -> Result<String, ApiError> {
    body.get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                format!("`{name}` is required"),
            )
        })
}

/// The optional field `name`, true or false; false when it is not given.
fn flag(body: &Value, name: &str) -> Result<bool, ApiError> {
    match body.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(on)) => Ok(*on),
        Some(_) => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("`{name}` must be true or false"),
        )),
    }
}

fn grants(body: &Value) -> Result<Vec<crate::auth::Grant>, ApiError> {
    body.get("grants")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, Clone::clone)
        .iter()
        .map(|g| {
            g.as_str()
                .unwrap_or_default()
                .parse()
                .map_err(|e: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", e))
        })
        .collect()
}

/// A query parameter from `uri`.
/// `text` with `%XX` escapes decoded (as UTF-8, lossily).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match (
            bytes[i],
            bytes.get(i + 1).copied().and_then(hex),
            bytes.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(high), Some(low)) => {
                out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A raw query parameter from `uri`, where an empty value counts as absent:
/// kept for `version` and `archive` on `GET /admin/v1/documents/{id}`, whose
/// empty value has meant "not given" since 0.4.0. Everything else uses
/// [`present`].
fn query(uri: &axum::http::Uri, name: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name && !value.is_empty()).then(|| value.to_owned())
    })
}

/// The raw value of query parameter `name` when it is present, even empty
/// (`name=`): an empty value is a value, which the store refuses or matches
/// as it does locally. A pair without `=` counts as absent.
fn present(uri: &axum::http::Uri, name: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

/// A query parameter from `uri`, percent-decoded; present but empty is
/// `Some("")`.
fn decoded(uri: &axum::http::Uri, name: &str) -> Option<String> {
    present(uri, name).map(|value| percent_decode(&value))
}

/// A number query parameter, or `invalid_argument`.
fn number(uri: &axum::http::Uri, name: &str) -> Result<Option<u64>, ApiError> {
    decoded(uri, name)
        .map(|value| {
            value.parse::<u64>().map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    format!("`{name}` must be a number, not \"{value}\""),
                )
            })
        })
        .transpose()
}

/// The arguments of `GET /admin/v1/documents`.
fn list_args(uri: &axum::http::Uri) -> Result<crate::cli::ListArgs, ApiError> {
    use crate::cli::SortArg;
    let invalid =
        |message: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
    let sort = match decoded(uri, "sort") {
        None => SortArg::default(),
        Some(name) => SortArg::from_api_name(&name)
            .ok_or_else(|| invalid(format!("`sort` cannot be \"{name}\"")))?,
    };
    Ok(crate::cli::ListArgs {
        project: decoded(uri, "project").ok_or_else(|| invalid("`project` is required".into()))?,
        doc_type: decoded(uri, "type"),
        status: decoded(uri, "status"),
        sort,
        start: number(uri, "start")?.unwrap_or(1),
        limit: number(uri, "limit")?.unwrap_or(crate::cli::DEFAULT_LIST_LIMIT),
        json: false,
    })
}

/// `GET /admin/v1/documents`: the `list_documents` result.
async fn documents_list(state: Arc<ApiState>, call: Call, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, admin| {
        let args = list_args(&uri)?;
        require_on(store, admin, &args.project, store::Capability::Read)?;
        let reply = crate::browse::list(store, &args).map_err(|e| from_crate(&e))?;
        Ok(axum::Json(reply).into_response())
    })
    .await
}

/// `POST /admin/v1/search` with a [`crate::browse::SearchSpec`]: the
/// `search_documents` result over every project, or one.
async fn search(state: Arc<ApiState>, call: Call, body: Bytes) -> Response {
    authorized(state, call, move |store, _, admin| {
        let spec: crate::browse::SearchSpec =
            serde_json::from_value(body_json(&body)?).map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    format!("invalid search: {e}"),
                )
            })?;
        if let Some(project) = spec.project.as_deref().filter(|p| *p != "*") {
            require_on(store, admin, project, store::Capability::Read)?;
        }
        let visible = visible_to(store, admin)?;
        let reply = crate::browse::search_among(store, &spec, visible.as_ref())
            .map_err(|e| from_crate(&e))?;
        Ok(axum::Json(reply).into_response())
    })
    .await
}

/// `GET /admin/v1/documents/{id}/history`: the `get_document_history`
/// result.
async fn history(state: Arc<ApiState>, call: Call, id: String, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, _| {
        let args = crate::cli::HistoryArgs {
            document_id: id,
            part: decoded(&uri, "file"),
            start: number(&uri, "start")?.unwrap_or(1),
            limit: number(&uri, "limit")?.unwrap_or(crate::cli::DEFAULT_HISTORY_LIMIT),
            json: false,
        };
        let reply = crate::browse::history(store, &args).map_err(|e| from_crate(&e))?;
        Ok(axum::Json(reply).into_response())
    })
    .await
}

/// `GET /admin/v1/documents/{id}/diff?from=N`: the `diff_document` result.
async fn diff(state: Arc<ApiState>, call: Call, id: String, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, _| {
        let invalid =
            |message: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
        let context = match number(&uri, "context")? {
            None => 3,
            Some(n) => u32::try_from(n).map_err(|_| invalid(format!("`context` cannot be {n}")))?,
        };
        let args = crate::cli::DiffArgs {
            document_id: id,
            from: number(&uri, "from")?.ok_or_else(|| invalid("`from` is required".into()))?,
            to: number(&uri, "to")?,
            context,
            part: decoded(&uri, "file"),
            json: false,
        };
        let reply = crate::browse::diff(store, &args).map_err(|e| from_crate(&e))?;
        Ok(axum::Json(reply).into_response())
    })
    .await
}

/// `GET /admin/v1/audit`: a page of the audit log, newest first.
async fn audit(state: Arc<ApiState>, call: Call, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, _| {
        let args = crate::cli::AuditArgs {
            since: decoded(&uri, "since"),
            until: decoded(&uri, "until"),
            key: decoded(&uri, "key"),
            tool: decoded(&uri, "tool"),
            document: decoded(&uri, "document"),
            outcome: decoded(&uri, "outcome"),
            start: number(&uri, "start")?.unwrap_or(1),
            limit: number(&uri, "limit")?.unwrap_or(crate::cli::DEFAULT_AUDIT_LIMIT),
            json: false,
        };
        let reply = crate::browse::audit(store, &args).map_err(|e| from_crate(&e))?;
        Ok(axum::Json(reply).into_response())
    })
    .await
}

async fn projects_list(state: Arc<ApiState>, call: Call) -> Response {
    authorized(state, call, |store, _, admin| {
        let visible = visible_to(store, admin)?;
        text(|out| crate::admin::project_list(store, visible.as_ref(), out))
    })
    .await
}

/// `GET /admin/v1/projects/{name}/roles`: as `joedocs project roles`.
async fn projects_roles(state: Arc<ApiState>, call: Call, name: String) -> Response {
    authorized(state, call, move |store, _, _| {
        text(|out| crate::admin::project_roles(store, &name, out))
    })
    .await
}

/// `POST /admin/v1/projects/{name}/roles` with `{"user": "rita", "role":
/// "writer"}`, `role` `null` to clear it: as `joedocs project role`.
async fn projects_role(state: Arc<ApiState>, call: Call, name: String, body: Bytes) -> Response {
    authorized(state, call, move |store, _, admin| {
        let body = body_json(&body)?;
        let user = field(&body, "user")?;
        // Not one's own; an admin token is not a person (JD-148 AMD02-D-03).
        admin
            .refuse_self_change(&user, store::SelfChange::ProjectRole)
            .map_err(|e| ApiError::from(&e))?;
        let role = match body.get("role") {
            Some(Value::Null) => None,
            Some(Value::String(role)) => Some(role.parse::<store::Role>().map_err(|message| {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", message)
            })?),
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "`role` must be a project role, or null to clear it",
                ));
            }
        };
        text(|out| crate::admin::project_role(store, admin.name(), (&name, &user, role), out))
    })
    .await
}

/// `GET /admin/v1/projects/{name}/keys` (`?available=true`): as
/// `joedocs project keys` (JD-148 D-03).
async fn projects_keys(
    state: Arc<ApiState>,
    call: Call,
    name: String,
    uri: axum::http::Uri,
) -> Response {
    authorized(state, call, move |store, _, _| {
        let available = query(&uri, "available").as_deref() == Some("true");
        text(|out| crate::admin::project_keys(store, &name, available, out))
    })
    .await
}

async fn projects_add(state: Arc<ApiState>, call: Call, body: Bytes) -> Response {
    authorized(state, call, move |store, _, _| {
        let body = body_json(&body)?;
        let command = crate::cli::ProjectCommand::Add {
            name: field(&body, "name")?,
            key: field(&body, "key")?,
            title: body.get("title").and_then(Value::as_str).map(str::to_owned),
        };
        text(|out| crate::admin::project(store, &command, out))
    })
    .await
}

async fn keys_list(state: Arc<ApiState>, call: Call) -> Response {
    authorized(state, call, |store, _, _| {
        text(|out| crate::admin::key(store, &crate::cli::KeyCommand::List, &OsRandom, out))
    })
    .await
}

async fn keys_create(state: Arc<ApiState>, call: Call, body: Bytes) -> Response {
    authorized(state, call, move |store, _, _| {
        let body = body_json(&body)?;
        let command = crate::cli::KeyCommand::Create {
            name: field(&body, "name")?,
            grants: grants(&body)?,
        };
        text(|out| crate::admin::key(store, &command, &OsRandom, out))
    })
    .await
}

/// `POST /admin/v1/projects/{name}/title` with `{"title": "..."}`.
async fn projects_title(state: Arc<ApiState>, call: Call, name: String, body: Bytes) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = crate::cli::ProjectCommand::Title {
            name,
            title: field(&body_json(&body)?, "title")?,
        };
        text(|out| crate::admin::project(store, &command, out))
    })
    .await
}

/// `POST /admin/v1/projects/{name}/fields` with `git_origin`,
/// `agent_profile` and `owner`, each a string to set it or `null` to clear
/// it, left out to keep it: as `joedocs project set` (JD-124 REQ-10).
async fn projects_fields(state: Arc<ApiState>, call: Call, name: String, body: Bytes) -> Response {
    authorized(state, call, move |store, _, admin| {
        let body = body_json(&body)?;
        let fields = field_changes(&body)?;
        // The owner is a global admin's to change (JD-148 REQ-04); a
        // project admin may send the owner as it is.
        if !matches!(fields[2], Sent::Keep) && !roles_of(store, admin)?.is_global_admin() {
            let now = store
                .project_fields(&name)
                .map_err(|e| ApiError::from(&e))?
                .owner;
            let same = match &fields[2] {
                Sent::Set(owner) => now.as_deref() == Some(owner.as_str()),
                Sent::Clear => now.is_none(),
                Sent::Keep => true,
            };
            if !same {
                return Err(ApiError::from(&store::Error::role_required(
                    store::Capability::ManageServer,
                    None,
                )));
            }
        }
        let change = crate::store::ProjectFieldsChange {
            git_origin: fields[0].as_change(),
            agent_profile: fields[1].as_change(),
            owner: fields[2].as_change(),
        };
        let actor = crate::store::Actor::new(admin.name(), crate::admin::ADMIN_CLIENT);
        text(|out| crate::admin::project_set(store, &actor, &name, &change, out))
    })
    .await
}

/// One field of a fields body, as sent.
enum Sent {
    Keep,
    Set(String),
    Clear,
}

impl Sent {
    fn as_change(&self) -> crate::store::FieldChange<'_> {
        match self {
            Self::Keep => crate::store::FieldChange::Keep,
            Self::Set(value) => crate::store::FieldChange::Set(value),
            Self::Clear => crate::store::FieldChange::Clear,
        }
    }
}

/// The project fields of `body`, in order, refusing any other key and a
/// value that is not a string or `null`.
fn field_changes(body: &Value) -> Result<[Sent; 3], ApiError> {
    const FIELDS: [&str; 3] = ["git_origin", "agent_profile", "owner"];
    let bad = |message: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
    let object = body
        .as_object()
        .ok_or_else(|| bad("the body must be a JSON object".to_owned()))?;
    if let Some(unknown) = object.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(bad(format!(
            "`{unknown}` is not a project field (git_origin, agent_profile, owner)"
        )));
    }
    let sent = |key: &str| match object.get(key) {
        None => Ok(Sent::Keep),
        Some(Value::Null) => Ok(Sent::Clear),
        Some(Value::String(value)) => Ok(Sent::Set(value.clone())),
        Some(_) => Err(bad(format!(
            "`{key}` must be a string, or null to clear it"
        ))),
    };
    Ok([sent(FIELDS[0])?, sent(FIELDS[1])?, sent(FIELDS[2])?])
}

/// `GET /admin/v1/front-matter/keys?type=T[&project=P][&file=F]`: as
/// `joedocs front-matter show` (JD-124), with the type's short forms as
/// `short_forms` too (JD-164 REQ-10).
async fn front_matter_show(state: Arc<ApiState>, call: Call, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, admin| {
        let doc_type = decoded(&uri, "type").ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "`type` (a document type) is required",
            )
        })?;
        let project = decoded(&uri, "project");
        if let Some(project) = &project {
            require_on(store, admin, project, store::Capability::Read)?;
        }
        let file = decoded(&uri, "file");
        let mut out = Vec::new();
        crate::admin::front_matter_show(
            store,
            project.as_deref(),
            &doc_type,
            file.as_deref(),
            &mut out,
        )
        .map_err(|e| from_crate(&e))?;
        let short_forms: Vec<Value> = store
            .key_list(project.as_deref())
            .map_err(|e| ApiError::from(&e))?
            .short_forms(&doc_type)
            .into_iter()
            .map(
                |(pattern, form)| json!({"pattern": pattern, "form": form.form, "file": form.file}),
            )
            .collect();
        Ok(axum::Json(json!({
            "output": String::from_utf8_lossy(&out),
            "problems": 0,
            "short_forms": short_forms,
        }))
        .into_response())
    })
    .await
}

/// `GET /admin/v1/front-matter` and `GET /admin/v1/projects/{name}/front-matter`:
/// the key file as stored.
async fn front_matter_get(state: Arc<ApiState>, call: Call, project: Option<String>) -> Response {
    authorized(state, call, move |store, _, _| {
        text(|out| crate::admin::front_matter_get(store, project.as_deref(), out))
    })
    .await
}

/// `PUT /admin/v1/front-matter` and `PUT /admin/v1/projects/{name}/front-matter`
/// with `{"content": "...", "expected_revision": N, "summary": "..."}`.
async fn front_matter_put(
    state: Arc<ApiState>,
    call: Call,
    project: Option<String>,
    body: Bytes,
) -> Response {
    authorized(state, call, move |store, _, admin| {
        let body = body_json(&body)?;
        let content = field(&body, "content")?;
        let expected_revision = body
            .get("expected_revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "`expected_revision` (the revision last read) is required",
                )
            })?;
        let summary = body.get("summary").and_then(Value::as_str);
        let actor = crate::store::Actor::new(admin.name(), crate::admin::ADMIN_CLIENT);
        let write = crate::admin::KeyFilePut {
            project: project.as_deref(),
            content: &content,
            expected_revision,
            summary,
        };
        text(|out| crate::admin::front_matter_put(store, &actor, &write, out))
    })
    .await
}

/// `POST /admin/v1/projects/{name}/front-matter/rename` with
/// `{"old": "related_plan", "new": "related_plans"}`: as
/// `joedocs front-matter rename` (JD-124 REQ-08).
async fn front_matter_rename(
    state: Arc<ApiState>,
    call: Call,
    project: String,
    body: Bytes,
) -> Response {
    authorized(state, call, move |store, _, admin| {
        let body = body_json(&body)?;
        let old = field(&body, "old")?;
        let new = field(&body, "new")?;
        let actor = crate::store::Actor::new(admin.name(), crate::admin::ADMIN_CLIENT);
        text(|out| crate::admin::front_matter_rename(store, &actor, (&project, &old, &new), out))
    })
    .await
}

/// `GET /admin/v1/front-matter/check` (with `?project=`): as
/// `joedocs front-matter check` (JD-128 REQ-08). Changes nothing.
async fn front_matter_check(state: Arc<ApiState>, call: Call, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, admin| {
        let project = decoded(&uri, "project");
        scoped(store, admin, project.as_deref())?;
        let actor = crate::store::Actor::new(admin.name(), crate::admin::ADMIN_CLIENT);
        text(|out| {
            crate::admin::front_matter_check(store, &actor, (project.as_deref(), false), out)
        })
    })
    .await
}

/// `POST /admin/v1/front-matter/fix` with `{"project": "p"}` (or `{}` for
/// every project): as `joedocs front-matter check --fix` (JD-128
/// REQ-08), as the signed-in administrator.
/// The project a fix body names (`{"project": "p"}`), or every project
/// (`{}` or `{"project": null}`). Anything else is refused, so a
/// malformed scope never widens the fix (JD-128 AMD01-REQ-01).
fn fix_scope(body: &Value) -> Result<Option<String>, ApiError> {
    let bad = |message: &str| ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
    let object = body
        .as_object()
        .ok_or_else(|| bad("the body must be a JSON object, such as {\"project\": \"p\"}"))?;
    if let Some(unknown) = object.keys().find(|k| k.as_str() != "project") {
        return Err(bad(&format!(
            "`{unknown}` is not a field of this request (only `project`)"
        )));
    }
    match object.get("project") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(project)) => Ok(Some(project.clone())),
        Some(_) => Err(bad(
            "`project` must be a project name, or null for every project",
        )),
    }
}

/// The fix route's body, read strictly: one object, only `project`, each
/// field once (JD-128 AMD02-REQ-01).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FixBody {
    #[serde(default)]
    project: Option<String>,
}

/// The project the raw fix body names, or every project for `{}` and
/// `{"project": null}`. An empty body, a repeated field and every shape
/// [`fix_scope`] refuses are `400 invalid_argument`, so the scope is
/// always the one the caller wrote (JD-128 AMD02-REQ-01). Only this route
/// reads its body this way; the others keep [`body_json`].
fn fix_body(body: &[u8]) -> Result<Option<String>, ApiError> {
    let bad = |message: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
    if body.iter().all(u8::is_ascii_whitespace) {
        return Err(bad(
            "the body is empty: send {\"project\": \"p\"} for one project, or {} for every project"
                .to_owned(),
        ));
    }
    // The shape first, naming the field at fault: a derived struct would
    // also take a JSON array (`[]`) as an empty object.
    fix_scope(&body_json(body)?)?;
    // Then strictly, which refuses a repeated field.
    serde_json::from_slice::<FixBody>(body)
        .map(|parsed| parsed.project)
        .map_err(|error| bad(format!("the body is not one plain object: {error}")))
}

async fn front_matter_fix(state: Arc<ApiState>, call: Call, body: Bytes) -> Response {
    authorized(state, call, move |store, _, admin| {
        let project = fix_body(&body)?;
        scoped(store, admin, project.as_deref())?;
        let actor = crate::store::Actor::new(admin.name(), crate::admin::ADMIN_CLIENT);
        text(|out| crate::admin::front_matter_check(store, &actor, (project.as_deref(), true), out))
    })
    .await
}

/// The front matter check and fix: one project's admin, or a global
/// admin for every project.
fn scoped(store: &Store, admin: &Admin, project: Option<&str>) -> Result<(), ApiError> {
    match project {
        Some(project) => require_on(store, admin, project, store::Capability::ManageProject),
        None => check_need(
            store,
            admin,
            &Need::Anywhere(store::Capability::ManageServer),
        ),
    }
}

/// A key's grants change on a global admin's word, or a project admin's
/// on their own projects only (JD-148 REQ-07, D-03). Someone who
/// administers no project is refused for the role, whatever the list
/// holds, even an empty one (AMD01-REQ-02). Returns the caller's roles.
fn may_grant<'p>(
    store: &Store,
    admin: &Admin,
    projects: impl IntoIterator<Item = &'p str>,
) -> Result<store::Roles, ApiError> {
    let roles = roles_of(store, admin)?;
    if roles.is_global_admin() {
        return Ok(roles);
    }
    if !roles.allows_anywhere(store::Capability::ManageProject) {
        return Err(ApiError::from(&store::Error::role_required(
            store::Capability::ManageProject,
            None,
        )));
    }
    projects.into_iter().try_for_each(|project| {
        require_on(store, admin, project, store::Capability::ManageProject)
    })?;
    Ok(roles)
}

/// The reply to a grant change: the key's grants, but only those on the
/// projects the caller administers unless they are a global admin, so no
/// other project's name or permission is shown (JD-148 AMD01-REQ-02).
fn grant_reply(roles: &store::Roles, key: &crate::db::KeyRow) -> Result<Response, ApiError> {
    use std::io::Write as _;
    let shown: Vec<crate::auth::Grant> = key
        .grants
        .iter()
        .filter(|g| {
            roles.is_global_admin() || roles.allows(&g.project, store::Capability::ManageProject)
        })
        .cloned()
        .collect();
    text(|out| {
        writeln!(
            out,
            "API key {} grants: {}",
            key.name,
            crate::admin::grant_list(&shown)
        )?;
        Ok(())
    })
}

async fn keys_grant(state: Arc<ApiState>, call: Call, name: String, body: Bytes) -> Response {
    authorized(state, call, move |store, _, admin| {
        let grants = grants(&body_json(&body)?)?;
        let roles = may_grant(store, admin, grants.iter().map(|g| g.project.as_str()))?;
        let key = store
            .grant(&name, &grants)
            .map_err(|e| ApiError::from(&e))?;
        grant_reply(&roles, &key)
    })
    .await
}

/// `POST /admin/v1/keys/{name}/ungrant` with `{"projects": ["a"]}`.
async fn keys_ungrant(state: Arc<ApiState>, call: Call, name: String, body: Bytes) -> Response {
    authorized(state, call, move |store, _, admin| {
        let body = body_json(&body)?;
        let projects: Option<Vec<String>> = body
            .get("projects")
            .and_then(Value::as_array)
            .and_then(|list| {
                list.iter()
                    .map(|p| p.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|list| !list.is_empty());
        let roles = may_grant(store, admin, projects.iter().flatten().map(String::as_str))?;
        let projects = projects.ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "`projects` must be a list of project names",
            )
        })?;
        let key = store
            .ungrant(&name, &projects)
            .map_err(|e| ApiError::from(&e))?;
        grant_reply(&roles, &key)
    })
    .await
}

async fn keys_rotate(state: Arc<ApiState>, call: Call, name: String) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = crate::cli::KeyCommand::Rotate { name };
        text(|out| crate::admin::key(store, &command, &OsRandom, out))
    })
    .await
}

async fn keys_revoke(state: Arc<ApiState>, call: Call, name: String) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = crate::cli::KeyCommand::Revoke { name };
        text(|out| crate::admin::key(store, &command, &OsRandom, out))
    })
    .await
}

async fn keys_reactivate(state: Arc<ApiState>, call: Call, name: String) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = crate::cli::KeyCommand::Reactivate { name };
        text(|out| crate::admin::key(store, &command, &OsRandom, out))
    })
    .await
}

async fn archive_list(state: Arc<ApiState>, call: Call, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, admin| {
        let project = decoded(&uri, "project");
        if let Some(project) = &project {
            require_on(store, admin, project, store::Capability::Read)?;
        }
        let doc_type = decoded(&uri, "type");
        let visible = visible_to(store, admin)?;
        text(|out| {
            crate::admin::archive_list(
                store,
                (project.as_deref(), doc_type.as_deref()),
                visible.as_ref(),
                out,
            )
        })
    })
    .await
}

async fn archive_restore(state: Arc<ApiState>, call: Call, id: String) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = crate::cli::ArchiveCommand::Restore { document_id: id };
        text(|out| crate::admin::archive(store, &command, out))
    })
    .await
}

/// `POST /admin/v1/comments/{id}/remove` with `{"reason"}` (`body`), and
/// `.../restore` (no body).
async fn comment_command(
    state: Arc<ApiState>,
    call: Call,
    comment_id: String,
    body: Option<Bytes>,
) -> Response {
    authorized(state, call, move |store, _, _| {
        let command = match body {
            Some(body) => crate::cli::CommentCommand::Remove {
                comment_id,
                reason: field(&body_json(&body)?, "reason")?,
            },
            None => crate::cli::CommentCommand::Restore { comment_id },
        };
        text(|out| crate::admin::comment(store, &command, out))
    })
    .await
}

/// `POST /admin/v1/documents/{id}/convert`, `.../files/move` with
/// `{"file", "to", "as"?, "rewrite_links"?}` and `.../files/restore` with `{"file", "version"}`.
async fn document_command(
    state: Arc<ApiState>,
    call: Call,
    id: String,
    body: Bytes,
    which: &'static str,
) -> Response {
    authorized(state, call, move |store, _, admin| {
        let body = body_json(&body)?;
        let command = match which {
            "convert" => crate::cli::DocumentCommand::Convert {
                document_id: Some(id),
                all: false,
            },
            "move" => crate::cli::DocumentCommand::MoveFile {
                document_id: id,
                file: field(&body, "file")?,
                to: field(&body, "to")?,
                as_file: body.get("as").and_then(Value::as_str).map(str::to_owned),
                rewrite_links: flag(&body, "rewrite_links")?,
            },
            _ => crate::cli::DocumentCommand::RestoreFile {
                document_id: id,
                file: field(&body, "file")?,
                version: body.get("version").and_then(Value::as_u64).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_argument",
                        "`version` (a revision number) is required",
                    )
                })?,
            },
        };
        let roles = roles_of(store, admin)?;
        text(|out| crate::admin::document(store, &command, Some(&roles), out))
    })
    .await
}

async fn check(state: Arc<ApiState>, call: Call) -> Response {
    authorized(state, call, |store, state, _| {
        // The themes and skills directories are read again, so a file
        // changed since the server started is found before the next restart.
        let start = crate::admin::StartProblems {
            themes: crate::web::themes::problems(
                &state.themes,
                state.config_file.as_deref(),
                &crate::fs::RealFs,
            ),
            skills: crate::skills::problems(
                &state.skills,
                &crate::skills::protected(store.paths()),
                &crate::fs::RealFs,
            ),
        };
        text(|out| crate::admin::check(store, &state.config_warnings, &start, out))
    })
    .await
}

async fn reindex(state: Arc<ApiState>, call: Call) -> Response {
    authorized(state, call, |store, _, _| {
        text(|out| crate::admin::reindex(store, out))
    })
    .await
}

async fn document(state: Arc<ApiState>, call: Call, id: String, uri: axum::http::Uri) -> Response {
    authorized(state, call, move |store, _, _| {
        let version = match query(&uri, "version") {
            Some(v) => Some(v.parse::<u64>().map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    format!("\"{v}\" is not a revision number"),
                )
            })?),
            None => None,
        };
        if query(&uri, "archive").as_deref() == Some("true") {
            let bytes =
                crate::admin::folder_archive(store, &id, version).map_err(|e| from_crate(&e))?;
            let mut response = bytes.into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/gzip"),
            );
            return Ok(response);
        }
        if let Some(part) = present(&uri, "part") {
            let part = percent_decode(&part);
            let markdown =
                crate::admin::fetch_file(store, &id, &part, version).map_err(|e| from_crate(&e))?;
            return Ok(axum::Json(json!({"markdown": markdown})).into_response());
        }
        let markdown = crate::admin::fetch(store, &id, version).map_err(|e| from_crate(&e))?;
        let files = crate::admin::other_files(store, &id, version).map_err(|e| from_crate(&e))?;
        let reply = match files {
            Some(files) => json!({"markdown": markdown, "files": files}),
            None => json!({"markdown": markdown}),
        };
        Ok(axum::Json(reply).into_response())
    })
    .await
}

/// `GET /admin/v1/backup`: a backup archive, streamed.
async fn backup(state: Arc<ApiState>, call: Call) -> Response {
    let task = tokio::task::spawn_blocking(move || backup_blocking(&state, &call));
    task.await.unwrap_or_else(|error| {
        tracing::error!(%error, "admin API backup task failed");
        internal().into_response()
    })
}

fn internal() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error",
    )
}

/// The backup in three phases: check, authenticate and stage under the
/// store mutex (the snapshot also takes the write lock); compress without
/// it, so MCP and admin calls carry on; then take it briefly to audit.
fn backup_blocking(state: &ApiState, call: &Call) -> Response {
    backup_download(
        &state.shared,
        |store| {
            let checked = match &call.allowed {
                Err(forbidden) => {
                    let who = call
                        .token
                        .as_ref()
                        .and_then(|t| store.admin_token_for(t).ok().flatten())
                        .map(Admin::Token);
                    Err(refused(who, forbidden.clone()))
                }
                Ok(()) => authenticate(store, call).and_then(|admin| {
                    check_need(store, &admin, &call.need)
                        .map(|()| admin.clone())
                        .map_err(|error| refused(Some(admin), error))
                }),
            };
            checked.map_err(|refusal| {
                write_audit(store, refusal.who.as_ref(), call, refusal.error.code, None);
                Box::new(refusal.error.into_response())
            })
        },
        |error| {
            let refused = from_crate(error);
            (refused.code, refused.into_response())
        },
        |store, admin, outcome| write_audit(store, Some(admin), call, outcome, None),
        || {
            #[cfg(test)]
            if let Some(hook) = &state.after_staging {
                hook(&state.shared);
            }
        },
    )
}

/// A backup download, shared by `GET /admin/v1/backup` and the web
/// interface's Maintenance page, in three phases. Under the store lock,
/// `authorize` checks the caller (auditing a refusal itself) and the store
/// is staged (the snapshot also takes the write lock). Without it, the
/// archive is compressed to a temporary file in the state directory, so MCP
/// and admin calls carry on meanwhile. Then, briefly under the lock again,
/// `audit` records the outcome. The reply streams the archive as
/// `application/gzip` with `JoeDocs-Documents` and `JoeDocs-Skipped-Links`;
/// `refusal` gives an error's audit code and reply.
pub(crate) fn backup_download<W>(
    shared: &Shared,
    authorize: impl FnOnce(&Store) -> Result<W, Box<Response>>,
    refusal: impl Fn(&crate::Error) -> (&'static str, Response),
    audit: impl Fn(&Store, &W, &str),
    after_staging: impl FnOnce(),
) -> Response {
    let staged = {
        let Ok(store) = shared.store.lock() else {
            let poisoned = std::io::Error::other("the store lock is poisoned");
            return refusal(&crate::Error::Output(poisoned)).1;
        };
        let who = match authorize(&store) {
            Ok(who) => who,
            Err(reply) => return *reply,
        };
        match crate::backup::stage(&store) {
            Ok(staged) => (who, staged, store.paths().state_dir.clone()),
            Err(error) => {
                let (code, reply) = refusal(&crate::Error::Backup(error));
                audit(&store, &who, code);
                return reply;
            }
        }
    };
    let (who, staged, state_dir) = staged;
    after_staging();
    let mut random = [0_u8; 8];
    let _ = getrandom::fill(&mut random);
    let path = state_dir.join(format!(
        "backup-download-{}-{}.tgz",
        std::process::id(),
        crate::auth::hex(&random)
    ));
    let result = crate::backup::write_staged(&staged, &path)
        .map_err(crate::Error::Backup)
        .and_then(|_| {
            let file = std::fs::File::open(&path);
            // The open file stays readable after its name is removed.
            let _ = std::fs::remove_file(&path);
            file.map_err(|e| {
                tracing::error!(error = %e, "cannot open the backup for download");
                crate::Error::Output(e)
            })
        })
        .map(|file| {
            let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file));
            let mut response = axum::body::Body::from_stream(stream).into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/gzip"),
            );
            if let Ok(value) = HeaderValue::from_str(&staged.manifest().documents.to_string()) {
                headers.insert("joedocs-documents", value);
            }
            if let Ok(value) = HeaderValue::from_str(
                &serde_json::to_string(staged.skipped_links()).unwrap_or_default(),
            ) {
                headers.insert("joedocs-skipped-links", value);
            }
            response
        });
    drop(staged);
    let (outcome, reply) = match result {
        Ok(reply) => ("ok", reply),
        Err(error) => refusal(&error),
    };
    if let Ok(store) = shared.store.lock() {
        audit(&store, &who, outcome);
    } else {
        tracing::error!("cannot write the audit entry: the store lock is poisoned");
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_backup_compresses_without_holding_the_store() {
        use secrecy::ExposeSecret as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::TempDir::new().unwrap();
        let paths = crate::store::Paths {
            home: dir.path().join("vault"),
            state_dir: dir.path().join("state"),
        };
        let git = crate::history::GitCli::new(paths.git_dir(), &paths.home);
        Store::init(&paths, &git).unwrap();
        let clock = Arc::new(crate::clock::FixedClock::at(1_793_000_000));
        let mut store = Store::open(
            paths.clone(),
            crate::store::Settings::from_config(&crate::Config::default()),
            Box::new(git),
            Arc::clone(&clock) as Arc<dyn crate::clock::Clock>,
        )
        .unwrap();
        let created = store.create_admin_token("laptop", &OsRandom).unwrap();
        let secret = crate::totp::base32_decode(created.totp_secret.expose_secret()).unwrap();
        let code = crate::totp::code(&secret, crate::totp::step_at(1_793_000_000));
        let session = store
            .admin_login(&created.token, &code, 8, &OsRandom)
            .unwrap();
        let free = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&free);
        let state = ApiState {
            shared: Shared::new(store),
            after_staging: Some(Arc::new(move |shared: &Shared| {
                seen.store(shared.store.try_lock().is_ok(), Ordering::SeqCst);
            })),
            during_hash: None,
            session_hours: 8,
            device_days: 30,
            token_login: true,
            config_file: None,
            bind: "127.0.0.1:8750".parse().unwrap(),
            allowed_hosts: vec!["127.0.0.1".into()],
            allowed_origins: Vec::new(),
            web_ui: false,
            diagrams: String::new(),
            config_warnings: Vec::new(),
            themes: crate::web::themes::Settings::of(&crate::config::AdminConfig::default()),
            skills: crate::skills::Settings::of(&crate::config::SkillsConfig::default()),
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", created.token.expose_secret())).unwrap(),
        );
        headers.insert(
            SESSION_HEADER,
            HeaderValue::from_str(session.token.expose_secret()).unwrap(),
        );
        let call = Call::new(&state, "admin:backup", &headers);
        let response = backup_blocking(&state, &call);
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            free.load(Ordering::SeqCst),
            "the store mutex was held while compressing"
        );
        let store = state.shared.store.lock().unwrap();
        let rows: i64 = rusqlite::Connection::open(paths.db())
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE tool = 'admin:backup' AND outcome = 'ok'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        drop(store);
        assert_eq!(rows, 1);
        let leftovers = std::fs::read_dir(&paths.state_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("backup-"))
            .count();
        assert_eq!(leftovers, 0, "staging and download files are removed");
    }

    #[test]
    fn ports_are_stripped_from_hosts() {
        assert_eq!(strip_port("docs.example.net:443"), "docs.example.net");
        assert_eq!(strip_port("docs.example.net"), "docs.example.net");
        assert_eq!(strip_port("[::1]:8750"), "::1");
        assert_eq!(strip_port("::1"), "::1");
        assert_eq!(strip_port("host:abc"), "host:abc");
    }

    #[test]
    fn store_errors_map_to_statuses_and_codes() {
        let cases = [
            (
                store::Error::NotFound("JD-1".into()),
                StatusCode::NOT_FOUND,
                "not_found",
            ),
            (
                store::Error::FileNotFound {
                    id: "JD-1".into(),
                    file: "a".into(),
                    at: String::new(),
                },
                StatusCode::NOT_FOUND,
                "not_found",
            ),
            (
                store::Error::FileConflict {
                    id: "JD-1".into(),
                    file: "a".into(),
                    expected: 1,
                    file_revision: 2,
                    current: 3,
                },
                StatusCode::CONFLICT,
                "conflict",
            ),
            (
                store::Error::Archived("JD-1".into()),
                StatusCode::CONFLICT,
                "archived",
            ),
            (
                store::Error::AlreadyExists("x".into()),
                StatusCode::CONFLICT,
                "already_exists",
            ),
            (
                store::Error::KeyNameRetired("k".into()),
                StatusCode::CONFLICT,
                "already_exists",
            ),
            (
                store::Error::invalid("name", "bad"),
                StatusCode::BAD_REQUEST,
                "invalid_argument",
            ),
            (
                store::Error::AdminRefused(AdminRefusal::SessionExpired),
                StatusCode::UNAUTHORIZED,
                "session_expired",
            ),
        ];
        for (error, status, code) in cases {
            let api = ApiError::from(&error);
            assert_eq!((api.status, api.code), (status, code), "{error}");
        }
        let locked = ApiError::from(&store::Error::AdminRefused(AdminRefusal::Locked {
            until: "later".into(),
            retry_after: 42,
        }));
        assert_eq!(locked.retry_after, Some(42));
        let response = locked.into_response();
        assert_eq!(response.headers()[header::RETRY_AFTER], "42");
    }

    /// A store with the user `alice`, whose one-time password is returned,
    /// and the API state around it, with `hook` run while a password is
    /// hashed.
    fn user_state(hook: Option<StagingHook>) -> (tempfile::TempDir, Arc<ApiState>, String) {
        let (dir, state, password, _) = user_state_at(hook);
        (dir, state, password)
    }

    /// As [`user_state`], with the store's clock.
    fn user_state_at(
        hook: Option<StagingHook>,
    ) -> (
        tempfile::TempDir,
        Arc<ApiState>,
        String,
        Arc<crate::clock::FixedClock>,
    ) {
        use secrecy::ExposeSecret as _;
        let dir = tempfile::TempDir::new().unwrap();
        let paths = crate::store::Paths {
            home: dir.path().join("vault"),
            state_dir: dir.path().join("state"),
        };
        let git = crate::history::GitCli::new(paths.git_dir(), &paths.home);
        Store::init(&paths, &git).unwrap();
        let clock = Arc::new(crate::clock::FixedClock::at(1_793_000_000));
        let mut store = Store::open(
            paths,
            crate::store::Settings::from_config(&crate::Config::default()),
            Box::new(git),
            Arc::clone(&clock) as Arc<dyn crate::clock::Clock>,
        )
        .unwrap();
        let password = crate::password::initial_password(&OsRandom).unwrap();
        let hash = crate::password::hash(&password, &OsRandom).unwrap();
        store.create_user("alice", &hash, &OsRandom).unwrap();
        let state = Arc::new(ApiState {
            shared: Shared::new(store),
            after_staging: None,
            during_hash: hook,
            session_hours: 8,
            device_days: 30,
            token_login: true,
            config_file: None,
            bind: "127.0.0.1:8750".parse().unwrap(),
            allowed_hosts: vec!["127.0.0.1".into()],
            allowed_origins: Vec::new(),
            web_ui: false,
            diagrams: String::new(),
            config_warnings: Vec::new(),
            themes: crate::web::themes::Settings::of(&crate::config::AdminConfig::default()),
            skills: crate::skills::Settings::of(&crate::config::SkillsConfig::default()),
        });
        (dir, state, password.expose_secret().to_owned(), clock)
    }

    fn sign_in_call(state: &ApiState) -> Call {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1"));
        Call::new(state, "admin:auth.login", &headers)
    }

    #[tokio::test]
    async fn passwords_are_hashed_while_the_store_is_free_for_other_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let read = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&read);
        let hook: StagingHook = Arc::new(move |shared: &Shared| {
            // Another request's read, while this sign-in hashes.
            if let Ok(store) = shared.store.try_lock()
                && store.users().is_ok()
            {
                seen.fetch_add(1, Ordering::SeqCst);
            }
        });
        let (_dir, state, password) = user_state(Some(hook));
        let body = serde_json::json!({"user": "alice", "password": password}).to_string();
        let response = user_api::sign_in(
            Arc::clone(&state),
            sign_in_call(&state),
            body.clone().into(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            read.load(Ordering::SeqCst),
            1,
            "the store was locked during the hash"
        );
        // An unknown name takes the same path: its dummy hash runs too.
        let body = serde_json::json!({"user": "nobody", "password": password}).to_string();
        let response =
            user_api::sign_in(Arc::clone(&state), sign_in_call(&state), body.into()).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            read.load(Ordering::SeqCst),
            2,
            "the unknown name was hashed too"
        );
    }

    #[tokio::test]
    async fn sign_ins_are_refused_busy_while_both_hashing_places_stay_taken() {
        let (dir, state, password) = user_state(None);
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(std::sync::Mutex::new(wait));
        let mut held = Vec::new();
        for _ in 0..crate::password::HASHING_PERMITS {
            let (shared, wait) = (Arc::clone(&state.shared), Arc::clone(&wait));
            held.push(tokio::spawn(async move {
                shared
                    .hashing()
                    .run(move || {
                        let _ = wait.lock().map(|w| w.recv());
                    })
                    .await
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let body = serde_json::json!({"user": "alice", "password": password}).to_string();
        let started = std::time::Instant::now();
        let response =
            user_api::sign_in(Arc::clone(&state), sign_in_call(&state), body.into()).await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        for _ in 0..crate::password::HASHING_PERMITS {
            release.send(()).unwrap();
        }
        for task in held {
            task.await.unwrap().unwrap();
        }
        let busy: i64 = rusqlite::Connection::open(dir.path().join("state/joedocs.db"))
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE tool = 'admin:auth.login' AND outcome = 'busy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(busy, 1);
    }

    /// Something done to the store while a password is hashed.
    type Meanwhile = Box<dyn FnOnce(&mut Store) + Send>;

    /// `alice`, set up with the password `CHOSEN` and signed in on the
    /// devices `laptop` and `desktop`, with `meanwhile` run (once) during
    /// the next hash.
    struct Alice {
        dir: tempfile::TempDir,
        state: Arc<ApiState>,
        clock: Arc<crate::clock::FixedClock>,
        secret: Vec<u8>,
        meanwhile: Arc<std::sync::Mutex<Option<Meanwhile>>>,
        devices: Vec<(SecretString, SecretString)>,
    }

    const CHOSEN: &str = "a long passphrase of my own";

    impl Alice {
        fn code(&self) -> String {
            use crate::clock::Clock as _;
            crate::totp::code(
                &self.secret,
                crate::totp::step_at(self.clock.now().as_second()),
            )
        }

        fn call(&self, tool: &'static str, device: usize) -> Call {
            use secrecy::ExposeSecret as _;
            let (credential, session) = &self.devices[device];
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1"));
            headers.insert(
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {}", credential.expose_secret())).unwrap(),
            );
            headers.insert(
                SESSION_HEADER,
                HeaderValue::from_str(session.expose_secret()).unwrap(),
            );
            Call::new(&self.state, tool, &headers)
        }
    }

    fn signed_in_alice() -> Alice {
        use crate::store::{SignInRequest, SignedIn};
        use secrecy::ExposeSecret as _;
        let meanwhile: Arc<std::sync::Mutex<Option<Meanwhile>>> =
            Arc::new(std::sync::Mutex::new(None));
        let slot = Arc::clone(&meanwhile);
        let hook: StagingHook = Arc::new(move |shared: &Shared| {
            if let Some(work) = slot.lock().unwrap().take() {
                work(&mut shared.store.lock().unwrap());
            }
        });
        let (dir, state, _, clock) = user_state_at(Some(hook));
        let ok = crate::password::Verified {
            matches: true,
            needs_rehash: false,
        };
        let mut alice = Alice {
            dir,
            state,
            clock,
            secret: Vec::new(),
            meanwhile,
            devices: Vec::new(),
        };
        let chosen =
            crate::password::hash(&SecretString::from(CHOSEN.to_owned()), &OsRandom).unwrap();
        let web = SignInRequest {
            code: None,
            device: None,
            session_hours: 8,
        };
        let state = Arc::clone(&alice.state);
        let mut store = state.shared.store.lock().unwrap();
        // A writer, so disabling her is not refused as the last active
        // global admin (JD-148 REQ-08).
        store
            .set_user_role("alice", crate::store::GlobalRole::Writer)
            .unwrap();
        let begin = store.sign_in_begin("alice").unwrap();
        let Ok(SignedIn::Setup {
            ticket,
            totp: Some(totp),
            ..
        }) = store.sign_in_finish(&begin, ok, None, &web, &OsRandom)
        else {
            panic!("setup first");
        };
        alice.secret = crate::totp::base32_decode(totp.secret.expose_secret()).unwrap();
        let code = alice.code();
        let request = SignInRequest {
            code: Some(&code),
            ..web
        };
        store
            .setup_finish(&ticket, &chosen, &request, &OsRandom)
            .unwrap();
        for name in ["laptop", "desktop"] {
            alice.clock.advance(30);
            let code = alice.code();
            let request = SignInRequest {
                code: Some(&code),
                device: Some(name),
                session_hours: 8,
            };
            let begin = store.sign_in_begin("alice").unwrap();
            let Ok(SignedIn::Session {
                session,
                device: Some(device),
                ..
            }) = store.sign_in_finish(&begin, ok, None, &request, &OsRandom)
            else {
                panic!("a device");
            };
            alice.devices.push((device.credential, session));
        }
        drop(store);
        alice.clock.advance(30);
        alice
    }

    #[tokio::test]
    async fn a_password_change_is_refused_when_its_session_or_password_changed_during_the_hash() {
        let cases: Vec<(&str, Meanwhile, &str)> = vec![
            (
                "revoke device",
                Box::new(|store: &mut Store| {
                    let user = store.user("alice").unwrap();
                    store.revoke_device_of(&user, "laptop").unwrap();
                }),
                "device_invalid",
            ),
            (
                "disable",
                Box::new(|store: &mut Store| {
                    store.disable_user("alice").unwrap();
                }),
                "device_invalid",
            ),
            (
                "reset password",
                Box::new(|store: &mut Store| {
                    store.reset_password("alice", "$argon2id$reset").unwrap();
                }),
                "device_invalid",
            ),
        ];
        for (what, meanwhile, code) in cases {
            check_stale_change(what, meanwhile, code).await;
        }
        // Ending the session needs its token, known only after sign-in.
        let alice = signed_in_alice();
        let session = alice.devices[0].1.clone();
        let end: Meanwhile = Box::new(move |store: &mut Store| {
            store.end_user_session(&session, false).unwrap();
        });
        stale_change(alice, "end session", end, "no_session").await;
    }

    async fn check_stale_change(what: &str, meanwhile: Meanwhile, code: &str) {
        stale_change(signed_in_alice(), what, meanwhile, code).await;
    }

    /// Asks for a password change on `laptop` with `meanwhile` run during
    /// its hash, and checks it is refused with `code` and changes nothing.
    async fn stale_change(alice: Alice, what: &str, meanwhile: Meanwhile, code: &str) {
        let before = {
            let store = alice.state.shared.store.lock().unwrap();
            store
                .sign_in_begin("alice")
                .unwrap()
                .phc()
                .map(str::to_owned)
        };
        *alice.meanwhile.lock().unwrap() = Some(meanwhile);
        let body = serde_json::json!({
            "password": CHOSEN,
            "code": alice.code(),
            "new_password": "a brand new passphrase to use",
        })
        .to_string();
        let response = user_api::change_password(
            Arc::clone(&alice.state),
            alice.call("admin:me.password", 0),
            body.into(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{what}");
        let reply = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&reply).contains(code),
            "{what}: {}",
            String::from_utf8_lossy(&reply)
        );
        let store = alice.state.shared.store.lock().unwrap();
        let after = store
            .sign_in_begin("alice")
            .unwrap()
            .phc()
            .map(str::to_owned);
        assert_ne!(after.as_deref(), None, "{what}: alice still has a password");
        if what == "reset password" {
            assert_eq!(after.as_deref(), Some("$argon2id$reset"), "{what}");
            assert!(store.user("alice").unwrap().must_change_password, "{what}");
        } else {
            assert_eq!(after, before, "{what}: the password did not change");
        }
        if what == "revoke device" || what == "end session" {
            let (credential, session) = &alice.devices[1];
            assert!(
                store.user_api_session(credential, session, 30).is_ok(),
                "{what}: the other device was not signed out"
            );
        }
    }

    #[tokio::test]
    async fn a_busy_user_call_is_audited_with_the_signed_in_user() {
        let alice = signed_in_alice();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(std::sync::Mutex::new(wait));
        let mut held = Vec::new();
        for _ in 0..crate::password::HASHING_PERMITS {
            let (shared, wait) = (Arc::clone(&alice.state.shared), Arc::clone(&wait));
            held.push(tokio::spawn(async move {
                shared
                    .hashing()
                    .run(move || {
                        let _ = wait.lock().map(|w| w.recv());
                    })
                    .await
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let response = user_api::users(
            Arc::clone(&alice.state),
            alice.call("admin:users.create", 0),
            UserRoute::Create,
            serde_json::json!({"name": "bob"}).to_string().into(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        for _ in 0..crate::password::HASHING_PERMITS {
            release.send(()).unwrap();
        }
        for task in held {
            task.await.unwrap().unwrap();
        }
        let rows: Vec<Option<String>> =
            rusqlite::Connection::open(alice.dir.path().join("state/joedocs.db"))
                .unwrap()
                .prepare(
                    "SELECT user_name FROM audit_log WHERE tool = 'admin:users.create' AND outcome = 'busy'",
                )
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        assert_eq!(rows, [Some("alice".to_owned())]);
    }
}
