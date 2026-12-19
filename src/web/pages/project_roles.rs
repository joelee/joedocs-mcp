//! A project's Roles section (JD-148 REQ-05): its admins see the role of
//! every user who is not a global admin (Q-56), where it comes from, and
//! set a project role or clear it, back to the user's global role.

use axum::response::Response;

use super::super::{Session, WebError, WebRequest, redirect};
use super::{link, refused_with_link};
use crate::store::{self, Role, Store};

/// The section, for a project's admins.
pub(crate) struct RolesSection {
    pub(crate) rows: Vec<RoleRow>,
}

/// One user in the section.
pub(crate) struct RoleRow {
    pub(crate) user: String,
    /// Their effective role on the project.
    pub(crate) role: &'static str,
    /// Where it comes from: their global role, or a project role.
    pub(crate) from: String,
    /// The form's choices, as `(value, label, selected)`: the global role
    /// (an empty value, which clears the project role), then each role.
    pub(crate) options: Vec<(&'static str, String, bool)>,
}

/// The section of `project`.
///
/// # Errors
///
/// Returns database errors.
pub(crate) fn section(store: &Store, project: &str) -> Result<RolesSection, WebError> {
    let rows = store
        .project_roles(project)
        .map_err(|e| WebError::from_store(&e))?
        .into_iter()
        .map(|listed| {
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
    Ok(RolesSection { rows })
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
    let user = request.form("user").unwrap_or("").trim();
    let text = request.form("role").unwrap_or("").trim();
    let back = (
        format!("/admin/projects/{project}"),
        format!("Back to project {project}"),
    );
    let refused = |e: &store::Error| refused_with_link(e, &back.0, &back.1);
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
