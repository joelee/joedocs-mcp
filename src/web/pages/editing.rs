//! Writing in the web interface (JD-141): the editor's preview, and the
//! one permission check every write by a user asks.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};

use super::super::{Session, WebError, WebRequest, WebState};
use super::document::{render_markdown, render_project_file, with_pele_policy};
use crate::store::Store;

/// One Markdown editor on a page (`templates/markdown_editor.html`,
/// `editor.js`; JD-141 REQ-06): its text area, and what its preview and
/// draft need.
pub(crate) struct Editor<'a> {
    /// The text area's `id`, which its label and toolbar name.
    pub(crate) id: &'a str,
    /// The form field the text is sent as.
    pub(crate) name: &'a str,
    /// The text area's label.
    pub(crate) label: &'a str,
    /// The text the page opens with.
    pub(crate) content: &'a str,
    /// The project whose links the preview resolves.
    pub(crate) project: &'a str,
    /// The document whose page the preview renders as, if it has one yet.
    pub(crate) document: Option<&'a str>,
    /// Where the draft is kept in the browser (D-12):
    /// `joedocs-draft:<form action>`, with `?reply_to=<ID>` for a reply.
    pub(crate) draft: String,
    /// The text area's height in lines.
    pub(crate) rows: u32,
}

impl<'a> Editor<'a> {
    /// The editor of the form posted to `action`, its draft kept under that
    /// action and `variant` (such as `?reply_to=JD-1-2`), its text sent as
    /// `content`.
    pub(crate) fn new(
        id: &'a str,
        label: &'a str,
        content: &'a str,
        project: &'a str,
        action: &str,
        variant: &str,
    ) -> Self {
        Self {
            id,
            name: "content",
            label,
            content,
            project,
            document: None,
            draft: format!("joedocs-draft:{action}{variant}"),
            rows: 16,
        }
    }

    /// The editor, its preview rendered as `document`'s page.
    pub(crate) const fn of_document(mut self, document: &'a str) -> Self {
        self.document = Some(document);
        self
    }

    /// The editor, `rows` lines high.
    pub(crate) const fn rows(mut self, rows: u32) -> Self {
        self.rows = rows;
        self
    }
}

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

/// `result`, a page with an editor, or a refused form's page that shows
/// it again, with the policy the preview's diagrams need (JD-141 REQ-05).
pub(crate) fn with_editor_policy(
    result: Result<Response, WebError>,
    state: &WebState,
) -> Result<Response, WebError> {
    result
        .map(|page| with_pele_policy(page, state))
        .map_err(|refusal| refusal.map_page(|page| with_pele_policy(page, state)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_editor_keeps_its_draft_under_its_form_action() {
        let editor = Editor::new(
            "t",
            "Text",
            "Hi",
            "joedocs",
            "/admin/documents/JD-1/comments",
            "",
        )
        .of_document("JD-1")
        .rows(10);
        assert_eq!(editor.draft, "joedocs-draft:/admin/documents/JD-1/comments");
        assert_eq!(editor.document, Some("JD-1"));
        assert_eq!((editor.name, editor.rows), ("content", 10));
        let reply = Editor::new("t", "Text", "", "joedocs", "/a", "?reply_to=JD-1-2");
        assert_eq!(reply.draft, "joedocs-draft:/a?reply_to=JD-1-2");
        assert_eq!(reply.document, None);
    }
}
