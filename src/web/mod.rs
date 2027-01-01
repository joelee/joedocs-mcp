//! The admin web interface, served by `joedocs serve` under `/admin/` when
//! `admin.enabled` and `admin.web_ui` are both on (JD-32).
//!
//! Pages are rendered on the server with Askama templates, and need
//! JavaScript: htmx swaps in partial updates and `app.js` wires the
//! behaviour (see `docs/developer-guide.md` § Web interface). An admin
//! signs in as a user with a name, a password and a TOTP code (0.5.1; at
//! the first sign-in, after setting up TOTP), or with an
//! admin token and a code (deprecated); the server then keeps a web session
//! (`jdv_...` for a user, `jdw_...` for a token) in an `HttpOnly`,
//! `SameSite=Strict` cookie, and neither the password nor the admin token
//! is stored by the browser.
//!
//! Every request, in this order: the `Host` check (`server.allowed_hosts`);
//! static files are then served without further checks or audit; for a
//! page, the web session; for a `POST`, the same-origin rule and the CSRF
//! token; then the handler, on a blocking thread with the store; then one
//! audit row with client `joedocs-web` and the tool below. Nothing runs
//! before it is checked.
//!
//! | Route | Audit tool |
//! | --- | --- |
//! | `GET /admin/login` | `admin:web.login_page` |
//! | `POST /admin/login` | `admin:session.create` |
//! | `POST /admin/logout` | `admin:session.delete` |
//! | `POST /admin/sign-in` | `admin:auth.login` |
//! | `GET /admin/setup` | `admin:web.setup_page` |
//! | `POST /admin/setup` | `admin:auth.setup` |
//! | `GET /admin/account` | `admin:me.status` |
//! | `POST /admin/account/password` | `admin:me.password` |
//! | `POST /admin/account/devices/{name}/revoke` | `admin:devices.revoke` |
//! | `POST /admin/account/project-set` | `admin:me.project_set`, only when refused |
//! | `POST /admin/account/theme` | `admin:me.theme`, only when refused |
//! | `POST /admin/account/sets` | `admin:me.sets.create`, only when refused |
//! | `POST /admin/account/sets/{id}` | `admin:me.sets.update`, only when refused |
//! | `POST /admin/account/sets/{id}/delete` | `admin:me.sets.delete`, only when refused |
//! | `GET /admin/skills` | `admin:web.skills`, never for a page shown or a name not found |
//! | `GET /admin/skills/{name}` | as above |
//! | `GET /admin/users` | `admin:users.list` |
//! | `POST /admin/users` | `admin:users.create` |
//! | `GET /admin/users/{name}` | `admin:users.list` |
//! | `POST /admin/users/{name}/role` | `admin:users.role` |
//! | `POST /admin/users/{name}/email` | `admin:users.email` |
//! | `POST /admin/users/{name}/project-role` | `admin:projects.role` |
//! | `POST /admin/users/{name}/disable` | `admin:users.disable` |
//! | `POST /admin/users/{name}/enable` | `admin:users.enable` |
//! | `POST /admin/users/{name}/unlock` | `admin:users.unlock` |
//! | `POST /admin/users/{name}/reset-password` | `admin:users.reset_password` |
//! | `POST /admin/users/{name}/reset-totp` | `admin:users.reset_totp` |
//! | `GET /admin/` | `admin:status` |
//! | `GET /admin/board` | `admin:documents.board` |
//! | `GET /admin/board/preview/{id}` | `admin:documents.get` |
//! | `GET /admin/board/stream` | `admin:documents.board_stream` |
//! | `GET /admin/documents` | `admin:documents.list` |
//! | `GET /admin/documents/{id}` | `admin:documents.get` |
//! | `GET /admin/documents/{id}/history` | `admin:documents.history` |
//! | `GET /admin/documents/{id}/diff` | `admin:documents.diff` |
//! | `GET /admin/documents/{id}/download` | `admin:documents.get` |
//! | `GET /admin/documents/{id}/print` | `admin:documents.get` |
//! | `POST /admin/documents/{id}/star` | `admin:web.star`, only when refused |
//! | `GET /admin/documents/{id}/stream` | `admin:documents.stream` |
//! | `GET /admin/documents/{id}/comments` | `admin:web.comments` |
//! | `GET /admin/documents/{id}/comments/new` | `admin:web.comment_page` |
//! | `GET /admin/documents/{id}/comments/{n}/edit` | `admin:web.comment_page` |
//! | `POST /admin/documents/{id}/comments` | `admin:comments.add` |
//! | `POST /admin/documents/{id}/comments/{n}` | `admin:comments.edit` |
//! | `POST /admin/documents/{id}/comments/{n}/remove` | `admin:comments.remove` |
//! | `POST /admin/documents/{id}/comments/{n}/restore` | `admin:comments.restore` |
//! | `GET /admin/documents/{id}/approvals` | `admin:web.approvals` |
//! | `GET /admin/documents/{id}/approvals/new` | `admin:web.approval_page` |
//! | `POST /admin/documents/{id}/approvals` | `admin:approvals.approve` |
//! | `POST /admin/documents/{id}/approvals/feedback` | `admin:approvals.feedback` |
//! | `GET /admin/documents/{id}/approvals/{n}/withdraw` | `admin:web.withdraw_page` |
//! | `POST /admin/documents/{id}/approvals/{n}/withdraw` | `admin:approvals.withdraw` |
//! | `GET /admin/documents/{id}/answers` | `admin:web.answers`, only when refused |
//! | `POST /admin/documents/{id}/answers` | `admin:answers.save`, only when refused |
//! | `POST /admin/documents/{id}/answers/submit` | `admin:answers.submit` |
//! | `POST /admin/documents/{id}/answers/feedback` | `admin:answers.feedback` |
//! | `POST /admin/documents/{id}/answers/{n}/revoke` | `admin:answers.revoke` |
//! | `POST /admin/preview` | `admin:web.preview`, only when refused |
//! | `GET /admin/documents/new` | `admin:web.new_page` |
//! | `POST /admin/documents` | `admin:documents.create` |
//! | `GET /admin/documents/{id}/edit` | `admin:web.edit_page` |
//! | `POST /admin/documents/{id}/edit` | `admin:documents.update` |
//! | `POST /admin/documents/upload` | `admin:web.upload_document` |
//! | `POST /admin/documents/{id}/files/upload` | `admin:web.upload_file` |
//! | `GET /admin/documents/{id}/files/new` | `admin:web.new_file_page` |
//! | `POST /admin/documents/{id}/files` | `admin:document.create_file` |
//! | `POST /admin/documents/{id}/revert` | `admin:documents.revert` |
//! | `GET /admin/projects/{name}/edit` | `admin:web.project_file_page` |
//! | `POST /admin/projects/{name}/files` | `admin:projects.file` |
//! | `GET /admin/diagrams/{key}.svg` | `admin:web.diagram` |
//! | `GET /admin/search` | `admin:documents.search` |
//! | `GET /admin/search/suggest` | `admin:documents.suggest`, only when refused |
//! | `GET /admin/projects` | `admin:projects.list` |
//! | `POST /admin/projects` | `admin:projects.add` |
//! | `GET /admin/projects/{name}` | `admin:projects.get` |
//! | `GET /admin/projects/{name}/history` | `admin:projects.history` |
//! | `GET /admin/projects/{name}/diff` | `admin:projects.diff` |
//! | `POST /admin/projects/{name}/pin` | `admin:web.pin`, only when refused |
//! | `POST /admin/projects/{name}/title` | `admin:projects.title` |
//! | `POST /admin/projects/{name}/fields` | `admin:projects.fields` |
//! | `POST /admin/projects/{name}/agents-reviewed` | `admin:projects.agents_reviewed` |
//! | `POST /admin/projects/{name}/front-matter` | `admin:projects.front_matter` |
//! | `POST /admin/projects/{name}/front-matter/rename` | `admin:front_matter.rename` |
//! | `POST /admin/projects/{name}/front-matter/fix` | `admin:front_matter.fix` |
//! | `GET /admin/front-matter` | `admin:front_matter.get` |
//! | `POST /admin/front-matter` | `admin:front_matter.put` |
//! | `GET /admin/keys` | `admin:keys.list` |
//! | `POST /admin/keys` | `admin:keys.create` |
//! | `GET /admin/keys/{name}` | `admin:keys.get` (a past name redirects to the current one) |
//! | `POST /admin/keys/{name}/grant` | `admin:keys.grant` |
//! | `POST /admin/keys/{name}/ungrant` | `admin:keys.ungrant` |
//! | `POST /admin/keys/{name}/rotate` | `admin:keys.rotate` |
//! | `POST /admin/keys/{name}/revoke` | `admin:keys.revoke` |
//! | `POST /admin/keys/{name}/reactivate` | `admin:keys.reactivate` |
//! | `POST /admin/keys/{name}/rename` | `admin:keys.rename` |
//! | `GET /admin/audit` | `admin:audit.list` |
//! | `GET /admin/archive` | `admin:archive.list` |
//! | `POST /admin/archive/{id}/restore` | `admin:archive.restore` |
//! | `POST /admin/documents/{id}/convert` | `admin:document.convert` |
//! | `POST /admin/documents/{id}/move-file` | `admin:document.move_file` |
//! | `POST /admin/documents/{id}/restore-file` | `admin:document.restore_file` |
//! | `POST /admin/documents/{id}/archive` | `admin:document.archive` |
//! | `POST /admin/documents/{id}/status` | `admin:documents.status` |
//! | `GET /admin/documents/{id}/resolve-attention` | `admin:web.resolve_attention_page` |
//! | `POST /admin/documents/{id}/resolve-attention` | `admin:documents.resolve_attention` |
//! | `GET /admin/maintenance` | `admin:web.maintenance_page` |
//! | `POST /admin/maintenance/check` | `admin:check` |
//! | `POST /admin/maintenance/reindex` | `admin:reindex` |
//! | `POST /admin/maintenance/backup` | `admin:backup` |
//! | any other path under `/admin/` | `admin:web.unknown` |
//!
//! Only `/admin/` is a stable entry point; other page paths, the HTML and
//! the cookie may change in any release. Scripts use `/admin/v1/`.

mod assets;
mod board_signal;
mod icons;
mod key_names;
mod link_map;
pub(crate) mod markdown;
pub(crate) mod markdown_help;
mod on_this_page;
mod pages;
mod pins;
pub mod plantuml;
mod quick_links;
mod reasons;
mod session;
pub mod themes;

use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::any;
use secrecy::SecretString;

use crate::mcp::{BODY_LIMIT, ServerOptions, Shared, classify, host_allowed};
use crate::store::{self, Admin, AdminRefusal, Capability, Store};

/// The client name on the web interface's audit rows.
pub const CLIENT: &str = "joedocs-web";

/// Web interface settings, from `[admin]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebOptions {
    /// The longest a session lasts, in hours:
    /// `admin.auth_session_lifetime_expiry` (JD-148 D-06). It is also the
    /// session cookie's `Max-Age`.
    pub session_hours: u32,
    /// How `PlantUML` diagrams are drawn: from `admin.web_plantuml_url`
    /// and `admin.use_plantuml_cli`, chosen when the server starts.
    pub diagrams: plantuml::Diagrams,
    /// How long one `PlantUML` drawing may take:
    /// [`plantuml::DRAW_TIMEOUT`] (shorter in tests).
    pub diagram_timeout: std::time::Duration,
    /// The Board's settings.
    pub board: BoardOptions,
    /// `admin.web_text_width`: the longest line of a document's text, in
    /// characters; 0 for no cap.
    pub text_width: u32,
    /// `admin.web_toc_depth`: how many heading levels "On this page" lists.
    pub toc_depth: u32,
    /// The themes: the built-in and bundled ones, and the themes
    /// directory's when the server loaded it, with the server's defaults.
    pub themes: Arc<themes::Catalogue>,
    /// The theme keys, for Maintenance's check, which reads the themes
    /// directory again as the admin API's `check` does.
    pub theme_settings: themes::Settings,
    /// The `[skills]` keys, for the maintenance page's check.
    pub skill_settings: crate::skills::Settings,
    /// `ServerOptions::config_warnings`, for Maintenance's check.
    pub config_warnings: Vec<String>,
    /// `admin.web_current_key_names`: whether pages show a renamed key's
    /// current name (JD-108).
    pub current_key_names: bool,
    /// The editable types in effect (`DocumentsConfig::editable_types`):
    /// the types users may create and edit here (JD-141 D-02).
    pub editable_types: Vec<String>,
    /// `admin.web_code_highlighting`: whether pages with a fenced block
    /// naming its language offer highlight.js (JD-141 amendment 01 D-10).
    pub code_highlighting: bool,
    /// `admin.web_pinned_projects`: the most projects a user may pin to
    /// the side menu; 0 turns pinning off (JD-159 D-11).
    pub pinned_projects: usize,
}

/// The Board's settings, from `[documents]` and `[admin]` (JD-47).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardOptions {
    /// The closed statuses in effect (`DocumentsConfig::closed_statuses`).
    pub closed_statuses: Vec<String>,
    /// The active statuses in effect (`DocumentsConfig::active_statuses`):
    /// the Board's default status filter (JD-128 REQ-14).
    pub active_statuses: Vec<String>,
    /// `admin.board_refresh_ms`.
    pub refresh_ms: u32,
    /// `admin.board_preview_ms`.
    pub preview_ms: u32,
    /// How often an open Board stream sends a comment line and checks its
    /// session: 15 seconds (shorter in tests).
    pub keep_alive: std::time::Duration,
}

/// The extra directive a page that loads Pele needs: Pele sets `style`
/// attributes on the SVG it draws (no `<style>` elements, no scripts).
pub(crate) const PELE_STYLE_ATTRIBUTES: &str = "; style-src-attr 'unsafe-inline'";

/// State shared by every page request.
pub(crate) struct WebState {
    shared: Arc<Shared>,
    options: WebOptions,
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    csp: HeaderValue,
    /// `server.bind`, for the Overview's health probe.
    bind: std::net::SocketAddr,
    /// The config file in use, for the Overview.
    config_file: Option<std::path::PathBuf>,
    /// `admin.token_login`: whether admin tokens may still sign in.
    token_login: bool,
    /// `admin.device_days`, shown on the Account page.
    device_days: u32,
    /// The Board's change signal and open streams.
    board_signal: Arc<board_signal::BoardSignal>,
    /// [`plantuml::DRAW_SLOTS`] places for drawing `PlantUML` diagrams.
    diagram_slots: Arc<tokio::sync::Semaphore>,
    /// `ServerOptions::max_request_bytes`, MCP's limit: the request body
    /// limit of the routes that carry a whole document (JD-141 D-04).
    content_limit: usize,
    /// The skills the server serves: the snapshot MCP serves too.
    skills: crate::skills::Catalogue,
    /// `themes.css`, made from `options.themes` at start.
    stylesheet: assets::Generated,
    /// The web app manifest, made at start.
    manifest: assets::Generated,
}

impl WebState {
    /// How a page with the server's default themes looks: pages with no
    /// session, and errors.
    pub(crate) fn default_look(&self) -> assets::Look {
        self.look(self.options.themes.default_slots())
    }

    /// How a page with `slots` looks.
    pub(crate) fn look(&self, slots: themes::Slots) -> assets::Look {
        assets::Look {
            themes: Arc::clone(self.stylesheet.path()),
            slots,
            manifest: Arc::clone(self.manifest.path()),
        }
    }
}

/// The routes: `/` and `/admin` redirect to `/admin/`, and everything under
/// `/admin/` that is not `/admin/v1/` is a page or a static file. The live
/// pages listen to `changes`.
pub(crate) fn routes(
    shared: &Arc<Shared>,
    web: &WebOptions,
    server: &ServerOptions,
    changes: &Arc<crate::change_signal::ChangeSignal>,
) -> Router {
    let csp = HeaderValue::from_str(&content_security_policy(web.diagrams.server_url()))
        .unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'"));
    let state = Arc::new(WebState {
        shared: Arc::clone(shared),
        options: web.clone(),
        allowed_hosts: server.allowed_hosts.clone(),
        allowed_origins: server.allowed_origins.clone(),
        csp,
        bind: server.bind,
        config_file: server.admin.as_ref().and_then(|a| a.config_file.clone()),
        token_login: server.token_login,
        device_days: server.device_days,
        board_signal: board_signal::BoardSignal::new(Arc::clone(changes)),
        diagram_slots: Arc::new(tokio::sync::Semaphore::new(plantuml::DRAW_SLOTS)),
        content_limit: server.max_request_bytes,
        skills: server.catalogue.clone(),
        stylesheet: assets::Generated::stylesheet("themes.css", web.themes.stylesheet()),
        manifest: assets::Generated::manifest(&web.themes.page_colours()),
    });
    Router::new()
        .route("/", any(dispatch))
        .route("/admin", any(dispatch))
        .route("/admin/", any(dispatch))
        .route("/admin/{*rest}", any(dispatch))
        .with_state(state)
}

/// The policy every page sends. Only `img-src` varies: it names the
/// `PlantUML` server's origin when one is set.
fn content_security_policy(plantuml_url: &str) -> String {
    let plantuml = plantuml_origin(plantuml_url)
        .map(|origin| format!(" {origin}"))
        .unwrap_or_default();
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:{plantuml}; connect-src 'self'; manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
    )
}

/// `scheme://host[:port]` of a `PlantUML` server URL.
fn plantuml_origin(url: &str) -> Option<&str> {
    let after = url.find("://")? + 3;
    let end = url[after..].find('/').map_or(url.len(), |i| after + i);
    (end > after).then(|| &url[..end])
}

/// A page route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    LoginPage,
    Login,
    Logout,
    SignIn,
    SetupPage,
    Setup,
    Account,
    AccountPassword,
    /// `POST /admin/account/project-set` (JD-100): a signed-in user's
    /// switch of their active project set; never audited when it succeeds.
    ProjectSetSwitch,
    /// `POST /admin/account/theme` (JD-105): a signed-in user's own light
    /// and dark themes; never audited when it succeeds.
    AccountTheme,
    /// `POST /admin/account/sets` (JD-100 D-14): a new project set.
    SetCreate,
    /// `POST /admin/account/sets/{id}`: a set's new name and projects.
    SetUpdate(String),
    /// `POST /admin/account/sets/{id}/delete`.
    SetDelete(String),
    DeviceRevoke(String),
    UsersList,
    UsersCreate,
    UserAction(String, pages::users::UserAction),
    /// `POST /admin/users/{name}/role`: sets a user's global role
    /// (JD-148 REQ-08).
    UserRole(String),
    /// `GET /admin/users/{name}`: the User page (JD-148 AMD01-D-06).
    User(String),
    /// `POST /admin/users/{name}/email`: sets or clears a user's email.
    UserEmail(String),
    /// `POST /admin/users/{name}/project-role`: sets or clears a user's
    /// role on one project, from their User page.
    UserProjectRole(String),
    Home,
    Board,
    BoardStream,
    BoardPreview(String),
    DocumentsList,
    Document(String),
    History(String),
    Diff(String),
    Download(String),
    /// `GET /admin/documents/{id}/print` (JD-84).
    Print(String),
    DocumentStream(String),
    /// `GET /admin/documents/{id}/comments`: the Comments tab (JD-137).
    Comments(String),
    /// `GET /admin/documents/{id}/comments/new`: the comment page.
    CommentNew(String),
    /// `GET /admin/documents/{id}/comments/{n}/edit`: the edit page.
    CommentEditPage(String, u64),
    /// `POST /admin/documents/{id}/comments`: a signed-in user's comment.
    CommentAdd(String),
    /// `POST /admin/documents/{id}/comments/{n}`: its author's edit.
    CommentEdit(String, u64),
    /// `POST /admin/documents/{id}/comments/{n}/remove`.
    CommentRemove(String, u64),
    /// `POST /admin/documents/{id}/comments/{n}/restore`.
    CommentRestore(String, u64),
    Diagram(String),
    Search,
    /// `GET /admin/search/suggest?q=`: the top bar's suggestions (JD-112).
    SearchSuggest,
    /// `POST /admin/preview`: the editor's preview of a text, rendered as
    /// its page would (JD-141 D-01); audited only when refused.
    Preview,
    /// `GET /admin/documents/new[?project=][&type=]`: the create page
    /// (JD-141 REQ-09), matched before a document's address.
    DocumentNew,
    /// `GET /admin/documents/{id}/files/new` (JD-159 REQ-04).
    FileNew(String),
    /// `POST /admin/documents/{id}/files`.
    FileCreate(String),
    /// `POST /admin/documents/upload`: the create page filled in from a
    /// `.md` file; nothing is stored (JD-159 AMD01-REQ-04).
    Upload,
    /// `POST /admin/documents/{id}/files/upload`: the new file page filled
    /// in from a `.md` file; nothing is stored (JD-159 AMD01-REQ-06).
    FileUpload(String),
    /// `POST /admin/documents`: creates a document.
    DocumentCreate,
    /// `GET /admin/documents/{id}/edit[?file=]`: the edit page (JD-141
    /// REQ-08).
    DocumentEditPage(String),
    /// `POST /admin/documents/{id}/edit`: saves the edit page's body, tags
    /// and status in one revision.
    DocumentEdit(String),
    /// `POST /admin/documents/{id}/revert`: makes an earlier revision the
    /// latest (JD-141 REQ-10).
    DocumentRevert(String),
    ProjectsList,
    ProjectsAdd,
    /// `GET /admin/projects/{name}` (JD-89).
    Project(String),
    ProjectHistory(String),
    ProjectDiff(String),
    /// `POST /admin/projects/{name}/pin` (JD-159): never audited when it
    /// succeeds, as a pin is private to its user.
    ProjectPin(String),
    ProjectTitle(String),
    ProjectFields(String),
    /// `GET /admin/projects/{name}/edit?file=agents|about`: a project
    /// file in the editor (JD-141 REQ-11).
    ProjectFileEditPage(String),
    /// `POST /admin/projects/{name}/files`: writes it.
    ProjectFileWrite(String),
    /// `POST /admin/projects/{name}/agents-reviewed`: a signed-in user only.
    AgentsReviewed(String),
    /// `POST /admin/projects/{name}/front-matter`: the project key file
    /// (JD-124 D-09).
    ProjectFrontMatter(String),
    /// `POST /admin/projects/{name}/front-matter/rename`: renames a key
    /// in the project's documents (JD-124 REQ-08).
    ProjectKeyRename(String),
    /// `POST /admin/projects/{name}/front-matter/fix`: renames the keys
    /// the list refuses to `x_<key>` (JD-128 REQ-08).
    ProjectKeyFix(String),
    /// `POST /admin/projects/{name}/keys`: grants an API key on the
    /// project, from its Keys section (JD-148 D-03).
    ProjectKeyGrant(String),
    /// `POST /admin/projects/{name}/keys/remove`: removes a key's grant on
    /// the project.
    ProjectKeyUngrant(String),
    /// `POST /admin/projects/{name}/roles`: sets or clears a user's role on
    /// the project, from its Roles section (JD-148 REQ-05).
    ProjectRole(String),
    /// `GET /admin/front-matter`: the server key file and the built-in
    /// list (JD-124 D-09).
    FrontMatter,
    /// `POST /admin/front-matter`: writes the server key file.
    FrontMatterWrite,
    KeysList,
    KeysCreate,
    KeysGrant(String),
    KeysUngrant(String),
    KeysRotate(String),
    KeysRevoke(String),
    KeysReactivate(String),
    Key(String),
    KeysRename(String),
    /// `GET /admin/skills` (JD-156 REQ-05).
    Skills,
    /// `GET /admin/skills/{name}`.
    Skill(String),
    Audit,
    ArchiveList,
    ArchiveRestore(String),
    DocumentConvert(String),
    /// `POST /admin/documents/{id}/star` (JD-84): never audited when it
    /// succeeds, as a star is private to its user.
    Star(String),
    DocumentArchive(String),
    /// `POST /admin/documents/{id}/status` (JD-128 D-05): a signed-in
    /// user's Change status.
    DocumentStatus(String),
    /// `GET /admin/documents/{id}/resolve-attention` (JD-159 REQ-09): the
    /// page that answers the document's `attention` flag with a comment.
    AttentionPage(String),
    /// `POST /admin/documents/{id}/resolve-attention`.
    AttentionResolve(String),
    /// `/admin/documents/{id}/approvals` and the routes under it (JD-173).
    Approvals(String, ApprovalsRoute),
    /// `/admin/documents/{id}/answers` and the routes under it (JD-179).
    Answers(String, AnswersRoute),
    FileMove(String),
    FileRestore(String),
    Maintenance,
    Check,
    Reindex,
    Backup,
    Unknown,
}

/// What a route needs of the person (JD-148 REQ-02, REQ-04, D-01): the
/// dispatcher checks it before the page runs. Every route names one, so a
/// new route does not compile without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    /// No more than its access: the public, sign-in and setup routes.
    Nothing,
    /// Any role but `no_access`, globally or on a project: the Skills page
    /// (JD-156 REQ-05).
    Access,
    /// A capability not tied to one project: anywhere for a project's
    /// capability, or the global role's.
    Anywhere(Capability),
    /// A capability on the project of the document in its path.
    OnDocument(Capability),
    /// A capability on the project in its path.
    OnProject(Capability),
    /// A capability on the project its form names (`project`); a form
    /// naming none, or no project, is left to the page.
    OnFormProject(Capability),
}

/// Who may use a route.
enum Access {
    /// Anyone (the login form).
    Public,
    /// Logging in: the same-origin rule, but no session yet.
    Login,
    /// The TOTP setup page: the setup ticket's cookie, no session.
    Setup,
    /// A current web session, and for a `POST` the CSRF token.
    Session,
}

/// A route under `/admin/documents/{id}/approvals` (JD-173).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalsRoute {
    /// `GET`: the tab (REQ-06).
    Tab,
    /// `GET .../new?file=<path>`: the page that answers a request.
    Page,
    /// `POST`: approves.
    Approve,
    /// `POST .../feedback`: answers a request with a comment.
    Feedback,
    /// `GET .../{n}/withdraw`.
    WithdrawPage(u64),
    /// `POST .../{n}/withdraw`: withdraws approval `n`.
    Withdraw(u64),
}

impl ApprovalsRoute {
    /// What the route needs of the person on the document. Who approved may
    /// withdraw, whatever their role is now, so the page and the store
    /// check that: the route itself asks only to read.
    const fn need(self) -> Capability {
        match self {
            Self::Tab | Self::WithdrawPage(_) | Self::Withdraw(_) => Capability::Read,
            Self::Page | Self::Feedback => Capability::Write,
            Self::Approve => Capability::ManageProject,
        }
    }

    /// The audit log's tool name.
    const fn operation(self) -> &'static str {
        match self {
            Self::Tab => "admin:web.approvals",
            Self::Page => "admin:web.approval_page",
            Self::Approve => "admin:approvals.approve",
            Self::Feedback => "admin:approvals.feedback",
            Self::WithdrawPage(_) => "admin:web.withdraw_page",
            Self::Withdraw(_) => "admin:approvals.withdraw",
        }
    }
}

/// A route under `/admin/documents/{id}/answers` (JD-179). Each needs a
/// signed-in person who may comment on the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnswersRoute {
    /// `GET`: the person's form, for the page's script.
    Form,
    /// `POST`: keeps answers that are not sent yet.
    Save,
    /// `POST .../submit`: sends them as answered.
    Submit,
    /// `POST .../feedback`: sends them with needed ones left open.
    Feedback,
    /// `POST .../{n}/revoke`: takes back those of comment `n`.
    Revoke(u64),
}

impl AnswersRoute {
    /// The audit log's tool name.
    const fn operation(self) -> &'static str {
        match self {
            Self::Form => "admin:web.answers",
            Self::Save => "admin:answers.save",
            Self::Submit => "admin:answers.submit",
            Self::Feedback => "admin:answers.feedback",
            Self::Revoke(_) => "admin:answers.revoke",
        }
    }
}

impl Route {
    fn of(method: &Method, path: &str) -> Self {
        let get = *method == Method::GET || *method == Method::HEAD;
        let post = *method == Method::POST;
        let parts: Vec<&str> = path.trim_start_matches("/admin/").split('/').collect();
        match (path, parts.as_slice()) {
            ("/admin/login", _) if get => Self::LoginPage,
            ("/admin/login", _) if post => Self::Login,
            ("/admin/logout", _) if post => Self::Logout,
            ("/admin/sign-in", _) if post => Self::SignIn,
            ("/admin/setup", _) if get => Self::SetupPage,
            ("/admin/setup", _) if post => Self::Setup,
            ("/admin/account", _) if get => Self::Account,
            ("/admin/account/password", _) if post => Self::AccountPassword,
            ("/admin/account/project-set", _) if post => Self::ProjectSetSwitch,
            ("/admin/account/theme", _) if post => Self::AccountTheme,
            ("/admin/account/sets", _) if post => Self::SetCreate,
            (_, ["account", "sets", id]) if post && !id.is_empty() => {
                Self::SetUpdate(percent_decode(id))
            }
            (_, ["account", "sets", id, "delete"]) if post && !id.is_empty() => {
                Self::SetDelete(percent_decode(id))
            }
            (_, ["account", "devices", name, "revoke"]) if post && !name.is_empty() => {
                Self::DeviceRevoke(percent_decode(name))
            }
            ("/admin/users", _) if get => Self::UsersList,
            ("/admin/users", _) if post => Self::UsersCreate,
            (_, ["users", name, rest @ ..]) if !name.is_empty() => {
                Self::user(get, post, name, rest)
            }
            ("/admin/", _) if get => Self::Home,
            ("/admin/board", _) if get => Self::Board,
            ("/admin/board/stream", _) if get => Self::BoardStream,
            (_, ["board", "preview", id]) if get && !id.is_empty() => {
                Self::BoardPreview(percent_decode(id))
            }
            (_, ["documents"]) if get => Self::DocumentsList,
            (_, ["documents"]) if post => Self::DocumentCreate,
            (_, ["documents", "new"]) if get => Self::DocumentNew,
            (_, ["documents", "upload"]) => Self::from_file(get, post, None, "upload"),
            (_, ["documents", id]) if get && !id.is_empty() => Self::Document(percent_decode(id)),
            (_, ["documents", id, "files", page]) if !id.is_empty() => {
                Self::from_file(get, post, Some(id), page)
            }
            (_, ["documents", id, "comments", rest @ ..]) if !id.is_empty() => {
                Self::comment(get, post, percent_decode(id), rest)
            }
            (_, ["documents", id, "approvals", rest @ ..]) if !id.is_empty() => {
                Self::approval(get, post, percent_decode(id), rest)
            }
            (_, ["documents", id, "answers", rest @ ..]) if !id.is_empty() => {
                Self::answer(get, post, percent_decode(id), rest)
            }
            (_, ["documents", id, page]) if get && !id.is_empty() => {
                Self::document_page(page, percent_decode(id))
            }
            (_, ["diagrams", file]) if get => match file.strip_suffix(".svg") {
                Some(key) if plantuml::is_key(key) => Self::Diagram(key.to_owned()),
                _ => Self::Unknown,
            },
            ("/admin/search", _) if get => Self::Search,
            ("/admin/search/suggest", _) if get => Self::SearchSuggest,
            ("/admin/preview", _) if post => Self::Preview,
            ("/admin/projects", _) if get => Self::ProjectsList,
            ("/admin/projects", _) if post => Self::ProjectsAdd,
            ("/admin/front-matter", _) if get => Self::FrontMatter,
            ("/admin/front-matter", _) if post => Self::FrontMatterWrite,
            (_, ["projects", name, rest @ ..]) if !name.is_empty() => {
                Self::project(get, post, name, rest)
            }
            ("/admin/keys", _) if get => Self::KeysList,
            ("/admin/keys", _) if post => Self::KeysCreate,
            (_, ["keys", name]) if get && !name.is_empty() => Self::Key(percent_decode(name)),
            ("/admin/skills", _) if get => Self::Skills,
            (_, ["skills", name]) if get && !name.is_empty() => Self::Skill(percent_decode(name)),
            ("/admin/audit", _) if get => Self::Audit,
            ("/admin/archive", _) if get => Self::ArchiveList,
            ("/admin/maintenance", _) if get => Self::Maintenance,
            ("/admin/maintenance/check", _) if post => Self::Check,
            ("/admin/maintenance/reindex", _) if post => Self::Reindex,
            ("/admin/maintenance/backup", _) if post => Self::Backup,
            (_, ["archive", id, "restore"]) if post && !id.is_empty() => {
                Self::ArchiveRestore(percent_decode(id))
            }
            (_, ["documents", id, action]) if post && !id.is_empty() => {
                Self::document_action(action, percent_decode(id))
            }
            (_, ["keys", name, action]) if post && !name.is_empty() => {
                Self::key_action(action, percent_decode(name))
            }
            _ => Self::Unknown,
        }
    }

    /// A page at `/admin/documents/{id}/{page}`.
    fn document_page(page: &str, id: String) -> Self {
        match page {
            "history" => Self::History(id),
            "edit" => Self::DocumentEditPage(id),
            "diff" => Self::Diff(id),
            "download" => Self::Download(id),
            "print" => Self::Print(id),
            "stream" => Self::DocumentStream(id),
            "resolve-attention" => Self::AttentionPage(id),
            _ => Self::Unknown,
        }
    }

    /// A form posted to `/admin/documents/{id}/{action}`.
    fn document_action(action: &str, id: String) -> Self {
        match action {
            "convert" => Self::DocumentConvert(id),
            "star" => Self::Star(id),
            "archive" => Self::DocumentArchive(id),
            "status" => Self::DocumentStatus(id),
            "resolve-attention" => Self::AttentionResolve(id),
            "move-file" => Self::FileMove(id),
            "restore-file" => Self::FileRestore(id),
            "edit" => Self::DocumentEdit(id),
            "files" => Self::FileCreate(id),
            "revert" => Self::DocumentRevert(id),
            _ => Self::Unknown,
        }
    }

    /// A form posted to `/admin/keys/{name}/{action}`.
    fn key_action(action: &str, name: String) -> Self {
        match action {
            "grant" => Self::KeysGrant(name),
            "ungrant" => Self::KeysUngrant(name),
            "rotate" => Self::KeysRotate(name),
            "revoke" => Self::KeysRevoke(name),
            "reactivate" => Self::KeysReactivate(name),
            "rename" => Self::KeysRename(name),
            _ => Self::Unknown,
        }
    }

    /// A user's page and its forms: `GET /admin/users/{name}` (JD-148
    /// AMD01-D-06), and `POST` to `/role`, `/email`, `/project-role` or an
    /// action.
    fn user(get: bool, post: bool, name: &str, rest: &[&str]) -> Self {
        let name = percent_decode(name);
        match (rest, get, post) {
            ([], true, _) => Self::User(name),
            (["role"], _, true) => Self::UserRole(name),
            (["email"], _, true) => Self::UserEmail(name),
            (["project-role"], _, true) => Self::UserProjectRole(name),
            ([action], _, true) => match pages::users::UserAction::of(action) {
                Some(action) => Self::UserAction(name, action),
                None => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }

    /// A project's page and its sub-pages (JD-89):
    /// `/admin/projects/{name}[/history|/diff|/title|/agents-reviewed]`,
    /// and its key file and key rename (JD-124).
    fn project(get: bool, post: bool, name: &str, rest: &[&str]) -> Self {
        let name = percent_decode(name);
        match (rest, get, post) {
            ([], true, _) => Self::Project(name),
            (["history"], true, _) => Self::ProjectHistory(name),
            (["diff"], true, _) => Self::ProjectDiff(name),
            (["title"], _, true) => Self::ProjectTitle(name),
            (["pin"], _, true) => Self::ProjectPin(name),
            (["fields"], _, true) => Self::ProjectFields(name),
            (["edit"], true, _) => Self::ProjectFileEditPage(name),
            (["files"], _, true) => Self::ProjectFileWrite(name),
            (["agents-reviewed"], _, true) => Self::AgentsReviewed(name),
            (["front-matter"], _, true) => Self::ProjectFrontMatter(name),
            (["front-matter", "rename"], _, true) => Self::ProjectKeyRename(name),
            (["front-matter", "fix"], _, true) => Self::ProjectKeyFix(name),
            (["keys"], _, true) => Self::ProjectKeyGrant(name),
            (["keys", "remove"], _, true) => Self::ProjectKeyUngrant(name),
            (["roles"], _, true) => Self::ProjectRole(name),
            _ => Self::Unknown,
        }
    }

    /// A page that makes a file of document `id`, or, without one, a
    /// document (JD-159): `new` or `upload`.
    fn from_file(get: bool, post: bool, id: Option<&str>, page: &str) -> Self {
        match (id.map(percent_decode), page) {
            (Some(id), "new") if get => Self::FileNew(id),
            (Some(id), "upload") if post => Self::FileUpload(id),
            (None, "upload") if post => Self::Upload,
            _ => Self::Unknown,
        }
    }

    /// A route under `/admin/documents/{id}/comments` (JD-137 D-15).
    fn comment(get: bool, post: bool, id: String, rest: &[&str]) -> Self {
        let number = |text: &str| text.parse::<u64>().ok().filter(|n| *n > 0);
        match rest {
            [] if get => Self::Comments(id),
            [] if post => Self::CommentAdd(id),
            ["new"] if get => Self::CommentNew(id),
            [n] if post => number(n).map_or(Self::Unknown, |n| Self::CommentEdit(id, n)),
            [n, "edit"] if get => number(n).map_or(Self::Unknown, |n| Self::CommentEditPage(id, n)),
            [n, "remove"] if post => {
                number(n).map_or(Self::Unknown, |n| Self::CommentRemove(id, n))
            }
            [n, "restore"] if post => {
                number(n).map_or(Self::Unknown, |n| Self::CommentRestore(id, n))
            }
            _ => Self::Unknown,
        }
    }

    /// A route under `/admin/documents/{id}/approvals` (JD-173).
    fn approval(get: bool, post: bool, id: String, rest: &[&str]) -> Self {
        let route = match rest {
            [] if get => ApprovalsRoute::Tab,
            [] if post => ApprovalsRoute::Approve,
            ["new"] if get => ApprovalsRoute::Page,
            ["feedback"] if post => ApprovalsRoute::Feedback,
            [n, "withdraw"] => match n.parse::<u64>() {
                Ok(n) if get && n > 0 => ApprovalsRoute::WithdrawPage(n),
                Ok(n) if post && n > 0 => ApprovalsRoute::Withdraw(n),
                _ => return Self::Unknown,
            },
            _ => return Self::Unknown,
        };
        Self::Approvals(id, route)
    }

    /// A route under `/admin/documents/{id}/answers` (JD-179).
    fn answer(get: bool, post: bool, id: String, rest: &[&str]) -> Self {
        let route = match rest {
            [] if get => AnswersRoute::Form,
            [] if post => AnswersRoute::Save,
            ["submit"] if post => AnswersRoute::Submit,
            ["feedback"] if post => AnswersRoute::Feedback,
            [n, "revoke"] if post => match n.parse::<u64>() {
                Ok(n) if n > 0 => AnswersRoute::Revoke(n),
                _ => return Self::Unknown,
            },
            _ => return Self::Unknown,
        };
        Self::Answers(id, route)
    }

    /// What the route needs of the person (D-01).
    #[expect(
        clippy::too_many_lines,
        reason = "every route is named once, so that none is forgotten"
    )]
    fn need(&self) -> Need {
        use Capability::{Account, Comment, ManageProject, ManageServer, Read, Write};
        match self {
            Self::LoginPage
            | Self::Login
            | Self::SignIn
            | Self::SetupPage
            | Self::Setup
            | Self::Unknown => Need::Nothing,
            Self::Logout
            | Self::Account
            | Self::AccountPassword
            | Self::ProjectSetSwitch
            | Self::AccountTheme
            | Self::SetCreate
            | Self::SetUpdate(_)
            | Self::SetDelete(_)
            | Self::DeviceRevoke(_)
            | Self::Home
            | Self::Board
            | Self::BoardStream
            | Self::DocumentsList
            | Self::Search
            | Self::SearchSuggest
            | Self::ProjectsList
            | Self::ArchiveList
            | Self::Diagram(_) => Need::Anywhere(Account),
            Self::Skills | Self::Skill(_) => Need::Access,
            Self::UsersList
            | Self::UsersCreate
            | Self::UserAction(..)
            | Self::UserRole(_)
            | Self::User(_)
            | Self::UserEmail(_)
            | Self::UserProjectRole(_)
            | Self::ProjectsAdd
            | Self::FrontMatter
            | Self::FrontMatterWrite
            | Self::KeysList
            | Self::KeysCreate
            | Self::KeysGrant(_)
            | Self::KeysUngrant(_)
            | Self::KeysRotate(_)
            | Self::KeysRevoke(_)
            | Self::KeysReactivate(_)
            | Self::Key(_)
            | Self::KeysRename(_)
            | Self::Audit
            | Self::Maintenance
            | Self::Check
            | Self::Reindex
            | Self::Backup => Need::Anywhere(ManageServer),
            Self::BoardPreview(_)
            | Self::Document(_)
            | Self::History(_)
            | Self::Diff(_)
            | Self::Download(_)
            | Self::Print(_)
            | Self::DocumentStream(_)
            | Self::Comments(_)
            | Self::Star(_) => Need::OnDocument(Read),
            Self::Approvals(_, route) => Need::OnDocument(route.need()),
            Self::Answers(..)
            | Self::CommentNew(_)
            | Self::CommentEditPage(..)
            | Self::CommentAdd(_)
            | Self::CommentEdit(..) => Need::OnDocument(Comment),
            Self::DocumentEditPage(_)
            | Self::DocumentEdit(_)
            | Self::FileNew(_)
            | Self::FileCreate(_)
            | Self::FileUpload(_)
            | Self::DocumentRevert(_)
            | Self::DocumentStatus(_)
            | Self::AttentionPage(_)
            | Self::AttentionResolve(_)
            | Self::DocumentArchive(_)
            | Self::ArchiveRestore(_) => Need::OnDocument(Write),
            Self::CommentRemove(..)
            | Self::CommentRestore(..)
            | Self::DocumentConvert(_)
            | Self::FileMove(_)
            | Self::FileRestore(_) => Need::OnDocument(ManageProject),
            Self::Project(_)
            | Self::ProjectHistory(_)
            | Self::ProjectDiff(_)
            | Self::ProjectPin(_) => Need::OnProject(Read),
            Self::ProjectTitle(_)
            | Self::ProjectFields(_)
            | Self::ProjectFileEditPage(_)
            | Self::ProjectFileWrite(_)
            | Self::AgentsReviewed(_)
            | Self::ProjectFrontMatter(_)
            | Self::ProjectKeyRename(_)
            | Self::ProjectKeyFix(_)
            | Self::ProjectKeyGrant(_)
            | Self::ProjectKeyUngrant(_)
            | Self::ProjectRole(_) => Need::OnProject(ManageProject),
            Self::DocumentNew | Self::Upload => Need::Anywhere(Write),
            Self::DocumentCreate => Need::OnFormProject(Write),
            // The comment page's preview is the least of the editors'.
            Self::Preview => Need::OnFormProject(Comment),
        }
    }

    /// The document a route is on, by the ID in its path.
    fn document_id(&self) -> Option<&str> {
        match self {
            Self::BoardPreview(id)
            | Self::Document(id)
            | Self::History(id)
            | Self::Diff(id)
            | Self::Download(id)
            | Self::Print(id)
            | Self::DocumentStream(id)
            | Self::Comments(id)
            | Self::CommentNew(id)
            | Self::CommentEditPage(id, _)
            | Self::CommentAdd(id)
            | Self::CommentEdit(id, _)
            | Self::CommentRemove(id, _)
            | Self::CommentRestore(id, _)
            | Self::DocumentEditPage(id)
            | Self::DocumentEdit(id)
            | Self::FileNew(id)
            | Self::FileCreate(id)
            | Self::FileUpload(id)
            | Self::DocumentRevert(id)
            | Self::ArchiveRestore(id)
            | Self::DocumentConvert(id)
            | Self::Star(id)
            | Self::DocumentArchive(id)
            | Self::DocumentStatus(id)
            | Self::AttentionPage(id)
            | Self::AttentionResolve(id)
            | Self::Approvals(id, _)
            | Self::Answers(id, _)
            | Self::FileMove(id)
            | Self::FileRestore(id) => Some(id),
            _ => None,
        }
    }

    /// The document the route's audit row names: the one whose attention
    /// flag is resolved, by a comment and a revision (JD-159 STEP-08), or
    /// whose approval is given, refused or withdrawn (JD-173), or whose
    /// questions are answered (JD-179).
    fn audited_document(&self) -> Option<String> {
        match self {
            Self::AttentionResolve(id)
            | Self::Answers(id, _)
            | Self::Approvals(
                id,
                ApprovalsRoute::Approve | ApprovalsRoute::Feedback | ApprovalsRoute::Withdraw(_),
            ) => id
                .parse::<crate::document::DocumentId>()
                .ok()
                .map(|id| id.to_string()),
            _ => None,
        }
    }

    /// The project a route is on, by the name in its path.
    fn project_name(&self) -> Option<&str> {
        match self {
            Self::Project(name)
            | Self::ProjectHistory(name)
            | Self::ProjectDiff(name)
            | Self::ProjectPin(name)
            | Self::ProjectTitle(name)
            | Self::ProjectFields(name)
            | Self::ProjectFileEditPage(name)
            | Self::ProjectFileWrite(name)
            | Self::AgentsReviewed(name)
            | Self::ProjectFrontMatter(name)
            | Self::ProjectKeyRename(name)
            | Self::ProjectKeyFix(name)
            | Self::ProjectKeyGrant(name)
            | Self::ProjectKeyUngrant(name)
            | Self::ProjectRole(name) => Some(name),
            _ => None,
        }
    }

    /// The API key an action on a key is done to, by the name in its path
    /// (JD-102 D-02): the audit log records it as the entry's target.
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

    /// The API key a project's Keys section acts on, by the name in its
    /// form (JD-148 D-03), for the audit log as [`Route::target_key`].
    fn form_key<'r>(&self, request: &'r WebRequest) -> Option<&'r str> {
        match self {
            Self::ProjectKeyGrant(_) | Self::ProjectKeyUngrant(_) => request.form("key"),
            _ => None,
        }
    }

    /// The audit log's tool name: the matching admin API operation, or
    /// `admin:web.<page>` for a page the API does not have.
    fn operation(&self) -> &'static str {
        match self {
            Self::LoginPage => "admin:web.login_page",
            Self::Login => "admin:session.create",
            Self::Logout => "admin:session.delete",
            Self::SignIn => "admin:auth.login",
            Self::SetupPage => "admin:web.setup_page",
            Self::Setup => "admin:auth.setup",
            Self::Account => "admin:me.status",
            Self::AccountPassword => "admin:me.password",
            Self::ProjectSetSwitch => "admin:me.project_set",
            Self::AccountTheme => "admin:me.theme",
            Self::SetCreate => "admin:me.sets.create",
            Self::SetUpdate(_) => "admin:me.sets.update",
            Self::SetDelete(_) => "admin:me.sets.delete",
            Self::DeviceRevoke(_) => "admin:devices.revoke",
            Self::UsersList | Self::User(_) => "admin:users.list",
            Self::UsersCreate => "admin:users.create",
            Self::UserRole(_) => "admin:users.role",
            Self::UserEmail(_) => "admin:users.email",
            Self::ProjectRole(_) | Self::UserProjectRole(_) => "admin:projects.role",
            Self::UserAction(_, action) => action.operation(),
            Self::Home => "admin:status",
            Self::Board => "admin:documents.board",
            Self::BoardStream => "admin:documents.board_stream",
            Self::DocumentsList => "admin:documents.list",
            Self::Document(_) | Self::Download(_) | Self::Print(_) | Self::BoardPreview(_) => {
                "admin:documents.get"
            }
            Self::History(_) => "admin:documents.history",
            Self::Diff(_) => "admin:documents.diff",
            Self::DocumentStream(_) => "admin:documents.stream",
            Self::Comments(_) => "admin:web.comments",
            Self::CommentNew(_) | Self::CommentEditPage(..) => "admin:web.comment_page",
            Self::CommentAdd(_) => "admin:comments.add",
            Self::CommentEdit(..) => "admin:comments.edit",
            Self::CommentRemove(..) => "admin:comments.remove",
            Self::CommentRestore(..) => "admin:comments.restore",
            Self::Diagram(_) => "admin:web.diagram",
            Self::Search => "admin:documents.search",
            Self::SearchSuggest => "admin:documents.suggest",
            Self::Preview => "admin:web.preview",
            Self::DocumentNew => "admin:web.new_page",
            Self::Upload => "admin:web.upload_document",
            Self::FileUpload(_) => "admin:web.upload_file",
            Self::FileNew(_) => "admin:web.new_file_page",
            Self::FileCreate(_) => "admin:document.create_file",
            Self::DocumentCreate => "admin:documents.create",
            Self::DocumentEditPage(_) => "admin:web.edit_page",
            Self::DocumentEdit(_) => "admin:documents.update",
            Self::DocumentRevert(_) => "admin:documents.revert",
            Self::ProjectsList => "admin:projects.list",
            Self::ProjectsAdd => "admin:projects.add",
            Self::Project(_) => "admin:projects.get",
            Self::ProjectHistory(_) => "admin:projects.history",
            Self::ProjectDiff(_) => "admin:projects.diff",
            Self::ProjectPin(_) => "admin:web.pin",
            Self::ProjectTitle(_) => "admin:projects.title",
            Self::ProjectFields(_) => "admin:projects.fields",
            Self::ProjectFileEditPage(_) => "admin:web.project_file_page",
            Self::ProjectFileWrite(_) => "admin:projects.file",
            Self::AgentsReviewed(_) => "admin:projects.agents_reviewed",
            Self::ProjectFrontMatter(_) => "admin:projects.front_matter",
            Self::ProjectKeyRename(_) => "admin:front_matter.rename",
            Self::ProjectKeyFix(_) => "admin:front_matter.fix",
            Self::FrontMatter => "admin:front_matter.get",
            Self::FrontMatterWrite => "admin:front_matter.put",
            Self::KeysList => "admin:keys.list",
            Self::KeysCreate => "admin:keys.create",
            Self::KeysGrant(_) | Self::ProjectKeyGrant(_) => "admin:keys.grant",
            Self::KeysUngrant(_) | Self::ProjectKeyUngrant(_) => "admin:keys.ungrant",
            Self::KeysRotate(_) => "admin:keys.rotate",
            Self::KeysRevoke(_) => "admin:keys.revoke",
            Self::KeysReactivate(_) => "admin:keys.reactivate",
            Self::Key(_) => "admin:keys.get",
            Self::KeysRename(_) => "admin:keys.rename",
            Self::Skills | Self::Skill(_) => "admin:web.skills",
            Self::Audit => "admin:audit.list",
            Self::ArchiveList => "admin:archive.list",
            Self::ArchiveRestore(_) => "admin:archive.restore",
            Self::DocumentConvert(_) => "admin:document.convert",
            Self::Star(_) => "admin:web.star",
            Self::DocumentArchive(_) => "admin:document.archive",
            Self::DocumentStatus(_) => "admin:documents.status",
            Self::AttentionPage(_) => "admin:web.resolve_attention_page",
            Self::AttentionResolve(_) => "admin:documents.resolve_attention",
            Self::Approvals(_, route) => route.operation(),
            Self::Answers(_, route) => route.operation(),
            Self::FileMove(_) => "admin:document.move_file",
            Self::FileRestore(_) => "admin:document.restore_file",
            Self::Maintenance => "admin:web.maintenance_page",
            Self::Check => "admin:check",
            Self::Reindex => "admin:reindex",
            Self::Backup => "admin:backup",
            Self::Unknown => "admin:web.unknown",
        }
    }

    /// Whether the route carries a whole document, so it reads up to
    /// MCP's request limit rather than [`BODY_LIMIT`] (JD-141 D-04). The
    /// content routes join this list as they are added.
    const fn carries_content(&self) -> bool {
        matches!(
            self,
            Self::Preview
                | Self::DocumentEdit(_)
                | Self::DocumentCreate
                | Self::FileCreate(_)
                | Self::Upload
                | Self::FileUpload(_)
                | Self::ProjectFileWrite(_)
                | Self::Answers(_, AnswersRoute::Save)
        )
    }

    /// Whether a page's script asked, so that a refusal is JSON too.
    const fn answers_a_script(&self) -> bool {
        matches!(
            self,
            Self::Answers(
                _,
                AnswersRoute::Form
                    | AnswersRoute::Save
                    | AnswersRoute::Submit
                    | AnswersRoute::Feedback
            )
        )
    }

    /// The most a request to this route may send: `content_limit`
    /// (`ServerOptions::max_request_bytes`, never under [`BODY_LIMIT`])
    /// for a content route, [`BODY_LIMIT`] for every other.
    pub(crate) const fn body_limit(&self, content_limit: usize) -> usize {
        if self.carries_content() && content_limit > BODY_LIMIT {
            content_limit
        } else {
            BODY_LIMIT
        }
    }

    /// Whether a `GET` of this route is a page a person opens, not a part
    /// of one, a stream or a file (JD-159 D-22).
    const fn opens_page(&self) -> bool {
        !matches!(
            self,
            Self::BoardPreview(_)
                | Self::SearchSuggest
                | Self::Download(_)
                | Self::BoardStream
                | Self::DocumentStream(_)
                | Self::Diagram(_)
                | Self::Answers(..)
                | Self::Unknown
        )
    }

    /// Whether only a refused request is audited: a star, a pin, and a user's
    /// own project sets, are private to the user, and every admin reads
    /// the audit log (JD-84 D-04; JD-100 D-14); a suggestion is asked for
    /// at every keystroke (JD-112 D-06); answers are their author's alone
    /// until they are sent (JD-179 REQ-04).
    fn audited_only_when_refused(&self) -> bool {
        matches!(
            self,
            Self::Star(_)
                | Self::ProjectPin(_)
                | Self::SearchSuggest
                | Self::Preview
                | Self::Upload
                | Self::FileUpload(_)
                | Self::ProjectSetSwitch
                | Self::AccountTheme
                | Self::SetCreate
                | Self::SetUpdate(_)
                | Self::SetDelete(_)
                | Self::Answers(_, AnswersRoute::Form | AnswersRoute::Save)
        )
    }

    /// Whether a request that ended with `outcome` gets an audit row. The
    /// Skills page writes nothing (JD-156 REQ-05): only a request refused
    /// before it is logged.
    fn audits(&self, outcome: &str) -> bool {
        match self {
            Self::Skills | Self::Skill(_) => !matches!(outcome, "ok" | "not_found"),
            _ => !(self.audited_only_when_refused() && outcome == "ok"),
        }
    }

    fn access(&self) -> Access {
        match self {
            Self::LoginPage => Access::Public,
            Self::Login => Access::Login,
            Self::SetupPage => Access::Setup,
            // Everything else needs a session, so a new route is closed
            // until it is made public on purpose.
            _ => Access::Session,
        }
    }
}

/// A request, read once.
#[derive(Clone)]
pub(crate) struct WebRequest {
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    raw_query: Option<String>,
    headers: HeaderMap,
    form: Vec<(String, String)>,
}

impl WebRequest {
    fn new(parts: &axum::http::request::Parts, body: &Bytes) -> Self {
        let raw_query = parts.uri.query().map(str::to_owned);
        let query = raw_query
            .as_deref()
            .map(|q| form_urlencoded::parse(q.as_bytes()).into_owned().collect())
            .unwrap_or_default();
        let form = if parts.method == Method::POST {
            form_urlencoded::parse(body).into_owned().collect()
        } else {
            Vec::new()
        };
        Self {
            method: parts.method.clone(),
            path: parts.uri.path().to_owned(),
            query,
            raw_query,
            headers: parts.headers.clone(),
            form,
        }
    }

    /// The first query parameter `key`.
    pub(crate) fn query(&self, key: &str) -> Option<&str> {
        first(&self.query, key)
    }

    /// Whether the query has the parameter `key` and no other.
    pub(crate) fn has_only(&self, key: &str) -> bool {
        !self.query.is_empty() && self.query.iter().all(|(k, _)| k == key)
    }

    /// The first form field `key`.
    pub(crate) fn form(&self, key: &str) -> Option<&str> {
        first(&self.form, key)
    }

    /// Every form field `key`, in order.
    pub(crate) fn form_all(&self, key: &str) -> Vec<&str> {
        self.form
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Every query parameter `key`, in order.
    pub(crate) fn query_all(&self, key: &str) -> Vec<&str> {
        self.query
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Every value of query parameter `key` as a list: each occurrence is
    /// split on `,` before it is decoded (so `%2C` stays inside a value),
    /// and the parts of every occurrence are joined, in order, without
    /// empty parts or repeats. `project=a,b&project=c` is `[a, b, c]`.
    pub(crate) fn query_list(&self, key: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let pairs = self.raw_query.as_deref().unwrap_or("").split('&');
        for (name, value) in pairs.filter_map(|pair| pair.split_once('=')) {
            if form_decode(name) != key {
                continue;
            }
            for part in value.split(',').map(form_decode) {
                if !part.is_empty() && !out.contains(&part) {
                    out.push(part);
                }
            }
        }
        out
    }

    /// Its headers.
    pub(crate) fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Whether htmx sent the request.
    pub(crate) fn is_htmx(&self) -> bool {
        session::text(&self.headers, "hx-request") == Some("true")
    }

    /// Whether a person opened `route`'s page with this request: not a
    /// form, a part of a page htmx or a script asked for, or a script's own
    /// refresh. Browsers say what a request is for (`Sec-Fetch-Dest`) on
    /// HTTPS and on this computer.
    fn opened_by_a_person(&self, route: &Route) -> bool {
        self.method == Method::GET
            && route.opens_page()
            && !self.is_htmx()
            && Use::of(self) == Use::Counted
            && session::text(&self.headers, "sec-fetch-dest").is_none_or(|dest| dest == "document")
    }

    /// Whether htmx asked for part of a page: a region to swap in. A
    /// history restore asks for the whole page (`HX-Request-Type: full`).
    pub(crate) fn wants_fragment(&self) -> bool {
        self.is_htmx() && session::text(&self.headers, "hx-request-type") == Some("partial")
    }

    /// The path and query, to come back to after logging in.
    fn here(&self) -> String {
        match &self.raw_query {
            Some(q) if !q.is_empty() => format!("{}?{q}", self.path),
            _ => self.path.clone(),
        }
    }
}

/// A path segment with `%XX` escapes decoded.
fn percent_decode(segment: &str) -> String {
    form_urlencoded::parse(format!("x={}", segment.replace('+', "%2B")).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// A query string component decoded as a form does (`+` is a space).
fn form_decode(component: &str) -> String {
    form_urlencoded::parse(format!("x={component}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

fn first<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// The signed-in admin of a page request.
pub(crate) struct Session {
    /// Who signed in: an admin token, or (from 0.5.1) a user.
    pub(crate) admin: Admin,
    /// When the session expires at the latest.
    pub(crate) expires_at: String,
    /// When the session expires if unused from now on (JD-148 REQ-10).
    pub(crate) idle_expires_at: String,
    /// The CSRF token forms carry.
    pub(crate) csrf: String,
    /// The session token itself, to end it.
    pub(crate) token: SecretString,
    /// The user's project sets and the projects the session views
    /// (JD-100 REQ-03); every project for an admin token.
    pub(crate) view: pages::view::SessionView,
    /// What the person may do (JD-148 REQ-02): an admin token's session
    /// is a global admin's.
    pub(crate) roles: store::Roles,
    /// The request's path, without its query: where the project set
    /// switch returns to.
    pub(crate) path: String,
    /// How its pages look: a user's own themes, else the server's
    /// defaults (JD-105).
    pub(crate) look: assets::Look,
    /// The projects the user pinned to the side menu; none for an admin
    /// token (JD-159 D-22).
    pub(crate) pins: pins::Pins,
}

/// On a page's reply: nothing was asked for yet, as what is typed is still
/// unfinished, so the request gets no audit row (JD-168 D-16).
#[derive(Debug, Clone, Copy)]
pub(crate) struct NothingAsked;

/// A refused or failed request: its status, its audit outcome, and the page
/// to show (an error page unless the handler gives its own).
pub(crate) struct WebError {
    status: StatusCode,
    code: &'static str,
    message: String,
    page: Option<Box<Response>>,
    /// The error page's title and link, when not the plain error page.
    shown: Option<Box<Shown>>,
    /// How the error page looks: the session's, when there is one.
    look: Option<Box<assets::Look>>,
}

/// An error page's title, and a link to where the thing can be found
/// instead.
struct Shown {
    title: &'static str,
    link: (String, String),
    /// The remembered view the link forgets (`data-reset-view`).
    reset_view: Option<String>,
}

impl WebError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            page: None,
            shown: None,
            look: None,
        }
    }

    /// Shows the error page titled `title`, with a link to `href` named
    /// `label` that forgets the remembered view `reset_view`, if any.
    pub(crate) fn with_link(
        mut self,
        title: &'static str,
        (href, label): (&str, &str),
        reset_view: Option<&str>,
    ) -> Self {
        self.shown = Some(Box::new(Shown {
            title,
            link: (href.to_owned(), label.to_owned()),
            reset_view: reset_view.map(str::to_owned),
        }));
        self
    }

    /// Shows the error page as `look` says, unless one is set already.
    pub(crate) fn looking(mut self, look: &assets::Look) -> Self {
        if self.look.is_none() {
            self.look = Some(Box::new(look.clone()));
        }
        self
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub(crate) fn from_store(error: &store::Error) -> Self {
        let (status, code) = classify(error);
        let message = if code == "internal" {
            "internal error".to_owned()
        } else {
            error.to_string()
        };
        Self::new(status, code, message)
    }

    /// The refusal for a failed command: a store error as its own, a
    /// backup the user can fix as invalid, anything else as internal.
    pub(crate) fn from_crate(error: &crate::Error) -> Self {
        match error {
            crate::Error::Store(error) => Self::from_store(error),
            crate::Error::Archived(id) => Self::from_store(&store::Error::Archived(id.clone())),
            crate::Error::Backup(inner) if inner.is_user_error() => Self::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                error.to_string(),
            ),
            other => {
                tracing::error!(error = %other, "web interface command failed");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "internal error",
                )
            }
        }
    }

    /// Shows `page` instead of the error page.
    pub(crate) fn with_page(mut self, page: Response) -> Self {
        self.page = Some(Box::new(page));
        self
    }

    /// The refusal, its own page (if it has one) changed by `change`.
    pub(crate) fn map_page(mut self, change: impl FnOnce(Response) -> Response) -> Self {
        self.page = self.page.map(|page| Box::new(change(*page)));
        self
    }

    /// The reply to a page's script: the refusal as the admin API writes
    /// one, or the page it has of its own, such as the way to sign in.
    fn into_json(self) -> Response {
        if let Some(page) = self.page {
            return *page;
        }
        let error = serde_json::json!({"code": self.code, "message": self.message});
        (self.status, axum::Json(serde_json::json!({"error": error}))).into_response()
    }

    /// The reply: the handler's own page, or the error page as the
    /// session's look, else `look`, says.
    pub(crate) fn into_response(self, look: &assets::Look) -> Response {
        if let Some(page) = self.page {
            return *page;
        }
        let look = self.look.as_deref().unwrap_or(look);
        let shown = self.shown.as_deref();
        let page = pages::ErrorPage {
            title: shown.map_or("Error", |s| s.title),
            assets: assets::urls(look),
            status: self.status.as_u16(),
            message: &self.message,
            link: shown.map(|s| (s.link.0.as_str(), s.link.1.as_str())),
            reset_view: shown.and_then(|s| s.reset_view.as_deref()),
        };
        render(self.status, &page)
    }
}

/// `template` as an HTML reply with `status`.
pub(crate) fn render(status: StatusCode, template: &impl Template) -> Response {
    match template.render() {
        Ok(html) => html_reply(status, html),
        Err(error) => {
            tracing::error!(%error, "cannot render a web interface page");
            html_reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                "<!doctype html><title>Error</title><p>internal error</p>".to_owned(),
            )
        }
    }
}

fn html_reply(status: StatusCode, html: String) -> Response {
    let mut response = (status, html).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
}

/// A `303 See Other` to `to`.
pub(crate) fn redirect(to: &str) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(value) = HeaderValue::from_str(to) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

/// Every page request. It uses no extractor that can reject a request
/// before it is checked and audited.
async fn dispatch(State(state): State<Arc<WebState>>, request: axum::extract::Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let host_ok = host_allowed(&state.allowed_hosts, &parts.headers);
    if assets::is_asset_path(path) {
        let mut response = if host_ok {
            assets::serve(path, &[&state.stylesheet, &state.manifest])
        } else {
            StatusCode::FORBIDDEN.into_response()
        };
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, state.csp.clone());
        return response;
    }
    if host_ok && (path == "/" || path == "/admin") {
        return secured(redirect("/admin/"), &state.csp);
    }
    let route = Route::of(&parts.method, path);
    let limit = route.body_limit(state.content_limit);
    let Ok(body) = axum::body::to_bytes(body, limit).await else {
        let request = WebRequest::new(&parts, &Bytes::new());
        let too_large = WebError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            format!("request bodies are limited to {limit} bytes"),
        );
        return run(state, route, request, Err(too_large)).await;
    };
    let request = WebRequest::new(&parts, &body);
    let checked = if host_ok {
        Ok(())
    } else {
        Err(WebError::forbidden("this Host is not allowed"))
    };
    run(state, route, request, checked).await
}

/// Runs the checks and the handler on the store in a blocking task, and
/// writes the audit row whatever happens.
async fn run(
    state: Arc<WebState>,
    route: Route,
    request: WebRequest,
    checked: Result<(), WebError>,
) -> Response {
    let csp = state.csp.clone();
    // A stream stays open: it runs outside the blocking handlers.
    if checked.is_ok() {
        let follow = match &route {
            Route::BoardStream => Some(board_signal::Follow::Board),
            Route::DocumentStream(id) => Some(board_signal::Follow::Document(id.clone())),
            _ => None,
        };
        if let Some(follow) = follow {
            return secured(
                board_signal::stream(state, request, route, follow).await,
                &csp,
            );
        }
    }
    if matches!(route, Route::Backup) && checked.is_ok() {
        return secured(backup(state, request).await, &csp);
    }
    if let Route::Diagram(key) = &route
        && checked.is_ok()
    {
        return diagram(state, request, key.clone()).await;
    }
    // These hash a password, so they run without the store lock held.
    if matches!(route, Route::SignIn) && checked.is_ok() {
        return secured(pages::setup::sign_in(state, request).await, &csp);
    }
    if matches!(route, Route::Setup) && checked.is_ok() {
        return secured(pages::setup::setup(state, request).await, &csp);
    }
    if checked.is_ok() {
        match route {
            Route::AccountPassword => {
                return secured(pages::users::change_password(state, request).await, &csp);
            }
            Route::UsersCreate => {
                return secured(pages::users::create(state, request).await, &csp);
            }
            Route::UserAction(name, action) if action.hashes() => {
                let reply = pages::users::reset(state, request, name, action).await;
                return secured(reply, &csp);
            }
            _ => {}
        }
    }
    let look = state.default_look();
    let fallback = look.clone();
    let task = tokio::task::spawn_blocking(move || {
        let Ok(mut store) = state.shared.store().lock() else {
            return WebError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
            .into_response(&look);
        };
        // Resolved before the action, so a rename's entry names the key it
        // renamed.
        let target = route
            .target_key()
            .or_else(|| route.form_key(&request))
            .and_then(|name| store.key_id(name).ok().flatten());
        let (who, result) = match checked {
            Err(refused) => (None, Err(refused)),
            Ok(()) => handle(&mut store, &state, &route, &request),
        };
        let outcome = match &result {
            Ok(_) => "ok",
            Err(error) => error.code,
        };
        // A star is visible to its user only (JD-83 Q-01), and every admin
        // reads the audit log, so a star or unstar that succeeds is not
        // written there. A refused request still is, naming no document
        // (JD-84 D-04, narrowed by amendment 01 D-A01). A user's project
        // sets are the same (JD-100 D-14).
        let asked = |reply: &Response| reply.extensions().get::<NothingAsked>().is_none();
        if route.audits(outcome) && result.as_ref().map_or(true, asked) {
            write_audit_on(
                &store,
                who.as_ref(),
                route.operation(),
                outcome,
                (target.as_deref(), route.audited_document().as_deref()),
            );
        }
        result.unwrap_or_else(|refused| {
            if route.answers_a_script() {
                refused.into_json()
            } else {
                refused.into_response(&look)
            }
        })
    });
    let response = match task.await {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(%error, "web interface task failed");
            WebError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
            .into_response(&fallback)
        }
    };
    secured(response, &csp)
}

/// `GET /admin/diagrams/{key}.svg`: a `PlantUML` diagram drawn on the
/// server (`Diagrams::Cli`), from the image cache, or drawn now from the
/// source a document page saved there. The command runs without the store
/// lock held, at most [`plantuml::DRAW_SLOTS`] at once. The SVG gets its
/// own strict policy, so opened on its own it runs nothing.
async fn diagram(state: Arc<WebState>, request: WebRequest, key: String) -> Response {
    let look = state.default_look();
    let operation = Route::Diagram(String::new()).operation();
    let checked = {
        let state = Arc::clone(&state);
        tokio::task::spawn_blocking(move || {
            let Ok(store) = state.shared.store().lock() else {
                return Err(Box::new(internal().into_response(&state.default_look())));
            };
            match signed_in(&store, &state, &request) {
                Ok(session) => Ok((
                    session.admin,
                    plantuml::Cache::new(&store.paths().state_dir),
                )),
                Err(refusal) => {
                    let (who, refused) = *refusal;
                    write_audit(&store, who.as_ref(), operation, refused.code);
                    Err(Box::new(refused.into_response(&state.default_look())))
                }
            }
        })
        .await
    };
    let (admin, cache) = match checked {
        Ok(Ok(found)) => found,
        Ok(Err(refused)) => return secured(*refused, &state.csp),
        Err(error) => {
            tracing::error!(%error, "web interface task failed");
            return secured(internal().into_response(&look), &state.csp);
        }
    };
    let (outcome, response) = match draw_diagram(&state, &cache, &key).await {
        Ok(svg) => ("ok", svg_response(svg)),
        Err(refused) => (refused.code, refused.into_response(&look)),
    };
    let audit = Arc::clone(&state);
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(store) = audit.shared.store().lock() {
            write_audit(&store, Some(&admin), operation, outcome);
        }
    })
    .await;
    let mut response = secured(response, &state.csp);
    if response.status() == StatusCode::OK {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        );
    }
    response
}

/// The cached drawing of `key`, or a new one from its saved source.
async fn draw_diagram(
    state: &WebState,
    cache: &plantuml::Cache,
    key: &str,
) -> Result<Vec<u8>, WebError> {
    let not_found = || WebError::new(StatusCode::NOT_FOUND, "not_found", "no such diagram");
    let plantuml::Diagrams::Cli(cli) = &state.options.diagrams else {
        return Err(not_found());
    };
    if let Some(svg) = cache.svg(key) {
        return Ok(svg);
    }
    let source = cache.source(key).ok_or_else(not_found)?;
    let _slot = state
        .diagram_slots
        .acquire()
        .await
        .map_err(|_| internal())?;
    // Another request may have drawn it while this one waited.
    if let Some(svg) = cache.svg(key) {
        return Ok(svg);
    }
    match plantuml::draw(cli, cache, &source, state.options.diagram_timeout).await {
        Ok(svg) => {
            if let Err(error) = cache.save_svg(key, &svg) {
                tracing::warn!(%error, key, "cannot cache a PlantUML drawing");
            }
            Ok(svg)
        }
        Err(error) => {
            tracing::warn!(%error, key, "cannot draw a PlantUML diagram");
            Err(WebError::new(
                StatusCode::BAD_GATEWAY,
                "bad_gateway",
                "the diagram could not be drawn",
            ))
        }
    }
}

/// An SVG drawing with its own policy: no scripts, no requests, sandboxed.
fn svg_response(svg: Vec<u8>) -> Response {
    let mut response = svg.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    response
}

fn internal() -> WebError {
    WebError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error",
    )
}

/// `POST /admin/maintenance/backup`: the admin API's backup download
/// (`backup_download`), so the archive is compressed without holding the
/// store and other requests are answered meanwhile; saved as a file.
async fn backup(state: Arc<WebState>, request: WebRequest) -> Response {
    let look = state.default_look();
    let operation = Route::Backup.operation();
    let task = tokio::task::spawn_blocking(move || {
        crate::mcp::backup_download(
            &state.shared,
            |store| {
                signed_in(store, &state, &request)
                    .and_then(|session| {
                        checked_route(store, &session, &Route::Backup, &request)
                            .map(|()| session.admin.clone())
                            .map_err(|refused| Box::new((Some(session.admin), refused)))
                    })
                    .map_err(|refusal| {
                        let (who, refused) = *refusal;
                        write_audit(store, who.as_ref(), operation, refused.code);
                        Box::new(refused.into_response(&state.default_look()))
                    })
            },
            |error| {
                let refused = WebError::from_crate(error);
                (refused.code, refused.into_response(&state.default_look()))
            },
            |store, admin, outcome| write_audit(store, Some(admin), operation, outcome),
            || {},
        )
    });
    let mut response = task.await.unwrap_or_else(|error| {
        tracing::error!(%error, "web interface backup task failed");
        WebError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
        .into_response(&look)
    });
    if response.status() == StatusCode::OK {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"joedocs-backup.tgz\""),
        );
    }
    response
}

/// Checks the session and, for a `POST`, the same-origin rule and the CSRF
/// token, then runs the page. Returns who made the request, when known.
fn handle(
    store: &mut Store,
    state: &WebState,
    route: &Route,
    request: &WebRequest,
) -> (Option<Admin>, Result<Response, WebError>) {
    match route.access() {
        Access::Public => (None, pages::public(state, route, request)),
        Access::Login => pages::login::submit(store, state, request),
        Access::Setup => pages::setup::page(store, state, request),
        Access::Session => match signed_in(store, state, request) {
            Ok(session) => (
                Some(session.admin.clone()),
                checked_route(store, &session, route, request)
                    .and_then(|()| pages::page(store, state, route, request, &session))
                    .map(|page| {
                        if request.opened_by_a_person(route) {
                            session.pins.kept_up(page, &request.headers, &store.now())
                        } else {
                            page
                        }
                    })
                    .map_err(|refused| refused.looking(&session.look)),
            ),
            Err(refusal) => {
                let (who, refused) = *refusal;
                (who, Err(refused))
            }
        },
    }
}

/// The refusal of a role (JD-148 D-08): `403 role_required`, naming the
/// role needed and, when it is a project's, the project.
pub(crate) fn role_required(capability: Capability, project: Option<&str>) -> WebError {
    WebError::from_store(&store::Error::role_required(capability, project))
}

/// Checks what `route` needs of `session`'s person (JD-148 REQ-02): a
/// hidden project's pages answer as missing ones do, then the route's
/// capability is checked, before the page runs.
pub(crate) fn checked_route(
    store: &Store,
    session: &Session,
    route: &Route,
    request: &WebRequest,
) -> Result<(), WebError> {
    hidden(store, session, route)?;
    let stored = |e: store::Error| WebError::from_store(&e);
    let (project, capability) = match route.need() {
        Need::Nothing => return Ok(()),
        Need::Access if session.roles.has_access() => return Ok(()),
        Need::Access => return Err(role_required(Capability::Read, None)),
        Need::Anywhere(capability) => {
            return if session.roles.allows_anywhere(capability) {
                Ok(())
            } else {
                Err(role_required(capability, None))
            };
        }
        Need::OnDocument(capability) => {
            let id = route.document_id().unwrap_or_default();
            (store.document_project(id).map_err(stored)?, capability)
        }
        Need::OnProject(capability) => {
            let name = route.project_name().unwrap_or_default();
            (store.project_name(name).map_err(stored)?, capability)
        }
        Need::OnFormProject(capability) => {
            let named = request.form("project").map(str::trim).unwrap_or_default();
            let project = store.project_name(named).map_err(stored)?;
            if project.as_deref().is_some_and(|p| !session.view.sees(p)) {
                return Err(stored(store::Error::ProjectNotFound(named.to_owned())));
            }
            (project, capability)
        }
    };
    match project {
        Some(project) if !session.roles.allows(&project, capability) => {
            Err(role_required(capability, Some(&project)))
        }
        _ => Ok(()),
    }
}

/// Refuses a route on a hidden project's document or page (JD-148 REQ-03,
/// D-04) with the reply a missing one gets: `404`, saying nothing more.
fn hidden(store: &Store, session: &Session, route: &Route) -> Result<(), WebError> {
    if !session.view.hides_some() {
        return Ok(());
    }
    let refused = |error: store::Error| Err(WebError::from_store(&error));
    if let Some(id) = route.document_id() {
        let project = store
            .document_project(id)
            .map_err(|e| WebError::from_store(&e))?;
        if project.is_some_and(|p| !session.view.sees(&p)) {
            return refused(store::Error::NotFound(id.to_owned()));
        }
    }
    if let Some(name) = route.project_name() {
        let project = store
            .project_name(name)
            .map_err(|e| WebError::from_store(&e))?;
        if project.is_some_and(|p| !session.view.sees(&p)) {
            return refused(store::Error::ProjectNotFound(name.to_owned()));
        }
    }
    Ok(())
}

/// The session of a request for a signed-in page and, for a `POST`, the
/// same-origin rule and the CSRF token. A refusal says who asked, when
/// the session was valid.
fn signed_in(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
) -> Result<Session, Box<(Option<Admin>, WebError)>> {
    let session = open_session(store, state, request, Use::of(request))
        .map_err(|refused| Box::new((None, refused)))?;
    if request.method == Method::POST {
        let who = Some(session.admin.clone());
        // A refusal of a valid session's form shows in that session's look.
        if !session::same_origin(&request.headers, &state.allowed_origins) {
            return Err(Box::new((
                who,
                WebError::forbidden(
                    "this form was not sent from this site; reload the page and try again",
                )
                .looking(&session.look),
            )));
        }
        if !session::csrf_matches(&session.token, request.form("csrf")) {
            return Err(Box::new((
                who,
                WebError::forbidden("this form has expired; reload the page and try again")
                    .looking(&session.look),
            )));
        }
    }
    Ok(session)
}

/// Whether checking a session counts as its use, for the idle limit
/// (JD-148 D-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// A request the person made: a page, a form, a preview, a suggestion.
    Counted,
    /// A request no one made: a live stream's opening and its checks that
    /// the session still holds, and a page script's automatic refresh.
    NotCounted,
}

/// The header a page script sends on a request it makes without the
/// person acting (JD-148 AMD01-REQ-03), with the value `auto`.
pub(crate) const REFRESH_HEADER: &str = "x-joedocs-refresh";

impl Use {
    /// How a page request counts: not at all when a script marks it as
    /// automatic (the Board's refetch after a live change, a document
    /// page's reload). The header can only make a request not count, so it
    /// needs no protection.
    fn of(request: &WebRequest) -> Self {
        let automatic = request
            .headers
            .get(REFRESH_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("auto"));
        if automatic {
            Self::NotCounted
        } else {
            Self::Counted
        }
    }
}

/// The request's web session, or a refusal that sends the browser to the
/// login page (and back here afterwards, for a page). `counted` says whether
/// the check counts as the session's use.
fn open_session(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    counted: Use,
) -> Result<Session, WebError> {
    let cookie = session::session_cookie(&request.headers);
    let checked = cookie
        .as_ref()
        .ok_or_else(|| store::Error::AdminRefused(AdminRefusal::NoSession))
        .and_then(|token| {
            if secrecy::ExposeSecret::expose_secret(token)
                .starts_with(crate::auth::USER_WEB_SESSION_PREFIX)
            {
                let checked = match counted {
                    Use::Counted => store.user_web_session(token),
                    Use::NotCounted => store.user_web_session_held(token),
                };
                return checked.map(|s| (Admin::User(s.user), s.expires_at, s.idle_expires_at));
            }
            if !state.token_login {
                return Err(store::Error::AdminRefused(AdminRefusal::NoSession));
            }
            let checked = match counted {
                Use::Counted => store.web_session(token),
                Use::NotCounted => store.web_session_held(token),
            };
            checked.map(|web| (Admin::Token(web.admin), web.expires_at, web.idle_expires_at))
        });
    match (checked, cookie) {
        (Ok((admin, expires_at, idle_expires_at)), Some(token)) => {
            let roles = store
                .roles(&admin)
                .map_err(|error| WebError::from_store(&error))?;
            let pins = match &admin {
                Admin::User(user) => pins::Pins::of_user(
                    store,
                    &request.headers,
                    &user.id,
                    state.options.pinned_projects,
                )
                .map_err(|error| WebError::from_store(&error))?,
                Admin::Token(_) => pins::Pins::default(),
            };
            let (view, look) = match &admin {
                Admin::User(user) => (
                    pages::view::SessionView::of_user(store, &user.id, &roles)
                        .map_err(|error| WebError::from_store(&error))?,
                    state.look(
                        state.options.themes.slots(
                            &store
                                .themes(&user.id)
                                .map_err(|error| WebError::from_store(&error))?,
                        ),
                    ),
                ),
                Admin::Token(_) => (pages::view::SessionView::all(), state.default_look()),
            };
            Ok(Session {
                csrf: session::csrf_token(&token),
                admin,
                expires_at,
                idle_expires_at,
                token,
                view,
                roles,
                path: request.path.clone(),
                look,
                pins,
            })
        }
        (Err(error), cookie) => {
            let next = if request.method == Method::GET {
                request.here()
            } else {
                "/admin/".to_owned()
            };
            let mut to = "/admin/login?next=".to_owned();
            to.extend(form_urlencoded::byte_serialize(next.as_bytes()));
            let mut page = if request.is_htmx() {
                let mut page = StatusCode::OK.into_response();
                if let Ok(value) = HeaderValue::from_str(&to) {
                    page.headers_mut().insert("hx-redirect", value);
                }
                page
            } else {
                redirect(&to)
            };
            if cookie.is_some() {
                for clear in session::clear_cookies() {
                    page.headers_mut()
                        .append(header::SET_COOKIE, HeaderValue::from_static(clear));
                }
            }
            Err(WebError::from_store(&error).with_page(page))
        }
        (Ok(_), None) => Err(WebError::from_store(&store::Error::AdminRefused(
            AdminRefusal::NoSession,
        ))),
    }
}

/// Adds the headers every reply carries. A page that set its own policy
/// (one that loads Pele) keeps it.
///
/// The referrer policy is `same-origin`, not `no-referrer`: other sites
/// still get no referrer, but under `no-referrer` browsers send
/// `Origin: null` on the interface's own form posts, which the same-origin
/// check must refuse.
fn secured(mut response: Response, csp: &HeaderValue) -> Response {
    let headers = response.headers_mut();
    if !headers.contains_key(header::CONTENT_SECURITY_POLICY) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp.clone());
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Writes the audit row for a page request.
fn write_audit(store: &Store, who: Option<&Admin>, tool: &str, outcome: &str) {
    write_audit_on(store, who, tool, outcome, (None, None));
}

/// Writes the audit row for a page request that acted on the API key with
/// ID `target_key_id`, or on `document_id`.
fn write_audit_on(
    store: &Store,
    who: Option<&Admin>,
    tool: &str,
    outcome: &str,
    (target_key_id, document_id): (Option<&str>, Option<&str>),
) {
    if let Err(error) = store.audit_admin(who, CLIENT, tool, outcome, target_key_id, document_id) {
        tracing::error!(%error, "cannot write the web interface audit entry");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_names_the_plantuml_origin_only_when_set() {
        let plain = content_security_policy("");
        assert!(plain.contains("img-src 'self' data:;"), "{plain}");
        let with = content_security_policy("https://www.plantuml.com/plantuml");
        assert!(
            with.contains("img-src 'self' data: https://www.plantuml.com;"),
            "{with}"
        );
        assert_eq!(
            plantuml_origin("http://localhost:8080"),
            Some("http://localhost:8080")
        );
        assert_eq!(plantuml_origin("nonsense"), None);
    }

    #[test]
    fn only_content_routes_read_past_the_form_limit() {
        let content = 4 * 1024 * 1024 + BODY_LIMIT;
        for (method, path) in [
            (Method::POST, "/admin/front-matter"),
            (Method::POST, "/admin/projects/p/front-matter"),
            (Method::POST, "/admin/documents/JD-1/comments"),
            (Method::POST, "/admin/login"),
            (Method::GET, "/admin/"),
        ] {
            let route = Route::of(&method, path);
            assert_eq!(route.body_limit(content), BODY_LIMIT, "{path}");
        }
        let preview = Route::of(&Method::POST, "/admin/preview");
        assert_eq!(preview, Route::Preview);
        assert_eq!(preview.body_limit(content), content);
        // Never under the form limit, whatever the configuration.
        assert_eq!(preview.body_limit(10), BODY_LIMIT);
        assert_eq!(preview.operation(), "admin:web.preview");
        assert!(preview.audited_only_when_refused());
        assert_eq!(Route::of(&Method::GET, "/admin/preview"), Route::Unknown);
    }

    #[test]
    fn routes_and_their_audit_tools() {
        assert_eq!(Route::of(&Method::GET, "/admin/login"), Route::LoginPage);
        assert_eq!(Route::of(&Method::POST, "/admin/login"), Route::Login);
        assert_eq!(Route::of(&Method::POST, "/admin/logout"), Route::Logout);
        assert_eq!(Route::of(&Method::GET, "/admin/logout"), Route::Unknown);
        assert_eq!(Route::of(&Method::GET, "/admin/"), Route::Home);
        assert_eq!(Route::Home.operation(), "admin:status");
        assert_eq!(Route::Unknown.operation(), "admin:web.unknown");
    }
}
