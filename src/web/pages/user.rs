//! The User page (JD-148 AMD01-D-06): one user's details, their email,
//! global role and actions, and their role on every project, for signed-in
//! global admins. Every form on it returns to it with its notice.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, redirect, render};
use super::users::{UserLine, line, user_of};
use super::{Chrome, Section, link};
use crate::store::{Error, GlobalRole, Role, SelfChange, Store};

/// The user's role on one project.
pub(crate) struct ProjectLine {
    pub(crate) name: String,
    /// Their effective role there.
    pub(crate) role: &'static str,
    /// Where it comes from: their global role, or a project role.
    pub(crate) from: String,
    /// The form's choices, as `(value, label, selected)`: the global role
    /// (an empty value, which clears the project role), then each role;
    /// none for a global admin or a removed user, who get no form.
    pub(crate) options: Vec<(&'static str, String, bool)>,
}

#[derive(Template)]
#[template(path = "user.html")]
struct UserPage<'a> {
    title: String,
    assets: Urls,
    chrome: Chrome<'a>,
    user: UserLine,
    email: Option<String>,
    email_validated: Option<String>,
    /// What the email field shows: the stored email, or the one a refused
    /// form sent.
    email_value: String,
    /// A global admin is an admin of every project: no project form.
    global_admin: bool,
    removed: bool,
    projects: Vec<ProjectLine>,
    notice: Option<String>,
    error: Option<String>,
}

/// The User page's address.
pub(super) fn address(name: &str) -> String {
    let path: String = form_urlencoded::byte_serialize(name.as_bytes()).collect();
    format!("/admin/users/{path}")
}

/// A redirect to the User page of `name` with `message` as its notice.
pub(super) fn back_with(name: &str, message: &str) -> Response {
    redirect(&link(&address(name), &[("done", Some(message))]))
}

/// `GET /admin/users/{name}`, with the outcome of the last form when the
/// address names it.
pub(crate) fn page(
    store: &Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    user_of(session)?;
    let notice = request.query("done").map(str::to_owned);
    render_page(store, session, name, StatusCode::OK, notice, None, None)
}

/// The User page of `name`, with `status`, a notice or an error, and the
/// email a refused form sent.
pub(super) fn render_page(
    store: &Store,
    session: &Session,
    name: &str,
    status: StatusCode,
    notice: Option<String>,
    error: Option<String>,
    email_sent: Option<String>,
) -> Result<Response, WebError> {
    let listed = store
        .users()
        .map_err(|e| WebError::from_store(&e))?
        .into_iter()
        .find(|listed| listed.row.name == name)
        .ok_or_else(|| WebError::from_store(&Error::UserNotFound(name.to_owned())))?;
    let global_admin = listed.row.role == GlobalRole::Admin;
    let removed = listed.row.removed_at.is_some();
    let email = listed.row.email.clone();
    let email_validated = listed.row.email_validated_on.clone();
    let projects = project_lines(store, name, listed.row.role, global_admin || removed)?;
    let user = line(listed, session.admin.name());
    Ok(render(
        status,
        &UserPage {
            title: format!("User {name}"),
            assets: assets::urls(&session.look),
            chrome: Chrome::new(session, Section::Users, ""),
            email_value: email_sent.unwrap_or_else(|| email.clone().unwrap_or_default()),
            user,
            email,
            email_validated,
            global_admin,
            removed,
            projects,
            notice,
            error,
        },
    ))
}

/// `name`'s role on every project; with `fixed`, no forms.
fn project_lines(
    store: &Store,
    name: &str,
    global: GlobalRole,
    fixed: bool,
) -> Result<Vec<ProjectLine>, WebError> {
    let refused = |e: Error| WebError::from_store(&e);
    let mut lines = Vec::new();
    for project in store.projects().map_err(refused)? {
        let listed = if fixed {
            None
        } else {
            store
                .project_roles(&project.name)
                .map_err(refused)?
                .into_iter()
                .find(|listed| listed.user == name)
        };
        let line = match listed {
            Some(listed) => {
                let mut options = vec![(
                    "",
                    format!("Global role ({global})"),
                    listed.project_role.is_none(),
                )];
                options.extend(Role::ALL.into_iter().map(|role| {
                    (
                        role.as_str(),
                        role.as_str().to_owned(),
                        listed.project_role == Some(role),
                    )
                }));
                ProjectLine {
                    from: match listed.project_role {
                        Some(_) => "project role".to_owned(),
                        None => format!("global role ({global})"),
                    },
                    role: listed.role.as_str(),
                    name: project.name,
                    options,
                }
            }
            None => ProjectLine {
                role: crate::store::effective_role(global, None).as_str(),
                from: format!("global role ({global})"),
                name: project.name,
                options: Vec::new(),
            },
        };
        lines.push(line);
    }
    Ok(lines)
}

/// `POST /admin/users/{name}/email`: `email` sets it, `clear` clears it
/// (JD-148 AMD01-D-07, AMD01-D-08).
pub(crate) fn set_email(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    user_of(session)?;
    let sent = if request.form("clear").is_some() {
        None
    } else {
        Some(request.form("email").unwrap_or("").to_owned())
    };
    match store.set_user_email(name, sent.as_deref()) {
        Ok(row) => Ok(back_with(
            name,
            &match row.email {
                Some(email) => format!("Set the email of {name} to {email}."),
                None => format!("Cleared the email of {name}."),
            },
        )),
        Err(error) => refused(store, session, name, &error, sent),
    }
}

/// `POST /admin/users/{name}/project-role`: `project`, and `role`, a
/// project role, or empty to clear it.
pub(crate) fn set_project_role(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    user_of(session)?;
    super::users::self_guard(store, session, name, SelfChange::ProjectRole)?;
    let project = request.form("project").unwrap_or("").trim().to_owned();
    let text = request.form("role").unwrap_or("").trim();
    let role = if text.is_empty() {
        Ok(None)
    } else {
        text.parse::<Role>()
            .map(Some)
            .map_err(|message| Error::invalid("role", message))
    };
    let set = role.and_then(|role| {
        store
            .set_project_role(session.admin.name(), &project, name, role)
            .map(|_| role)
    });
    match set {
        Ok(Some(role)) => Ok(back_with(
            name,
            &format!("Set the role of {name} on {project} to {role}."),
        )),
        Ok(None) => Ok(back_with(
            name,
            &format!("Cleared the role of {name} on {project}: their global role applies."),
        )),
        Err(error) => refused(store, session, name, &error, None),
    }
}

/// The refusal of a form on the User page: the page again, with why.
pub(super) fn refused(
    store: &Store,
    session: &Session,
    name: &str,
    error: &Error,
    email_sent: Option<String>,
) -> Result<Response, WebError> {
    let refusal = WebError::from_store(error);
    let page = render_page(
        store,
        session,
        name,
        refusal.status,
        None,
        Some(refusal.message.clone()),
        email_sent,
    )?;
    Err(refusal.with_page(page))
}
