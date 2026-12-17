//! Writing in the web interface (JD-141): the editor's preview, and the
//! one permission check every write by a user asks.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};

use super::super::{Session, WebError, WebRequest, WebState};
use super::document::{render_markdown, render_project_file};
use crate::store::Store;

/// The header that says whether a preview needs the diagram renderer
/// (Pele), so the page loads it only then (JD-141 REQ-05).
pub(crate) const NEEDS_PELE_HEADER: &str = "x-joedocs-needs-pele";

/// Whether `session` may write in `project` from the web interface
/// (JD-141 D-06): a signed-in user, on a project the session views. Every
/// write by a user, and every control that offers one, asks here, so the
/// roles can narrow it in one place.
///
/// # Errors
///
/// `403 user_required` for an admin token's session, and `403 forbidden`
/// for a project outside the session's project set.
pub(crate) fn may_write(session: &Session, project: &str) -> Result<(), WebError> {
    if session.admin.user().is_none() {
        return Err(super::users::user_required());
    }
    if !session.view.covers(project) {
        return Err(WebError::forbidden(
            "This project is outside your project set: switch to a set that has it, or to All Projects.",
        ));
    }
    Ok(())
}

/// `POST /admin/preview`: `content` rendered as the page of `document`
/// (and `file`) would render it, or, without a document, as `project`'s
/// own files are, as an HTML fragment (JD-141 REQ-05). Audited only when
/// refused.
pub(crate) fn preview(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let project = request
        .form("project")
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "Say which project the text is for (project).",
            )
        })?;
    let known = store.projects().map_err(|e| WebError::from_store(&e))?;
    if !known.iter().any(|p| p.name == project) {
        return Err(WebError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("No project is named {project}."),
        ));
    }
    may_write(session, project)?;
    let content = request.form("content").unwrap_or_default();
    let rendered = match request.form("document").filter(|d| !d.is_empty()) {
        Some(id) => {
            let document = store
                .get(id, None)
                .map_err(|e| WebError::from_store(&e))?
                .document;
            if document.project != project {
                return Err(WebError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    format!("{id} is not in {project}."),
                ));
            }
            render_markdown(store, state, &document, content)
        }
        None => render_project_file(store, state, project, content),
    };
    let mut response = (StatusCode::OK, rendered.html).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        NEEDS_PELE_HEADER,
        HeaderValue::from_static(if rendered.needs_pele { "true" } else { "false" }),
    );
    Ok(response)
}
