//! A project's Roles section (JD-148 REQ-05): its admins see the role of
//! every user who is not a global admin (Q-56), where it comes from, and
//! set a project role or clear it, back to the user's global role. Since
//! amendment 01 it is a full-width section with the Users page's state,
//! authenticator and last sign-in, and Hide inactive users, for signed-in
//! users only (AMD01-REQ-09, AMD01-D-02).

use askama::Template;
use axum::response::Response;

use super::super::{Session, WebError, WebRequest, redirect};
use super::{link, refused_with_link};
use crate::store::{self, Role, SelfChange, Store};

/// The section, for a project's admins who are signed-in users.
pub(crate) struct RolesSection {
    /// Whether Hide inactive users is on (`inactive=hide`).
    pub(crate) hide_inactive: bool,
    /// The table, also sent alone to htmx when the switch changes.
    pub(crate) results: RolesResults,
}

/// The section's table.
#[derive(Template)]
#[template(path = "project_roles_results.html")]
pub(crate) struct RolesResults {
    pub(crate) project: String,
    pub(crate) csrf: String,
    /// A global admin is viewing: each name links to the User page.
    pub(crate) links: bool,
    pub(crate) hide_inactive: bool,
    pub(crate) rows: Vec<RoleRow>,
}

/// One user in the section.
pub(crate) struct RoleRow {
    pub(crate) user: String,
    /// Their state, authenticator and last sign-in, as the Users page
    /// says them.
    pub(crate) state: String,
    pub(crate) enrolled: Option<String>,
    pub(crate) last_login: Option<String>,
    /// Their effective role on the project.
    pub(crate) role: &'static str,
    /// Where it comes from: their global role, or a project role.
    pub(crate) from: String,
    /// The form's choices, as `(value, label, selected)`: the global role
    /// (an empty value, which clears the project role), then each role.
    pub(crate) options: Vec<(&'static str, String, bool)>,
    /// The viewer's own row: no form, as another admin sets it (JD-148
    /// AMD02-D-03).
    pub(crate) mine: bool,
}

/// The section of `project` as `session` sees it, without the inactive
/// users (disabled, or their setup expired) when `hide`. Removed users are
/// never listed (`Store::project_roles`).
///
/// # Errors
///
/// Returns database errors.
pub(crate) fn section(
    store: &Store,
    session: &Session,
    project: &str,
    hide: bool,
) -> Result<RolesSection, WebError> {
    let stored = |e: store::Error| WebError::from_store(&e);
    let mut lines: std::collections::BTreeMap<String, super::users::UserLine> = store
        .users()
        .map_err(stored)?
        .into_iter()
        .map(|listed| {
            let line = super::users::line(listed, "");
            (line.name.clone(), line)
        })
        .collect();
    let rows = store
        .project_roles(project)
        .map_err(stored)?
        .into_iter()
        .filter_map(|listed| {
            let line = lines.remove(&listed.user)?;
            (!(hide && line.inactive)).then_some((listed, line))
        })
        .map(|(listed, line)| {
            let global = listed.global.as_str();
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
            RoleRow {
                mine: session.admin.is_user(&listed.user),
                state: line.state,
                enrolled: line.enrolled,
                last_login: line.last_login,
                from: match listed.project_role {
                    Some(_) => "project role".to_owned(),
                    None => format!("global role ({global})"),
                },
                role: listed.role.as_str(),
                user: listed.user,
                options,
            }
        })
        .collect();
    Ok(RolesSection {
        hide_inactive: hide,
        results: RolesResults {
            project: project.to_owned(),
            csrf: session.csrf.clone(),
            links: session.roles.is_global_admin(),
            hide_inactive: hide,
            rows,
        },
    })
}

/// What the page says after a role is set or cleared.
pub(crate) fn message(request: &WebRequest, project: &str) -> Option<String> {
    let user = request.query("role_user")?;
    Some(match request.query("role_set") {
        Some(role) => format!("Set the role of {user} on {project} to {role}."),
        None => format!("Cleared the role of {user} on {project}: their global role applies."),
    })
}

/// `POST /admin/projects/{name}/roles`: `user`, and `role`, a project role,
/// or empty to clear it.
pub(crate) fn set(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    project: &str,
) -> Result<Response, WebError> {
    // Roles are set by people, never an admin token (JD-148 AMD01-D-02).
    super::users::user_of(session)?;
    let user = request.form("user").unwrap_or("").trim();
    let text = request.form("role").unwrap_or("").trim();
    let back = (
        format!("/admin/projects/{project}"),
        format!("Back to project {project}"),
    );
    let refused = |e: &store::Error| refused_with_link(e, &back.0, &back.1);
    // Not one's own (JD-148 AMD02-D-03).
    session
        .admin
        .refuse_self_change(user, SelfChange::ProjectRole)
        .map_err(|e| refused(&e))?;
    let role = if text.is_empty() {
        None
    } else {
        Some(
            text.parse::<Role>()
                .map_err(|message| refused(&store::Error::invalid("role", message)))?,
        )
    };
    let set = store
        .set_project_role(session.admin.name(), project, user, role)
        .map_err(|e| refused(&e))?;
    Ok(redirect(&link(
        &back.0,
        &[
            ("role_user", Some(&set.user)),
            ("role_set", role.map(Role::as_str)),
        ],
    )))
}
