//! The pages: one module per workspace, each with its handlers and the
//! Askama structs of its templates.

mod answer_cards;
mod answering;
mod answers;
mod approvals;
mod archive;
mod attention;
mod audit;
mod board;
mod comments;
mod document;
mod documents;
mod editing;
mod filters;
mod front_matter;
mod history;
mod keys;
pub(crate) mod login;
pub(crate) mod maintenance;
mod overview;
mod project_keys;
mod project_roles;
mod projects;
mod search;
pub(crate) mod setup;
mod skills;
mod text_filters;
mod upload;
mod user;
pub(crate) mod users;
pub(crate) mod view;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::assets::Urls;
use super::pins::Pins;
use super::{ApprovalsRoute, Route, Session, WebError, WebRequest, WebState};
use crate::store::{Admin, Store};

/// The error page.
#[derive(Template)]
#[template(path = "error.html")]
pub(crate) struct ErrorPage<'a> {
    pub(crate) title: &'a str,
    pub(crate) assets: Urls,
    pub(crate) status: u16,
    pub(crate) message: &'a str,
    /// A link to where the thing can be found instead.
    pub(crate) link: Option<(&'a str, &'a str)>,
    /// The remembered view the link forgets (`data-reset-view`), e.g.
    /// `board`.
    pub(crate) reset_view: Option<&'a str>,
}

/// A workspace in the navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Overview,
    Board,
    Documents,
    Projects,
    Keys,
    Users,
    Skills,
    Audit,
    Archive,
    Maintenance,
    /// The Search page, reached from the search box, not the navigation.
    Search,
    /// The signed-in user's own page, reached from the session menu.
    Account,
}

impl Section {
    const ALL: [Self; 10] = [
        Self::Overview,
        Self::Board,
        Self::Documents,
        Self::Projects,
        Self::Keys,
        Self::Users,
        Self::Skills,
        Self::Audit,
        Self::Archive,
        Self::Maintenance,
    ];

    pub(crate) fn href(self) -> &'static str {
        match self {
            Self::Overview => "/admin/",
            Self::Board => "/admin/board",
            Self::Documents => "/admin/documents",
            Self::Projects => "/admin/projects",
            Self::Keys => "/admin/keys",
            Self::Users => "/admin/users",
            Self::Account => "/admin/account",
            Self::Skills => "/admin/skills",
            Self::Audit => "/admin/audit",
            Self::Archive => "/admin/archive",
            Self::Maintenance => "/admin/maintenance",
            Self::Search => "/admin/search",
        }
    }

    /// Whether only a global admin may use the page (JD-148 REQ-04), so
    /// the menu offers it to them alone.
    fn for_server_admin(self) -> bool {
        matches!(
            self,
            Self::Keys | Self::Users | Self::Audit | Self::Maintenance
        )
    }

    /// Whether the menu offers the page to a person with `roles`.
    fn offered_to(self, roles: &crate::store::Roles) -> bool {
        match self {
            Self::Skills => roles.has_access(),
            _ => !self.for_server_admin() || roles.is_global_admin(),
        }
    }

    /// The view a page remembers in the browser, when it does: the
    /// script points the menu link at it (JD-65 D-01, D-02).
    fn remembers(self) -> Option<&'static str> {
        match self {
            Self::Board => Some("board"),
            Self::Documents => Some("documents"),
            _ => None,
        }
    }

    /// The menu item's icon in the sprite (`#icon-<name>`, JD-103); the
    /// pages outside the menu have none.
    fn icon(self) -> Option<&'static str> {
        match self {
            Self::Overview => Some("overview"),
            Self::Board => Some("board"),
            Self::Documents => Some("documents"),
            Self::Projects => Some("projects"),
            Self::Keys => Some("api_keys"),
            Self::Users => Some("users"),
            Self::Skills => Some("skills"),
            Self::Audit => Some("audit"),
            Self::Archive => Some("archive"),
            Self::Maintenance => Some("maintenance"),
            Self::Search | Self::Account => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Board => "Board",
            Self::Documents => "Documents",
            Self::Projects => "Projects",
            Self::Keys => "API keys",
            Self::Users => "Users",
            Self::Account => "Your account",
            Self::Skills => "Skills",
            Self::Audit => "Audit",
            Self::Archive => "Archive",
            Self::Maintenance => "Maintenance",
            Self::Search => "Search",
        }
    }
}

/// The icons of the menu's items, in order (for the sprite's test).
#[cfg(test)]
pub(crate) fn menu_icons() -> Vec<&'static str> {
    Section::ALL.iter().filter_map(|s| s.icon()).collect()
}

/// One navigation link.
pub(crate) struct NavItem {
    pub(crate) href: &'static str,
    pub(crate) label: &'static str,
    /// Its icon in the sprite (`#icon-<name>`).
    pub(crate) icon: Option<&'static str>,
    pub(crate) current: bool,
    /// The remembered view the link leads back to (`data-remember`).
    pub(crate) remember: Option<&'static str>,
    /// The Documents link of a session with stars (`data-stars`): only then
    /// does the remembered view keep "Only starred" (JD-84 amendment 01).
    pub(crate) stars: bool,
    /// Its element ID, when a reply may replace it: Projects, with the
    /// pins under it (JD-159).
    pub(crate) id: Option<&'static str>,
    /// The user's pinned projects, under Projects.
    pub(crate) pins: Vec<NavPin>,
}

/// A pinned project in the menu, under Projects (JD-159 REQ-01).
pub(crate) struct NavPin {
    pub(crate) name: String,
    pub(crate) key: String,
    pub(crate) title: String,
    /// Whether the page is this project's, or one under it.
    pub(crate) current: bool,
}

impl NavItem {
    /// `section`'s item for `session`, with `current` the page's section
    /// and `path` its address, and `pins` the user's pinned projects.
    pub(crate) fn of(
        section: Section,
        session: &Session,
        current: Section,
        path: &str,
        pins: &Pins,
    ) -> Self {
        let pins: Vec<NavPin> = if section == Section::Projects {
            pins.drawn(&session.view)
                .map(|pin| {
                    let page = format!("{}/{}", section.href(), pin.name);
                    let under = path.strip_prefix(&page);
                    NavPin {
                        current: current == section
                            && under.is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
                        name: pin.name.clone(),
                        key: pin.key.clone(),
                        title: pin.title.clone(),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            href: section.href(),
            label: section.label(),
            icon: section.icon(),
            // An open pinned project is the current page, not Projects.
            current: section == current && !pins.iter().any(|pin| pin.current),
            remember: section.remembers(),
            stars: matches!(section, Section::Documents | Section::Board)
                && session.admin.user().is_some(),
            id: (section == Section::Projects).then_some("nav-projects"),
            pins,
        }
    }
}

/// One choice in the username menu's project set switch.
pub(crate) struct SetChoice<'a> {
    /// What the form sends: the set's ID, or `all`.
    pub(crate) value: &'a str,
    pub(crate) name: &'a str,
    pub(crate) checked: bool,
}

/// What the layout around every signed-in page shows: the username menu,
/// the search box and the navigation.
pub(crate) struct Chrome<'a> {
    pub(crate) admin: &'a str,
    pub(crate) expires_at: &'a str,
    /// When the session ends if unused from now on (JD-148 REQ-10).
    pub(crate) idle_expires_at: &'a str,
    pub(crate) csrf: &'a str,
    pub(crate) query: &'a str,
    /// Where the browser keeps this login's earlier searches (JD-164
    /// AMD01-D-09), on both search boxes, for `app.js`.
    pub(crate) searches_key: String,
    pub(crate) nav: Vec<NavItem>,
    /// The menu icons' sprite, once at the start of the page (JD-103).
    pub(crate) sprite: &'static str,
    /// The current section's menu icon, which the ten menu pages put
    /// before their title (JD-108 REQ-05); pages under a section leave it
    /// out.
    pub(crate) section_icon: Option<&'static str>,
    /// The name beside the username (JD-100 REQ-06): the active set's, or
    /// All Projects for a user with sets; none without sets.
    pub(crate) set_name: Option<&'a str>,
    /// The switch's choices, All Projects first; empty without sets.
    pub(crate) sets: Vec<SetChoice<'a>>,
    /// The page's path, for the switch to return to.
    /// The page's set token (D-06) for scripts, on `<main>`; none for an
    /// admin token's session (JD-100 REQ-09).
    pub(crate) set_token: Option<String>,
    pub(crate) path: &'a str,
    /// The editor draft a successful save is done with (JD-141
    /// AMD01-D-02): its key, on `<main>`, for `app.js` to remove.
    pub(crate) draft_done: Option<String>,
    /// The send ID of the save (AMD03-D-04): `app.js` removes the draft
    /// only when the draft holds it.
    pub(crate) draft_sent: Option<String>,
    /// Whether the person is a global admin, who alone is offered the
    /// server's pages (JD-148 REQ-04): Users, API keys, Audit, Maintenance
    /// and the server's key file.
    pub(crate) server_admin: bool,
}

/// The key `session`'s earlier searches are kept under in the browser
/// (JD-164 AMD01-D-09): `joedocs-searches:v1:user:<name>:<project set>`,
/// with the active set's ID, or `all` without one, and `token:<name>` for an
/// admin token, which may have a user's name (AMD02-D-09). So neither
/// another login in a shared browser nor a set chosen to hide other projects
/// brings them up; signing out removes them all.
fn searches_key(session: &Session) -> String {
    let set = session.view.active().map_or(view::ALL_TOKEN, |set| &set.id);
    let kind = match session.admin {
        Admin::Token(_) => "token",
        Admin::User(_) => "user",
    };
    format!("joedocs-searches:v1:{kind}:{}:{set}", session.admin.name())
}

impl<'a> Chrome<'a> {
    /// The layout for `session`, with `section` marked as the current page.
    pub(crate) fn new(session: &'a Session, section: Section, query: &'a str) -> Self {
        let view = &session.view;
        let active = view.active().map(|set| set.id.as_str());
        let sets = if view.sets().is_empty() {
            Vec::new()
        } else {
            std::iter::once(SetChoice {
                value: view::ALL_TOKEN,
                name: crate::store::ALL_PROJECTS,
                checked: active.is_none(),
            })
            .chain(view.sets().iter().map(|set| SetChoice {
                value: &set.id,
                name: &set.name,
                checked: active == Some(set.id.as_str()),
            }))
            .collect()
        };
        let set_name = sets.iter().find(|c| c.checked).map(|c| c.name);
        Self {
            admin: session.admin.name(),
            expires_at: &session.expires_at,
            idle_expires_at: &session.idle_expires_at,
            csrf: &session.csrf,
            query,
            searches_key: searches_key(session),
            set_name,
            sets,
            path: &session.path,
            set_token: view::page_token(session),
            draft_done: None,
            draft_sent: None,
            sprite: crate::web::icons::sprite(),
            section_icon: section.icon(),
            server_admin: session.roles.is_global_admin(),
            nav: Section::ALL
                .iter()
                .filter(|s| s.offered_to(&session.roles))
                .map(|s| NavItem::of(*s, session, section, &session.path, &session.pins))
                .collect(),
        }
    }
}

impl Chrome<'_> {
    /// The layout, telling the browser the draft `key` is done with: the
    /// page a successful save lands on (JD-141 AMD01-D-02), with `sent`,
    /// the save's send ID its address names, when it is one (AMD03-D-04).
    pub(crate) fn draft_done(mut self, key: Option<String>, sent: Option<&str>) -> Self {
        self.draft_done = key;
        self.draft_sent = editing::send_id(sent).map(str::to_owned);
        self
    }
}

/// `path` with the query `pairs` that have a non-empty value, in order.
pub(crate) fn link(path: &str, pairs: &[(&str, Option<&str>)]) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            query.append_pair(key, value);
        }
    }
    let query = query.finish();
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

/// The signed-in admin as the author of a change: the admin token's or the
/// user's name, from the web interface.
pub(crate) fn actor(session: &Session) -> crate::store::Actor {
    crate::store::Actor::new(session.admin.name(), super::CLIENT)
}

/// The live comment counts of `docs`, for 💬 beside their IDs (JD-138
/// D-11): one query per 500 documents.
pub(crate) fn comment_counts(
    store: &Store,
    docs: &[crate::store::DocumentInfo],
) -> Result<std::collections::HashMap<String, u64>, WebError> {
    let ids: Vec<String> = docs.iter().map(|d| d.id.clone()).collect();
    store
        .comment_counts(&ids)
        .map_err(|e| WebError::from_store(&e))
}

/// The refusal for a store error, shown with a link back to `href`.
pub(crate) fn refused_with_link(error: &crate::store::Error, href: &str, label: &str) -> WebError {
    WebError::from_store(error).with_link("Refused", (href, label), None)
}

/// A route anyone may use.
pub(crate) fn public(
    state: &WebState,
    route: &Route,
    request: &WebRequest,
) -> Result<Response, WebError> {
    match route {
        Route::LoginPage => Ok(login::form(state, request, StatusCode::OK, None)),
        _ => Err(WebError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such page",
        )),
    }
}

/// A route whose page hosts the editor (JD-141), with the policy its
/// preview's diagrams need (REQ-05); a refused form shows the page again.
fn editor_page(
    store: &mut Store,
    state: &WebState,
    route: &Route,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let result = match route {
        Route::CommentNew(id) => comments::new_page(store, request, session, id),
        Route::CommentEditPage(id, n) => comments::edit_page(store, session, id, *n),
        Route::CommentAdd(id) => comments::add(store, request, session, id),
        Route::CommentEdit(id, n) => comments::edit(store, request, session, id, *n),
        Route::AttentionPage(id) => attention::open(store, session, id),
        Route::AttentionResolve(id) => attention::resolve(store, request, session, id),
        Route::Approvals(id, route) => approvals::page(store, state, request, session, id, *route),
        Route::Preview => editing::preview(store, state, request, session),
        Route::DocumentNew => editing::new_page(store, state, request, session),
        Route::DocumentCreate => editing::create(store, state, request, session),
        Route::Upload => upload::document(store, state, request, session),
        Route::FileUpload(id) => upload::file(store, state, request, session, id),
        Route::FileNew(id) => editing::new_file_page(store, state, session, id),
        Route::FileCreate(id) => editing::create_file(store, state, request, session, id),
        Route::DocumentEditPage(id) => editing::edit_page(store, state, request, session, id),
        Route::DocumentEdit(id) => editing::edit(store, state, request, session, id),
        Route::ProjectFileEditPage(name) => {
            editing::project_file_page(store, state, request, session, name)
        }
        Route::ProjectFileWrite(name) => {
            editing::project_file(store, state, request, session, name)
        }
        _ => Err(WebError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such page",
        )),
    };
    if matches!(route, Route::Preview) {
        result
    } else {
        editing::with_editor_policy(result, state)
    }
}

/// A route for a signed-in admin.
pub(crate) fn page(
    store: &mut Store,
    state: &WebState,
    route: &Route,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    match route {
        Route::CommentNew(_)
        | Route::CommentEditPage(..)
        | Route::CommentAdd(_)
        | Route::CommentEdit(..)
        | Route::AttentionPage(_)
        | Route::AttentionResolve(_)
        | Route::Approvals(
            _,
            ApprovalsRoute::Page | ApprovalsRoute::Approve | ApprovalsRoute::Feedback,
        )
        | Route::Preview
        | Route::DocumentNew
        | Route::Upload
        | Route::FileUpload(_)
        | Route::FileNew(_)
        | Route::FileCreate(_)
        | Route::DocumentCreate
        | Route::DocumentEditPage(_)
        | Route::DocumentEdit(_)
        | Route::ProjectFileEditPage(_)
        | Route::ProjectFileWrite(_) => editor_page(store, state, route, request, session),
        Route::Logout => Ok(login::logout(store, session)),
        Route::Home => overview::page(store, state, session),
        Route::Board => board::page(store, state, request, session),
        Route::BoardPreview(id) => board::preview(store, state, request, session, id),
        Route::DocumentsList => documents::list(store, state, request, session),
        Route::Document(id) => document::view(store, state, request, session, id),
        Route::History(id) => history::history(store, state, request, session, id),
        Route::Diff(id) => history::diff(store, request, session, id),
        Route::Download(id) => document::download(store, request, id),
        Route::Print(id) => document::print(store, state, request, session, id),
        Route::Search => search::page(store, request, session),
        Route::SearchSuggest => search::suggest(store, request, session),
        Route::ProjectsList => projects::list(store, request, session),
        Route::ProjectsAdd => projects::add(store, request, session),
        Route::Project(name) => projects::project(store, state, request, session, name),
        Route::ProjectHistory(name) => projects::history(store, session, name),
        Route::ProjectDiff(name) => projects::diff(store, request, session, name),
        Route::ProjectPin(name) => projects::pin(store, request, session, name),
        Route::ProjectTitle(name) => projects::title(store, state, request, session, name),
        Route::ProjectFields(name) => projects::fields(store, state, request, session, name),
        Route::AgentsReviewed(name) => projects::reviewed(store, request, session, name),
        Route::ProjectFrontMatter(name) => {
            projects::front_matter(store, state, request, session, name)
        }
        Route::ProjectKeyRename(name) => projects::rename_key(store, state, request, session, name),
        Route::ProjectKeyFix(name) => projects::fix_keys(store, state, request, session, name),
        Route::ProjectKeyGrant(name) => project_keys::grant(store, request, name),
        Route::ProjectKeyUngrant(name) => project_keys::ungrant(store, request, name),
        Route::FrontMatter => front_matter::page(store, request, session),
        Route::FrontMatterWrite => front_matter::write(store, request, session),
        Route::KeysList => keys::list(store, request, session),
        Route::KeysCreate => keys::create(store, request, session),
        Route::KeysGrant(name) => keys::grant(store, request, session, name),
        Route::KeysUngrant(name) => keys::ungrant(store, request, session, name),
        Route::KeysRotate(name) => keys::rotate(store, session, name),
        Route::KeysRevoke(name) => keys::revoke(store, session, name),
        Route::KeysReactivate(name) => keys::reactivate(store, session, name),
        Route::Key(name) => keys::key(store, request, session, name),
        Route::KeysRename(name) => keys::rename(store, request, session, name),
        Route::Skills => Ok(skills::list(state, session)),
        Route::Skill(name) => skills::skill(state, session, name),
        Route::Audit => audit::page(store, request, session),
        Route::ArchiveList => archive::list(store, request, session),
        Route::ArchiveRestore(id) => archive::restore(store, session, id),
        Route::DocumentConvert(id) => document::convert(store, session, id),
        Route::Star(id) => document::star(store, request, session, id),
        Route::DocumentArchive(id) => document::archive(store, request, session, id),
        Route::DocumentStatus(id) => document::change_status(store, request, session, id),
        Route::FileMove(id) => document::move_file(store, request, session, id),
        Route::FileRestore(id) => document::restore_file(store, request, session, id),
        Route::DocumentRevert(id) => editing::revert(store, request, session, id),
        Route::Maintenance => maintenance::page(store, session),
        Route::Account => users::account(store, state, request, session),
        Route::ProjectSetSwitch => users::switch_project_set(store, request, session),
        Route::AccountTheme => users::save_theme(store, state, request, session),
        Route::SetCreate => users::save_project_set(store, state, request, session, None),
        Route::SetUpdate(id) => users::save_project_set(store, state, request, session, Some(id)),
        Route::SetDelete(id) => users::delete_project_set(store, state, session, id),
        Route::DeviceRevoke(name) => users::revoke_device(store, session, name),
        Route::UsersList => users::users(store, request, session),
        Route::UserAction(name, action) => users::act(store, session, name, *action),
        Route::UserRole(name) => users::set_role(store, request, session, name),
        Route::User(name) => user::page(store, request, session, name),
        Route::UserEmail(name) => user::set_email(store, request, session, name),
        Route::UserProjectRole(name) => user::set_project_role(store, request, session, name),
        Route::ProjectRole(name) => project_roles::set(store, request, session, name),
        Route::Check => maintenance::check(store, state, session),
        Route::Reindex => maintenance::reindex(store, session),
        _ => said_page(store, state, route, request, session),
    }
}

/// A route of what people say of a document: its comments, the approvals
/// of it and the answers to its questions.
fn said_page(
    store: &mut Store,
    state: &WebState,
    route: &Route,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    match route {
        Route::Comments(id) => comments::list(store, state, request, session, id),
        Route::Approvals(id, route) => approvals::page(store, state, request, session, id, *route),
        Route::Answers(id, route) => answers::page(store, state, request, session, id, *route),
        Route::CommentRemove(id, n) => comments::remove(store, request, session, id, *n),
        Route::CommentRestore(id, n) => comments::restore(store, session, id, *n),
        _ => Err(WebError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such page",
        )),
    }
}
