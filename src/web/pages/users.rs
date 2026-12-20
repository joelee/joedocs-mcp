//! The Account and Users pages (0.5.1): a signed-in user changes their
//! password and revokes their devices, and manages other users with the
//! `joedocs user` commands. An admin token's session gets `403
//! user_required` on both pages.
//!
//! Changing a password, creating a user and resetting one hash a password,
//! so those posts run in three phases outside the dispatcher's store lock
//! (JD-36 C-04), checking the session and CSRF token under the lock before
//! and after the hash.

use std::sync::Arc;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use secrecy::{ExposeSecret as _, SecretString};

use super::super::assets::{self, Urls};
use super::super::{
    Session, WebError, WebRequest, WebState, redirect, render, signed_in, write_audit,
};
use super::filters::{self, Choice};
use super::{Chrome, Section, link};
use crate::auth::OsRandom;
use crate::db::UserRow;
use crate::password;
use crate::store::{
    ALL_PROJECTS, Admin, AdminRefusal, Error, GlobalRole, ProjectRow, SelfChange, Store, UserState,
};
use crate::web::themes::palette::Mode;

/// One device on the Account page.
pub(crate) struct DeviceLine {
    pub(crate) name: String,
    /// The name, percent-encoded for the revoke form's path.
    pub(crate) path: String,
    pub(crate) created: String,
    pub(crate) last_used: Option<String>,
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    user: &'a str,
    enrolled: Option<String>,
    devices: Vec<DeviceLine>,
    device_days: u32,
    notice: Option<String>,
    /// A refused password change, shown in its dialog.
    error: Option<String>,
    /// A refusal with no dialog of its own, shown at the top of the tab.
    page_error: Option<String>,
    /// The Security tab (`?tab=security`).
    security: bool,
    /// The Appearance tab (`?tab=appearance`, JD-105).
    appearance: bool,
    /// The Appearance tab's choices: "Server default (<title>)", then the
    /// themes of each mode.
    light_themes: Vec<ThemeOption>,
    dark_themes: Vec<ThemeOption>,
    /// The server's default theme of each mode, which "Server default"
    /// applies when the page script shows a choice at once (JD-108
    /// amendment 01).
    light_default: &'a str,
    dark_default: &'a str,
    /// All Projects' name and how many projects it has: every one.
    all_name: &'a str,
    all_count: usize,
    /// Whether All Projects is active (no set is).
    all_active: bool,
    sets: Vec<SetLine>,
    /// The New set editor, then one per set, in the table's order.
    editors: Vec<SetEditor>,
    /// The line under the table on the projects in no set.
    unused: String,
}

/// One choice in a theme select.
pub(crate) struct ThemeOption {
    /// The theme's name; empty for the server's default.
    pub(crate) value: String,
    pub(crate) label: String,
    pub(crate) selected: bool,
}

/// The Account page's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Sets,
    Security,
    Appearance,
}

/// One of the user's project sets in the Account page's table.
pub(crate) struct SetLine {
    pub(crate) id: String,
    /// The ID, percent-encoded for the forms' paths.
    pub(crate) path: String,
    pub(crate) name: String,
    /// Its projects, joined with commas, or "no projects".
    pub(crate) projects: String,
    pub(crate) count: usize,
    pub(crate) active: bool,
    /// The editor dialog that edits it.
    pub(crate) dialog: String,
}

/// A set's editor dialog (JD-100 REQ-08): New set, or Edit for one set,
/// with the values its form shows and the message when a save of it was
/// refused (it is then sent open).
pub(crate) struct SetEditor {
    /// The dialog's `id`: `set-new` or `set-edit-<n>`.
    pub(crate) dialog: String,
    /// The prefix of its picker's element IDs: `sn` or `se<n>`.
    pub(crate) prefix: String,
    /// The name field's `id`: `set-name-new` or `set-name-<n>`.
    pub(crate) name_id: String,
    pub(crate) action: String,
    pub(crate) heading: String,
    pub(crate) name: String,
    pub(crate) choices: Vec<Choice>,
    pub(crate) named: bool,
    pub(crate) error: Option<String>,
}

/// What the Account page shows after the request that renders it.
enum Outcome {
    /// Nothing refused, with the outcome of the last action, if any.
    Shown(Option<String>),
    /// A refused password change: the Security tab, its dialog open.
    PasswordRefused(StatusCode, String),
    /// A refused set save or delete: the Project Sets tab, with the
    /// set's editor open on the values sent when there is one.
    SetRefused(StatusCode, String, Option<SetForm>),
    /// A refused theme save: the Appearance tab, with the message.
    ThemeRefused(StatusCode, String),
}

/// The values a set editor sent: the set's ID (`None` for a new set),
/// its name and its projects.
struct SetForm {
    id: Option<String>,
    name: String,
    projects: Vec<String>,
}

/// One user on the Users page, with the confirm dialogs of its actions as
/// `(path action, heading, explanation, button)`.
pub(crate) struct UserLine {
    pub(crate) name: String,
    pub(crate) state: String,
    pub(crate) enrolled: Option<String>,
    pub(crate) last_login: Option<String>,
    pub(crate) devices: usize,
    pub(crate) created: String,
    pub(crate) you: bool,
    /// Their global role (JD-148 REQ-08).
    pub(crate) role: &'static str,
    /// The role form's choices, `(role, selected)`; none for a removed
    /// user, whose role only shows.
    pub(crate) roles: Vec<(&'static str, bool)>,
    /// The User page's action buttons, as `(action, class, label)`; none
    /// for a removed user.
    pub(crate) buttons: Vec<(&'static str, &'static str, &'static str)>,
    pub(crate) actions: Vec<(&'static str, String, String, String)>,
    /// Disabled, their setup expired, or removed: what Hide inactive users
    /// hides (JD-148 AMD02-D-01).
    pub(crate) inactive: bool,
}

/// The Users table, also sent alone to htmx when the switch changes.
#[derive(Template)]
#[template(path = "users_results.html")]
struct UsersResults {
    users: Vec<UserLine>,
    hide_inactive: bool,
}

#[derive(Template)]
#[template(path = "users.html")]
struct UsersPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    results: UsersResults,
    /// Whether Hide inactive users is on (`inactive=hide`).
    hide_inactive: bool,
    notice: Option<String>,
    error: Option<String>,
    name: String,
    open: bool,
    /// The create form's role choices, `(role, selected)`: `reader`
    /// first chosen (D-02), or the role sent with a refused form.
    create_roles: Vec<(&'static str, bool)>,
}

#[derive(Template)]
#[template(path = "user_password.html")]
struct PasswordPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    message: String,
    user: &'a str,
    until: &'a str,
    next: &'a str,
    password: &'a str,
}

/// What a user action does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserAction {
    Disable,
    Enable,
    Unlock,
    ResetPassword,
    ResetTotp,
}

impl UserAction {
    /// The action named in a `/admin/users/{name}/{action}` path.
    pub(crate) fn of(action: &str) -> Option<Self> {
        Some(match action {
            "disable" => Self::Disable,
            "enable" => Self::Enable,
            "unlock" => Self::Unlock,
            "reset-password" => Self::ResetPassword,
            "reset-totp" => Self::ResetTotp,
            _ => return None,
        })
    }

    /// The audit tool, as the admin API names it.
    pub(crate) fn operation(self) -> &'static str {
        match self {
            Self::Disable => "admin:users.disable",
            Self::Enable => "admin:users.enable",
            Self::Unlock => "admin:users.unlock",
            Self::ResetPassword => "admin:users.reset_password",
            Self::ResetTotp => "admin:users.reset_totp",
        }
    }

    /// Whether it gives out a new one-time password (so hashes one).
    pub(crate) fn hashes(self) -> bool {
        matches!(self, Self::ResetPassword | Self::ResetTotp)
    }

    /// Whether the last user who can sign in is protected from it.
    fn guarded(self) -> bool {
        matches!(self, Self::Disable | Self::ResetPassword | Self::ResetTotp)
    }

    /// The change to oneself it would be, refused for a person (JD-148
    /// AMD02-D-03); `None` for the actions a person may take on
    /// themselves.
    fn self_change(self) -> Option<SelfChange> {
        match self {
            Self::Disable => Some(SelfChange::Disable),
            Self::ResetTotp => Some(SelfChange::ResetTotp),
            _ => None,
        }
    }

    /// What a reset does, as the last-active-global-admin refusal says it
    /// (JD-148 AMD01-REQ-05); `None` for the other actions.
    fn reset_wording(self) -> Option<&'static str> {
        match self {
            Self::ResetPassword => Some("reset the password of"),
            Self::ResetTotp => Some("reset the authenticator of"),
            _ => None,
        }
    }
}

/// `403 user_required`: an admin token's session on a page only users use.
pub(crate) fn user_required() -> WebError {
    WebError::new(
        StatusCode::FORBIDDEN,
        "user_required",
        "This page needs a signed-in user, not an admin token: sign out, then sign in with your user name and password.",
    )
}

/// The signed-in user of `session`, or `403 user_required`.
pub(super) fn user_of(session: &Session) -> Result<&UserRow, WebError> {
    session.admin.user().ok_or_else(user_required)
}

/// The Account page's Security tab, where the password, authenticator and
/// devices are (JD-100 D-04).
const SECURITY_TAB: &str = "/admin/account?tab=security";

/// `GET /admin/account`: the Project Sets tab, or the Security tab with
/// `tab=security`, with the outcome of the last action when the URL names
/// it.
pub(crate) fn account(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let notice = if request.query("changed").is_some() {
        Some("Your password is changed; your other devices and sessions have ended.".to_owned())
    } else if let Some(name) = request.query("revoked") {
        Some(format!("Revoked the device {name} and ended its sessions."))
    } else if let Some(name) = request.query("created") {
        Some(format!(
            "Saved the new set {name}. Choose it in the menu under your name."
        ))
    } else if let Some(name) = request.query("saved") {
        Some(format!("Saved the set {name}."))
    } else if request.query("saved_themes").is_some() {
        Some("Saved your themes.".to_owned())
    } else {
        request.query("deleted").map(|name| {
            if request.query("active").is_some() {
                format!("Deleted the set {name}. Pages show every project again.")
            } else {
                format!("Deleted the set {name}.")
            }
        })
    };
    let tab = match request.query("tab") {
        Some("security") => Tab::Security,
        Some("appearance") => Tab::Appearance,
        _ => Tab::Sets,
    };
    account_page(store, state, session, user, tab, Outcome::Shown(notice))
}

/// The Account page. A refused password change is always on the Security
/// tab, and a refused set save on the Project Sets tab.
fn account_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    user: &UserRow,
    tab: Tab,
    outcome: Outcome,
) -> Result<Response, WebError> {
    let (status, notice, error, page_error, refused, tab) = match outcome {
        Outcome::Shown(notice) => (StatusCode::OK, notice, None, None, None, tab),
        Outcome::PasswordRefused(status, message) => {
            (status, None, Some(message), None, None, Tab::Security)
        }
        Outcome::SetRefused(status, message, form) => {
            (status, None, None, Some(message), form, Tab::Sets)
        }
        Outcome::ThemeRefused(status, message) => {
            (status, None, None, Some(message), None, Tab::Appearance)
        }
    };
    let projects = super::view::projects(store, session)?;
    let (sets, mut editors) = set_lines(session, &projects);
    // A refused editor is sent open on the values sent; a refusal for a
    // set the user does not have is shown at the top of the tab.
    let page_error = match (page_error, refused) {
        (Some(message), Some(form)) => {
            // Editor 0 is New set; editor n + 1 edits set n.
            let index = match form.id.as_deref() {
                None => Some(0),
                Some(id) => sets.iter().position(|set| set.id == id).map(|n| n + 1),
            };
            match index.and_then(|n| editors.get_mut(n)) {
                Some(editor) => {
                    let names: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
                    let group = filters::group(&projects, &names, &form.projects, true);
                    editor.name = form.name;
                    editor.choices = group.choices;
                    editor.named = group.named;
                    editor.error = Some(message);
                    None
                }
                None => Some(message),
            }
        }
        (message, _) => message,
    };
    let unused = unused_line(session, &projects);
    let devices = store
        .devices_of(user)
        .map_err(|e| WebError::from_store(&e))?
        .into_iter()
        .filter(|d| d.revoked_at.is_none())
        .map(|d| DeviceLine {
            path: form_urlencoded::byte_serialize(d.name.as_bytes()).collect(),
            name: d.name,
            created: d.created_at,
            last_used: d.last_used_at,
        })
        .collect();
    Ok(render(
        status,
        &AccountPage {
            title: "Your account",
            assets: assets::urls(&session.look),
            chrome: Chrome::new(session, Section::Account, ""),
            user: &user.name,
            enrolled: user.totp_enrolled_at.clone(),
            devices,
            device_days: state.device_days,
            notice,
            error,
            page_error,
            security: tab == Tab::Security,
            appearance: tab == Tab::Appearance,
            light_themes: theme_options(store, state, user, Mode::Light)?,
            dark_themes: theme_options(store, state, user, Mode::Dark)?,
            light_default: state.options.themes.default_name(Mode::Light),
            dark_default: state.options.themes.default_name(Mode::Dark),
            all_name: ALL_PROJECTS,
            all_count: projects.len(),
            all_active: session.view.active().is_none(),
            sets,
            editors,
            unused,
        },
    ))
}

/// A theme select's choices for `mode`: the server's default, then every
/// theme of the mode, the user's own choice selected (the default when it
/// is none, or no theme of the mode).
fn theme_options(
    store: &Store,
    state: &WebState,
    user: &UserRow,
    mode: Mode,
) -> Result<Vec<ThemeOption>, WebError> {
    let choice = store
        .themes(&user.id)
        .map_err(|e| WebError::from_store(&e))?;
    let catalogue = &state.options.themes;
    let chosen = match mode {
        Mode::Light => choice.light,
        Mode::Dark => choice.dark,
    }
    .filter(|name| catalogue.find(name, mode).is_some());
    let default = catalogue.default_name(mode);
    let title = catalogue
        .find(default, mode)
        .map_or(default, |theme| theme.title.as_str());
    let mut options = vec![ThemeOption {
        value: String::new(),
        label: format!("Server default ({title})"),
        selected: chosen.is_none(),
    }];
    options.extend(catalogue.of_mode(mode).map(|theme| ThemeOption {
        value: theme.name.clone(),
        label: theme.title.clone(),
        selected: chosen.as_deref() == Some(theme.name.as_str()),
    }));
    Ok(options)
}

/// `POST /admin/account/theme` (JD-105 REQ-09): saves the user's light and
/// dark themes (`light`, `dark`: a theme's name, or empty for the server's
/// default) and returns to the Appearance tab. A name that is no theme of
/// its mode is refused, and nothing is saved.
pub(crate) fn save_theme(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let catalogue = &state.options.themes;
    let mut chosen = [None, None];
    for (slot, (field, mode)) in [("light", Mode::Light), ("dark", Mode::Dark)]
        .into_iter()
        .enumerate()
    {
        let value = request.form(field).unwrap_or("").trim();
        if value.is_empty() {
            continue;
        }
        if catalogue.find(value, mode).is_none() {
            let message = format!("There is no {} theme named {value}.", mode.as_str());
            let refusal = WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
            let page = account_page(
                store,
                state,
                session,
                user,
                Tab::Appearance,
                Outcome::ThemeRefused(refusal.status, refusal.message.clone()),
            )?;
            return Err(refusal.with_page(page));
        }
        if let Some(place) = chosen.get_mut(slot) {
            *place = Some(value.to_owned());
        }
    }
    let [light, dark] = chosen;
    match store.set_themes(&user.id, light.as_deref(), dark.as_deref()) {
        Ok(()) => Ok(redirect("/admin/account?tab=appearance&saved_themes=1")),
        Err(error) => {
            let refusal = WebError::from_store(&error);
            let page = account_page(
                store,
                state,
                session,
                user,
                Tab::Appearance,
                Outcome::ThemeRefused(refusal.status, refusal.message.clone()),
            )?;
            Err(refusal.with_page(page))
        }
    }
}

/// The table's lines for the session's sets, and the editors: New set,
/// then one per set.
fn set_lines(session: &Session, projects: &[ProjectRow]) -> (Vec<SetLine>, Vec<SetEditor>) {
    let names: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
    let editor = |dialog: String,
                  prefix: String,
                  name_id: String,
                  action: String,
                  heading: String,
                  name: &str,
                  picked: &[String]| {
        let group = filters::group(projects, &names, picked, true);
        SetEditor {
            dialog,
            prefix,
            name_id,
            action,
            heading,
            name: name.to_owned(),
            choices: group.choices,
            named: group.named,
            error: None,
        }
    };
    let mut editors = vec![editor(
        "set-new".to_owned(),
        "sn".to_owned(),
        "set-name-new".to_owned(),
        "/admin/account/sets".to_owned(),
        "New set".to_owned(),
        "",
        &[],
    )];
    let active = session.view.active().map(|set| set.id.as_str());
    let mut lines = Vec::new();
    for (index, set) in session.view.sets().iter().enumerate() {
        let n = index + 1;
        let path: String = form_urlencoded::byte_serialize(set.id.as_bytes()).collect();
        editors.push(editor(
            format!("set-edit-{n}"),
            format!("se{n}"),
            format!("set-name-{n}"),
            format!("/admin/account/sets/{path}"),
            format!("Edit {}", set.name),
            &set.name,
            &set.projects,
        ));
        lines.push(SetLine {
            id: set.id.clone(),
            path,
            name: set.name.clone(),
            projects: if set.projects.is_empty() {
                "no projects".to_owned()
            } else {
                set.projects.join(", ")
            },
            count: set.projects.len(),
            active: active == Some(set.id.as_str()),
            dialog: format!("set-edit-{n}"),
        });
    }
    (lines, editors)
}

/// The line under the sets table: the projects in no set, when there are
/// sets.
fn unused_line(session: &Session, projects: &[ProjectRow]) -> String {
    let sets = session.view.sets();
    if sets.is_empty() {
        return "You have no sets yet: every page shows every project.".to_owned();
    }
    let unused: Vec<&str> = projects
        .iter()
        .map(|p| p.name.as_str())
        .filter(|name| {
            !sets
                .iter()
                .any(|set| set.projects.iter().any(|p| p == name))
        })
        .collect();
    if unused.is_empty() {
        "Every project is in at least one set.".to_owned()
    } else {
        format!("In no set: {}.", unused.join(", "))
    }
}

/// `POST /admin/account/sets` and `POST /admin/account/sets/{id}` (JD-100
/// REQ-08): saves a new set, or the set `id`, from the editor's `name` and
/// `project` fields, then returns to the Project Sets tab with a notice. A
/// refusal changes nothing and sends the tab back with the editor open.
pub(crate) fn save_project_set(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: Option<&str>,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let name = request.form("name").unwrap_or("").trim().to_owned();
    let projects: Vec<String> = request
        .form_all("project")
        .into_iter()
        .map(str::to_owned)
        .collect();
    // A project hidden from the person is refused as an unknown one, the
    // same way and at the same point (JD-148 AMD01-REQ-04).
    let sees = |project: &str| session.view.sees(project);
    let saved = match id {
        None => store
            .create_seen_project_set(&user.id, &name, &projects, &sees, &OsRandom)
            .map(|_| "created"),
        Some(id) => store
            .update_seen_project_set(&user.id, id, &name, &projects, &sees)
            .map(|()| "saved"),
    };
    match saved {
        Ok(key) => Ok(redirect(&link("/admin/account", &[(key, Some(&name))]))),
        Err(error) => {
            let refusal = WebError::from_store(&error);
            let form = SetForm {
                id: id.map(str::to_owned),
                name,
                projects,
            };
            let page = account_page(
                store,
                state,
                session,
                user,
                Tab::Sets,
                Outcome::SetRefused(refusal.status, refusal.message.clone(), Some(form)),
            )?;
            Err(refusal.with_page(page))
        }
    }
}

/// `POST /admin/account/sets/{id}/delete`: deletes the user's set `id`;
/// when it was active, All Projects is active now, and the notice says so.
pub(crate) fn delete_project_set(
    store: &mut Store,
    state: &WebState,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let name = session
        .view
        .sets()
        .iter()
        .find(|set| set.id == id)
        .map(|set| set.name.clone())
        .unwrap_or_default();
    match store.delete_project_set(&user.id, id) {
        Ok(was_active) => Ok(redirect(&link(
            "/admin/account",
            &[
                ("deleted", Some(&name)),
                ("active", was_active.then_some("1")),
            ],
        ))),
        Err(error) => {
            let refusal = WebError::from_store(&error);
            let page = account_page(
                store,
                state,
                session,
                user,
                Tab::Sets,
                Outcome::SetRefused(refusal.status, refusal.message.clone(), None),
            )?;
            Err(refusal.with_page(page))
        }
    }
}

/// `POST /admin/account/project-set` (JD-100 REQ-05): makes the set the
/// form names (`set`: its ID, or `all` for All Projects) the user's active
/// one, then returns to the page's own path (`back`) without its query.
pub(crate) fn switch_project_set(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let set = match request.form("set") {
        Some(super::view::ALL_TOKEN) => None,
        Some(id) if !id.is_empty() => Some(id),
        _ => {
            return Err(WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "choose a project set",
            ));
        }
    };
    store
        .set_active_project_set(&user.id, set)
        .map_err(|e| WebError::from_store(&e))?;
    let to = match request.form("open").filter(|open| !open.is_empty()) {
        Some(open) => return_address(open),
        None => return_path(request.form("back")),
    };
    Ok(redirect(&to))
}

/// Where a form sent from a page goes back to: the path it names, without
/// its query or fragment, when it is a page under `/admin/`; else
/// `/admin/`. Never another site.
pub(crate) fn return_path(back: Option<&str>) -> String {
    let path = back.unwrap_or("").split(['?', '#']).next().unwrap_or("");
    if is_admin_address(path) {
        path.to_owned()
    } else {
        "/admin/".to_owned()
    }
}

/// Where the neutral page's switch goes (`open`, JD-100 REQ-10): the
/// address it was shown at, query kept and fragment dropped, when it is a
/// page under `/admin/`; else `/admin/`.
pub(crate) fn return_address(open: &str) -> String {
    let address = open.split('#').next().unwrap_or("");
    let path = address.split('?').next().unwrap_or("");
    if is_admin_address(path) && is_admin_address(address) {
        address.to_owned()
    } else {
        "/admin/".to_owned()
    }
}

/// Whether `address` is plainly a page of this site under `/admin/`: no
/// scheme or host, no `//`, only printable ASCII and no backslash.
fn is_admin_address(address: &str) -> bool {
    address.starts_with("/admin/")
        && !address.contains("//")
        && address.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
}

/// `POST /admin/account/devices/{name}/revoke`.
pub(crate) fn revoke_device(
    store: &mut Store,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let user = user_of(session)?.clone();
    store
        .revoke_device_of(&user, name)
        .map_err(|e| super::refused_with_link(&e, SECURITY_TAB, "Back to your account"))?;
    Ok(redirect(&link(
        "/admin/account",
        &[("tab", Some("security")), ("revoked", Some(name))],
    )))
}

/// `GET /admin/users`, with the outcome of the last action when the URL
/// names it, and `inactive=hide` to hide inactive users (JD-148
/// AMD01-D-05); htmx gets the table alone.
pub(crate) fn users(
    store: &Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    user_of(session)?;
    let hide = request.query("inactive") == Some("hide");
    if request.wants_fragment() {
        return Ok(render(
            StatusCode::OK,
            &users_results(store, session, hide)?,
        ));
    }
    let notice = request.query("done").map(str::to_owned);
    users_page(
        store,
        session,
        StatusCode::OK,
        notice,
        None,
        ("", GlobalRole::Reader),
        hide,
    )
}

/// The Users table, without the inactive users when `hide`.
fn users_results(store: &Store, session: &Session, hide: bool) -> Result<UsersResults, WebError> {
    let me = session.admin.name().to_owned();
    let users = store
        .users()
        .map_err(|e| WebError::from_store(&e))?
        .into_iter()
        .map(|listed| line(listed, &me))
        .filter(|user| !(hide && user.inactive))
        .collect();
    Ok(UsersResults {
        users,
        hide_inactive: hide,
    })
}

/// `POST /admin/users/{name}/role` with `role`: sets the user's global
/// role (JD-148 REQ-08), refused when it would leave no active global
/// admin, or an owner below admin on their project.
pub(crate) fn set_role(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    user_of(session)?;
    self_guard(store, session, name, SelfChange::GlobalRole)?;
    let set = request
        .form("role")
        .unwrap_or("")
        .trim()
        .parse::<GlobalRole>()
        .map_err(|message| Error::invalid("role", message))
        .and_then(|role| store.set_user_role(name, role));
    match set {
        Ok(set) => Ok(super::user::back_with(
            name,
            &crate::admin::role_set_message(name, &set),
        )),
        Err(error) => super::user::refused(store, session, name, &error, None),
    }
}

fn users_page(
    store: &Store,
    session: &Session,
    status: StatusCode,
    notice: Option<String>,
    error: Option<String>,
    (name, role): (&str, GlobalRole),
    hide_inactive: bool,
) -> Result<Response, WebError> {
    let results = users_results(store, session, hide_inactive)?;
    let open = error.is_some() && !name.is_empty();
    Ok(render(
        status,
        &UsersPage {
            title: "Users",
            assets: assets::urls(&session.look),
            chrome: Chrome::new(session, Section::Users, ""),
            results,
            hide_inactive,
            notice,
            error,
            name: name.to_owned(),
            open,
            create_roles: GlobalRole::ALL
                .into_iter()
                .map(|r| (r.as_str(), r == role))
                .collect(),
        },
    ))
}

pub(super) fn line(listed: crate::store::UserListing, me: &str) -> UserLine {
    let name = listed.row.name.clone();
    // A person does not disable themselves or reset their own
    // authenticator (JD-148 AMD02-D-03).
    let you = name == me;
    let (state, locked) = match &listed.state {
        UserState::SetupPending { until } => (format!("waiting for setup until {until}"), false),
        UserState::SetupExpired => ("setup expired: reset the password".to_owned(), false),
        UserState::Active => ("active".to_owned(), false),
        UserState::SignInLocked { until } => (format!("sign-in locked until {until}"), true),
        UserState::Disabled => ("disabled".to_owned(), false),
        UserState::Removed { at } => (format!("removed {at}"), false),
    };
    let disabled = matches!(listed.state, UserState::Disabled);
    let removed = listed.row.removed_at.is_some();
    let inactive = removed || matches!(listed.state, UserState::Disabled | UserState::SetupExpired);
    let mut buttons = Vec::new();
    if !removed {
        if disabled {
            buttons.push(("enable", "secondary", "Enable"));
        } else if !you {
            buttons.push(("disable", "danger", "Disable"));
        }
        if locked {
            buttons.push(("unlock", "secondary", "Unlock"));
        }
        buttons.push(("reset-password", "secondary", "Reset password"));
        if !you {
            buttons.push(("reset-totp", "danger", "Reset authenticator"));
        }
    }
    let mut actions = Vec::new();
    let mut add = |action: &'static str, heading: String, body: &str, label: String| {
        actions.push((action, heading, body.to_owned(), label));
    };
    if disabled {
        add(
            "enable",
            format!("Enable {name}?"),
            "They can sign in again; their old sessions and devices stay ended.",
            format!("Enable {name}"),
        );
    } else if !you {
        add(
            "disable",
            format!("Disable {name}?"),
            "Sign-in is refused, and their sessions and devices end at once.",
            format!("Disable {name}"),
        );
    }
    if locked {
        add(
            "unlock",
            format!("Unlock {name}?"),
            "Clears the lock after failed sign-ins.",
            format!("Unlock {name}"),
        );
    }
    add(
        "reset-password",
        format!("Reset the password of {name}?"),
        "A new one-time password is shown once; their authenticator is kept, and their sessions and devices end.",
        format!("Reset the password of {name}"),
    );
    if !you {
        add(
            "reset-totp",
            format!("Reset the authenticator of {name}?"),
            "Their authenticator is cleared and a new one-time password is shown once; they set up a new authenticator at the next sign-in, and their sessions and devices end.",
            format!("Reset the authenticator of {name}"),
        );
    }
    let role = listed.row.role;
    UserLine {
        you,
        role: role.as_str(),
        roles: if removed {
            Vec::new()
        } else {
            GlobalRole::ALL
                .into_iter()
                .map(|r| (r.as_str(), r == role))
                .collect()
        },
        name,
        state,
        enrolled: listed.row.totp_enrolled_at,
        last_login: listed.row.last_login_at,
        devices: listed.devices,
        created: listed.row.created_at,
        actions: if removed { Vec::new() } else { actions },
        buttons,
        inactive,
    }
}

/// `POST /admin/users/{name}/disable`, `enable` or `unlock` (the actions
/// that hash nothing).
pub(crate) fn act(
    store: &mut Store,
    session: &Session,
    name: &str,
    action: UserAction,
) -> Result<Response, WebError> {
    user_of(session)?;
    if let Some(change) = action.self_change() {
        self_guard(store, session, name, change)?;
    }
    last_user_guard(store, session, name, action)?;
    let done = match action {
        UserAction::Disable => store
            .disable_user(name)
            .map(|_| format!("Disabled user {name}: sign-in is refused, and their sessions and devices have ended.")),
        UserAction::Enable => store
            .enable_user(name)
            .map(|_| format!("Enabled user {name}; they sign in again.")),
        UserAction::Unlock => store
            .unlock_user(name)
            .map(|_| format!("Cleared the sign-in lock on {name}.")),
        UserAction::ResetPassword | UserAction::ResetTotp => {
            return Err(WebError::new(StatusCode::NOT_FOUND, "not_found", "no such page"));
        }
    };
    match done {
        Ok(message) => Ok(super::user::back_with(name, &message)),
        Err(error) => super::user::refused(store, session, name, &error, None),
    }
}

/// Refuses `change` to the signed-in person themselves (JD-148
/// AMD02-D-03), showing their User page with why; anyone else's passes.
pub(super) fn self_guard(
    store: &Store,
    session: &Session,
    name: &str,
    change: SelfChange,
) -> Result<(), WebError> {
    match session.admin.refuse_self_change(name, change) {
        Ok(()) => Ok(()),
        Err(error) => super::user::refused(store, session, name, &error, None).map(|_| ()),
    }
}

/// Refuses `action` on the last user who can sign in.
fn last_user_guard(
    store: &Store,
    session: &Session,
    name: &str,
    action: UserAction,
) -> Result<(), WebError> {
    if !action.guarded() {
        return Ok(());
    }
    let last = store
        .is_last_sign_in_user(name)
        .map_err(|e| WebError::from_store(&e))?;
    let message = if last {
        format!(
            "{name} is the last user who can sign in, so it cannot be disabled or reset here; run `joedocs user ...` on the server instead."
        )
    } else {
        // A reset of the last active global admin would leave no one to
        // administer the server if their setup stopped half-way.
        let refused = action
            .reset_wording()
            .map(|what| store.refuse_remote_reset(name, what))
            .transpose();
        match refused {
            Ok(_) => return Ok(()),
            Err(crate::store::Error::Invalid { message, .. }) => {
                format!("{message}; or run `joedocs user ...` on the server.")
            }
            Err(other) => return Err(WebError::from_store(&other)),
        }
    };
    let page = super::user::render_page(
        store,
        session,
        name,
        StatusCode::BAD_REQUEST,
        None,
        Some(message.clone()),
        None,
    )?;
    Err(WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message).with_page(page))
}

/// `POST /admin/users`: creates a user with a one-time password.
pub(crate) async fn create(state: Arc<WebState>, request: WebRequest) -> Response {
    let name = request.form("name").unwrap_or("").trim().to_owned();
    // The web asks for the role, `reader` chosen at first (D-02); the
    // command line's default stays `admin`.
    let role = match request.form("role").map(str::trim) {
        None | Some("") => Ok(GlobalRole::Reader),
        Some(text) => text.parse::<GlobalRole>(),
    };
    let role_sent = role.clone().ok();
    phased(
        state,
        request,
        "admin:users.create",
        |_, session, _| server_admin(session),
        |()| crate::admin::prepare_password(&OsRandom),
        move |store, session, _, prepared| {
            server_admin(session)?;
            let (password, hash) = prepared.map_err(|e| WebError::from_store(&e))?;
            let created = role
                .map_err(|message| Error::invalid("role", message))
                .and_then(|role| store.create_user_as(&name, role, &hash, &OsRandom));
            let role = role_sent.unwrap_or(GlobalRole::Reader);
            match created {
                Ok(created) => Ok(reveal(
                    session,
                    &name,
                    &created.until,
                    &password,
                    format!("Created user {name}."),
                    "set up an authenticator and choose their own password",
                )),
                Err(error) => {
                    let refusal = WebError::from_store(&error);
                    let message = refusal.message.clone();
                    let page = users_page(
                        store,
                        session,
                        refusal.status,
                        None,
                        Some(message),
                        (&name, role),
                        false,
                    )?;
                    Err(refusal.with_page(page))
                }
            }
        },
    )
    .await
}

/// `POST /admin/users/{name}/reset-password` or `reset-totp`.
pub(crate) async fn reset(
    state: Arc<WebState>,
    request: WebRequest,
    name: String,
    action: UserAction,
) -> Response {
    let checked = name.clone();
    phased(
        state,
        request,
        action.operation(),
        move |store, session, _| {
            server_admin(session)?;
            if let Some(change) = action.self_change() {
                self_guard(store, session, &checked, change)?;
            }
            last_user_guard(store, session, &checked, action)
        },
        |()| crate::admin::prepare_password(&OsRandom),
        move |store, session, _, prepared| {
            server_admin(session)?;
            if let Some(change) = action.self_change() {
                self_guard(store, session, &name, change)?;
            }
            last_user_guard(store, session, &name, action)?;
            let (password, hash) = prepared.map_err(|e| WebError::from_store(&e))?;
            let (reset, message, next) = if action == UserAction::ResetTotp {
                (
                    store.reset_totp(&name, &hash),
                    format!("Cleared the authenticator of {name} and ended their sessions and devices."),
                    "set up a new authenticator and choose their own password",
                )
            } else {
                (
                    store.reset_password(&name, &hash),
                    format!("Reset the password of {name} and ended their sessions and devices; their authenticator is kept."),
                    "choose their own password",
                )
            };
            let back = super::user::address(&name);
            let reset = reset
                .map_err(|e| super::refused_with_link(&e, &back, &format!("Back to {name}")))?;
            Ok(reveal(session, &name, &reset.until, &password, message, next))
        },
    )
    .await
}

fn reveal(
    session: &Session,
    user: &str,
    until: &str,
    password: &SecretString,
    message: String,
    next: &str,
) -> Response {
    render(
        StatusCode::OK,
        &PasswordPage {
            title: "One-time password",
            assets: assets::urls(&session.look),
            chrome: Chrome::new(session, Section::Users, ""),
            message,
            user,
            until,
            next,
            password: password.expose_secret(),
        },
    )
}

/// `POST /admin/account/password`: the current password, a code and the
/// new password twice.
pub(crate) async fn change_password(state: Arc<WebState>, request: WebRequest) -> Response {
    let current = SecretString::from(request.form("password").unwrap_or("").to_owned());
    let code = request.form("code").unwrap_or("").trim().to_owned();
    let new_password = SecretString::from(request.form("new_password").unwrap_or("").to_owned());
    let again = request.form("new_password_again").unwrap_or("").to_owned();
    let page_state = Arc::clone(&state);
    let finish_state = Arc::clone(&state);
    phased(
        state,
        request,
        "admin:me.password",
        move |store, session, user| {
            let problem = if new_password.expose_secret() == again {
                password::check_new(&user.name, &new_password)
                    .err()
                    .map(|refusal| refusal.to_string())
            } else {
                Some("The two new passwords differ; type the same one twice.".to_owned())
            };
            if let Some(problem) = problem {
                let page = account_page(
                    store,
                    &page_state,
                    session,
                    user,
                    Tab::Security,
                    Outcome::PasswordRefused(StatusCode::BAD_REQUEST, problem.clone()),
                )?;
                return Err(
                    WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", problem)
                        .with_page(page),
                );
            }
            let phc = store
                .password_hash_of(user)
                .map_err(|e| WebError::from_store(&e))?;
            Ok((phc, current, new_password))
        },
        |(phc, current, new_password)| {
            let hashed = password::verify(&current, &phc)
                .matches
                .then(|| password::hash(&new_password, &OsRandom));
            (phc, hashed)
        },
        move |store, session, user, (phc, hashed)| {
            let wrong = |store: &Store, message: &str, state: &WebState| -> WebError {
                let page = account_page(
                    store,
                    state,
                    session,
                    user,
                    Tab::Security,
                    Outcome::PasswordRefused(StatusCode::UNAUTHORIZED, message.to_owned()),
                );
                let refusal =
                    WebError::from_store(&Error::AdminRefused(AdminRefusal::Unauthorized));
                match page {
                    Ok(page) => refusal.with_page(page),
                    Err(error) => error,
                }
            };
            let Some(hashed) = hashed else {
                store
                    .record_sign_in_failure(&user.name)
                    .map_err(|e| WebError::from_store(&e))?;
                return Err(wrong(
                    store,
                    "Your current password was not right.",
                    &finish_state,
                ));
            };
            let hash = hashed.map_err(|e| WebError::from_store(&Error::from(e)))?;
            let keep = store
                .user_web_session(&session.token)
                .map_err(|e| WebError::from_store(&e))?;
            match store.change_password(user, &code, &phc, &hash, &keep) {
                Ok(()) => Ok(redirect(&format!("{SECURITY_TAB}&changed=1"))),
                Err(Error::AdminRefused(AdminRefusal::Unauthorized)) => Err(wrong(
                    store,
                    "That code was not accepted; try the next one.",
                    &finish_state,
                )),
                Err(error) => Err(WebError::from_store(&error)),
            }
        },
    )
    .await
}

/// A three-phase post by a signed-in user: `check` under the lock, `hash`
/// through the hashing gate without it, then `finish` under the lock with
/// the session checked again; one audit row with `tool`.
async fn phased<A, B, C, H, F>(
    state: Arc<WebState>,
    request: WebRequest,
    tool: &'static str,
    check: C,
    hash: H,
    finish: F,
) -> Response
where
    A: Send + 'static,
    B: Send + 'static,
    C: FnOnce(&Store, &Session, &UserRow) -> Result<A, WebError> + Send + 'static,
    H: FnOnce(A) -> B + Send + 'static,
    F: FnOnce(&mut Store, &Session, &UserRow, B) -> Result<Response, WebError> + Send + 'static,
{
    let look = state.default_look();
    let (first_state, first_request) = (Arc::clone(&state), request.clone());
    let checked = tokio::task::spawn_blocking(move || {
        let store = first_state
            .shared
            .store()
            .lock()
            .map_err(|_| internal_refusal())?;
        let reply = signed_in_user(&store, &first_state, &first_request, check);
        reply.map_err(|refusal| {
            let (who, error) = *refusal;
            write_audit(&store, who.as_ref(), tool, error.code);
            error
        })
    })
    .await
    .unwrap_or_else(|_| Err(internal_refusal()));
    let (checked, who) = match checked {
        Ok(checked) => checked,
        Err(error) => return error.into_response(&look),
    };
    let Ok(hashed) = state.shared.hashing().run(move || hash(checked)).await else {
        let shared = Arc::clone(&state.shared);
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(store) = shared.store().lock() {
                write_audit(&store, Some(&who), tool, "busy");
            }
        })
        .await;
        let mut busy = WebError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            password::Busy.to_string(),
        )
        .into_response(&look);
        busy.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            axum::http::HeaderValue::from_static("1"),
        );
        return busy;
    };
    let fallback = look.clone();
    tokio::task::spawn_blocking(move || {
        let Ok(mut store) = state.shared.store().lock() else {
            return internal_refusal().into_response(&look);
        };
        let session = match signed_in(&store, &state, &request) {
            Ok(session) => session,
            Err(refusal) => {
                let (who, error) = *refusal;
                write_audit(&store, who.as_ref(), tool, error.code);
                return error.into_response(&look);
            }
        };
        let Some(user) = session.admin.user().cloned() else {
            write_audit(&store, Some(&session.admin), tool, "user_required");
            return user_required().into_response(&session.look);
        };
        let result = finish(&mut store, &session, &user, hashed);
        let outcome = result.as_ref().map_or_else(|e| e.code, |_| "ok");
        write_audit(&store, Some(&Admin::User(user)), tool, outcome);
        result.unwrap_or_else(|refused| refused.into_response(&session.look))
    })
    .await
    .unwrap_or_else(|_| internal_refusal().into_response(&fallback))
}

/// A refused request and who made it, when known.
type Refusal = Box<(Option<Admin>, WebError)>;

/// Refuses a person who is not a global admin (JD-148 REQ-08): the forms
/// that hash a password run outside the dispatcher's check.
fn server_admin(session: &Session) -> Result<(), WebError> {
    if session.roles.is_global_admin() {
        Ok(())
    } else {
        Err(super::super::role_required(
            crate::store::Capability::ManageServer,
            None,
        ))
    }
}

/// `check`'s result and the signed-in user who asked, or the refusal and
/// who made the request.
fn signed_in_user<A>(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    check: impl FnOnce(&Store, &Session, &UserRow) -> Result<A, WebError>,
) -> Result<(A, Admin), Refusal> {
    let session = signed_in(store, state, request)?;
    let Some(user) = session.admin.user().cloned() else {
        return Err(Box::new((Some(session.admin.clone()), user_required())));
    };
    match check(store, &session, &user) {
        Ok(checked) => Ok((checked, Admin::User(user))),
        Err(error) => Err(Box::new((Some(Admin::User(user)), error))),
    }
}

fn internal_refusal() -> WebError {
    WebError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error",
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use secrecy::ExposeSecret as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use crate::auth::OsRandom;
    use crate::clock::Clock as _;
    use crate::mcp::{ServerOptions, Shared};
    use crate::store::{SignInRequest, SignedIn, Store};

    #[test]
    fn the_neutral_pages_switch_returns_to_the_whole_address() {
        use super::{return_address, return_path};
        // `back` keeps the path only; `open` keeps the query too.
        assert_eq!(
            return_path(Some("/admin/documents?project=a")),
            "/admin/documents"
        );
        assert_eq!(
            return_address("/admin/documents?project=acme-web&type=plans#top"),
            "/admin/documents?project=acme-web&type=plans"
        );
        assert_eq!(return_address("/admin/board"), "/admin/board");
        // Never another site, nor anything not plainly an admin page.
        for bad in [
            "https://example.com/admin/",
            "//example.com/admin/",
            "/admin//x",
            "/admin/x?a=b c",
            "/admin/x?a=\\b",
            "/elsewhere?project=a",
            "",
        ] {
            assert_eq!(return_address(bad), "/admin/", "{bad:?}");
        }
    }

    /// A store with `alice` set up and signed in on the web; her session
    /// cookie value.
    fn alice_on_the_web(dir: &std::path::Path) -> (Store, String) {
        let paths = crate::store::Paths {
            home: dir.join("vault"),
            state_dir: dir.join("state"),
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
        store
            .create_user("alice", "$argon2id$one-time", &OsRandom)
            .unwrap();
        let ok = crate::password::Verified {
            matches: true,
            needs_rehash: false,
        };
        let web = SignInRequest {
            code: None,
            device: None,
            session_hours: 8,
        };
        let begin = store.sign_in_begin("alice").unwrap();
        let Ok(SignedIn::Setup {
            ticket,
            totp: Some(totp),
            ..
        }) = store.sign_in_finish(&begin, ok, None, &web, &OsRandom)
        else {
            panic!("setup first");
        };
        let secret = crate::totp::base32_decode(totp.secret.expose_secret()).unwrap();
        let code = crate::totp::code(&secret, crate::totp::step_at(clock.now().as_second()));
        let request = SignInRequest {
            code: Some(&code),
            ..web
        };
        let Ok(SignedIn::Session { session, .. }) =
            store.setup_finish(&ticket, "$argon2id$chosen", &request, &OsRandom)
        else {
            panic!("a web session");
        };
        let session = session.expose_secret().to_owned();
        (store, session)
    }

    #[tokio::test]
    async fn a_busy_page_says_when_to_retry_and_is_audited_with_the_user() {
        let dir = tempfile::TempDir::new().unwrap();
        let (store, session) = alice_on_the_web(dir.path());
        let mut config = crate::Config::default();
        config.admin.enabled = true;
        config.admin.web_ui = true;
        let shared = Shared::new(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let options = ServerOptions::from_config(&config);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move {
                crate::mcp::serve(listener, shared, &options, async {
                    stopped.await.ok();
                })
                .await
            }
        });
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(std::sync::Mutex::new(wait));
        let mut held = Vec::new();
        for _ in 0..crate::password::HASHING_PERMITS {
            let (shared, wait) = (Arc::clone(&shared), Arc::clone(&wait));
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
        let session_token = secrecy::SecretString::from(session.clone());
        let body = format!(
            "name=bob&csrf={}",
            crate::web::session::csrf_token(&session_token)
        );
        let host = format!("127.0.0.1:{}", addr.port());
        let request = format!(
            "POST /admin/users HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nCookie: joedocs_session={session}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\ncontent-type: application/x-www-form-urlencoded\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let reply = String::from_utf8_lossy(&raw).to_ascii_lowercase();
        assert!(reply.starts_with("http/1.1 429"), "{reply}");
        assert!(reply.contains("\r\nretry-after: 1\r\n"), "{reply}");
        for _ in 0..crate::password::HASHING_PERMITS {
            release.send(()).unwrap();
        }
        for task in held {
            task.await.unwrap().unwrap();
        }
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
        let rows: Vec<Option<String>> =
            rusqlite::Connection::open(dir.path().join("state/joedocs.db"))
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
