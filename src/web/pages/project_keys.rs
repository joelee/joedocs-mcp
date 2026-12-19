//! A project's API keys section (JD-148 D-03): its admins see the keys
//! with grants on it, remove a grant, and grant a key, chosen by name from
//! every live key, or change its permission. The Keys pages and the key
//! pages stay the global admin's.

use axum::response::Response;

use super::super::{WebError, WebRequest, redirect};
use super::{link, refused_with_link};
use crate::auth::Grant;
use crate::store::{self, Store};

/// The section, for a project's admins.
pub(crate) struct KeysSection {
    /// The live keys with a grant on the project: name and permission.
    pub(crate) granted: Vec<(String, String)>,
    /// The names of every live key, for Grant a key.
    pub(crate) names: Vec<String>,
}

/// The section of `project`.
///
/// # Errors
///
/// Returns database errors.
pub(crate) fn section(store: &Store, project: &str) -> Result<KeysSection, WebError> {
    let live: Vec<_> = store
        .keys()
        .map_err(|e| WebError::from_store(&e))?
        .into_iter()
        .filter(|key| key.revoked_at.is_none())
        .collect();
    let granted = live
        .iter()
        .filter_map(|key| {
            let grant = key.grants.iter().find(|g| g.project == project)?;
            Some((key.name.clone(), grant.permission.to_string()))
        })
        .collect();
    Ok(KeysSection {
        granted,
        names: live.into_iter().map(|key| key.name).collect(),
    })
}

/// What the page says after a grant or its removal.
pub(crate) fn message(request: &WebRequest, project: &str) -> Option<String> {
    if let Some(key) = request.query("granted_key") {
        return Some(format!("Granted API key {key} on project {project}."));
    }
    request
        .query("ungranted_key")
        .map(|key| format!("Removed the grant of API key {key} on project {project}."))
}

/// `POST /admin/projects/{name}/keys`: `key` and `permission`; granting a
/// key the project has already changes its permission.
pub(crate) fn grant(
    store: &mut Store,
    request: &WebRequest,
    project: &str,
) -> Result<Response, WebError> {
    let key = request.form("key").unwrap_or("").trim();
    let permission = request.form("permission").unwrap_or("").trim();
    let back = back(project);
    let grant = format!("{project}:{permission}")
        .parse::<Grant>()
        .map_err(|message| {
            refused_with_link(&store::Error::invalid("grant", message), &back.0, &back.1)
        })?;
    store
        .grant(key, &[grant])
        .map_err(|e| refused_with_link(&e, &back.0, &back.1))?;
    Ok(redirect(&link(
        &format!("/admin/projects/{project}"),
        &[("granted_key", Some(key))],
    )))
}

/// `POST /admin/projects/{name}/keys/remove`: `key`.
pub(crate) fn ungrant(
    store: &mut Store,
    request: &WebRequest,
    project: &str,
) -> Result<Response, WebError> {
    let key = request.form("key").unwrap_or("").trim();
    let back = back(project);
    store
        .ungrant(key, &[project.to_owned()])
        .map_err(|e| refused_with_link(&e, &back.0, &back.1))?;
    Ok(redirect(&link(
        &format!("/admin/projects/{project}"),
        &[("ungranted_key", Some(key))],
    )))
}

/// The link back to the project's page.
fn back(project: &str) -> (String, String) {
    (
        format!("/admin/projects/{project}"),
        format!("Back to project {project}"),
    )
}
