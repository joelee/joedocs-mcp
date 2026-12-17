//! Writing in the web interface (JD-141): the editor's preview, the edit
//! page, and the one permission check every write by a user asks.

use askama::Template;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, WebState, redirect, render};
use super::document::{href, refused, render_markdown, render_project_file, with_pele_policy};
use super::{Chrome, Section, actor, link};
use crate::document::front_matter;
use crate::store::{self, DocumentInfo, Store};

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

// --- The edit page (JD-141 REQ-08) -------------------------------------------

/// Whether `session` may edit `document` here: [`may_write`] on its
/// project, and its type among the editable types (D-08).
///
/// # Errors
///
/// As [`may_write`], and `403 forbidden` for a type outside
/// `documents.editable_types`.
pub(crate) fn may_edit(
    state: &WebState,
    session: &Session,
    document: &DocumentInfo,
) -> Result<(), WebError> {
    may_write(session, &document.project)?;
    if !state.options.editable_types.contains(&document.doc_type) {
        return Err(WebError::forbidden(format!(
            "Documents of type \"{}\" cannot be edited in the browser: the server's documents.editable_types does not list it.",
            document.doc_type
        )));
    }
    Ok(())
}

/// The edit page's address for `id` and `file`.
pub(crate) fn edit_href(id: &str, file: Option<&str>) -> String {
    link(&format!("/admin/documents/{id}/edit"), &[("file", file)])
}

/// The edit page (`templates/document_edit.html`).
#[derive(Template)]
#[template(path = "document_edit.html")]
struct EditPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    /// The file edited, for a file other than the main one.
    file: Option<&'a str>,
    /// The document revision the page was opened at, sent back as
    /// `revision` so a later write is a conflict (D-07).
    revision: u64,
    editor: Editor<'a>,
    /// The tags, comma-separated.
    tags: String,
    /// The statuses offered, the current one first; empty for a file other
    /// than the main one, which has no status field.
    statuses: Vec<String>,
    /// The status chosen.
    status: &'a str,
    summary: &'a str,
    error: Option<String>,
    /// Whether the save was refused as a conflict, which links to the diff.
    conflict: bool,
    /// The diff of the file from the revision shown, which the conflict
    /// and the change warning link to (D-07).
    diff_href: String,
    /// The document's live stream, for the warning a change shows.
    stream: String,
    back_href: String,
    max_bytes: usize,
}

/// What an edit page shows in its fields.
struct EditForm<'a> {
    revision: u64,
    content: &'a str,
    tags: String,
    status: &'a str,
    summary: &'a str,
}

/// The statuses the edit page offers `document`: with the status workflow
/// on, its current status and the ones it may go to; off, every status.
fn status_choices(store: &Store, document: &DocumentInfo) -> Vec<String> {
    let settings = store.settings();
    if settings.status_workflow.enabled {
        std::iter::once(document.status.clone())
            .chain(store.status_choices(&document.doc_type, &document.status))
            .collect()
    } else {
        settings.statuses.clone()
    }
}

fn edit_form_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    (document, file): (&DocumentInfo, Option<&str>),
    form: &EditForm<'_>,
    refusal: Option<&WebError>,
) -> Response {
    let action = format!("/admin/documents/{}/edit", document.id);
    let variant = file.map(|f| format!("?file={f}")).unwrap_or_default();
    let editor = Editor::new(
        "document-text",
        if file.is_some() { "File text" } else { "Text" },
        form.content,
        &document.project,
        &action,
        &variant,
    )
    .of_document(&document.id);
    let conflict = refusal.is_some_and(|r| r.status == StatusCode::CONFLICT);
    let page = EditPage {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        document,
        file,
        revision: form.revision,
        editor,
        tags: form.tags.clone(),
        statuses: if file.is_none() {
            status_choices(store, document)
        } else {
            Vec::new()
        },
        status: form.status,
        summary: form.summary,
        // A conflict names what happened in the page's words; the store's
        // message asks to read again, which the link below does.
        error: refusal.map(|r| {
            if conflict {
                format!(
                    "{} changed since you opened this page at revision {}.",
                    document.id, form.revision
                )
            } else {
                r.message.clone()
            }
        }),
        conflict,
        diff_href: link(
            &format!("/admin/documents/{}/diff", document.id),
            &[("from", Some(&form.revision.to_string())), ("file", file)],
        ),
        stream: format!("/admin/documents/{}/stream", document.id),
        back_href: href(&document.id, file, None, false),
        max_bytes: state.content_limit.max(super::super::BODY_LIMIT),
    };
    render(refusal.map_or(StatusCode::OK, |r| r.status), &page)
}

/// The latest text of `file` (the main file for `None`) of `id`: its
/// front matter fields and body.
fn latest(
    store: &Store,
    id: &str,
    file: Option<&str>,
) -> Result<(DocumentInfo, front_matter::Fields, String), WebError> {
    let fetched = match file {
        Some(file) => store.get_file(id, file, None),
        None => store.get(id, None),
    }
    .map_err(|e| refused(&e))?;
    let parsed = front_matter::parse(&fetched.markdown)
        .map_err(|e| WebError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.0))?;
    let body = parsed.body.to_owned();
    Ok((fetched.document, parsed.fields, body))
}

/// The tags of `fields`, as the edit page's field shows them.
fn tags_text(fields: &front_matter::Fields) -> String {
    fields
        .get("tags")
        .and_then(serde_json::Value::as_array)
        .map(|tags| {
            tags.iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// The tags in the edit page's field: comma-separated, trimmed, each once.
fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !tags.iter().any(|t| t == tag) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

/// `GET /admin/documents/{id}/edit[?file=]`: the edit page of a file's
/// latest revision (JD-141 REQ-08).
pub(crate) fn edit_page(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let file = request.query("file").filter(|f| !f.is_empty());
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    may_edit(state, session, &document)?;
    let (document, fields, body) = latest(store, &document.id, file)?;
    let form = EditForm {
        revision: document.revision,
        content: &body,
        tags: tags_text(&fields),
        status: &document.status,
        summary: "",
    };
    Ok(edit_form_page(
        store,
        state,
        session,
        (&document, file),
        &form,
        None,
    ))
}

/// `POST /admin/documents/{id}/edit` with `revision`, `content`, `tags`,
/// `status` (the main file only), `summary` and an optional `file`: saves
/// them in one revision, then shows the file's page. A refusal shows the
/// edit page again with the text kept; a conflict links to the diff
/// (D-07).
pub(crate) fn edit(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let file = request.form("file").filter(|f| !f.is_empty());
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    may_edit(state, session, &document)?;
    let text = request.form("revision").unwrap_or("").trim();
    let revision = text.parse::<u64>().map_err(|_| {
        WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("`revision` must be a revision number, not \"{text}\""),
        )
    })?;
    let content = request.form("content").unwrap_or("").replace("\r\n", "\n");
    let tags_field = request.form("tags").unwrap_or("");
    let status = request.form("status").unwrap_or("").trim();
    let summary = request.form("summary").unwrap_or("").trim();
    let saved = save(
        store,
        session,
        (&document, file),
        revision,
        (&content, tags_field, status, summary),
    );
    match saved {
        Ok(changed) => Ok(redirect(&link(
            &format!("/admin/documents/{}", changed.id),
            &[("file", file), ("done", Some("edited"))],
        ))),
        Err(refusal) => {
            let form = EditForm {
                revision,
                content: &content,
                tags: tags_field.to_owned(),
                status: if status.is_empty() {
                    &document.status
                } else {
                    status
                },
                summary,
            };
            let page = edit_form_page(
                store,
                state,
                session,
                (&document, file),
                &form,
                Some(&refusal),
            );
            Err(refusal.with_page(page))
        }
    }
}

/// Writes the edit page's fields: the body, and the tags and the status
/// when they changed, in one revision with `summary`.
fn save(
    store: &mut Store,
    session: &Session,
    (document, file): (&DocumentInfo, Option<&str>),
    revision: u64,
    (content, tags, status, summary): (&str, &str, &str, &str),
) -> Result<store::Changed, WebError> {
    let (_, fields, _) = latest(store, &document.id, file)?;
    let mut set = front_matter::Fields::new();
    let tags = parse_tags(tags);
    let before: Vec<String> = parse_tags(&tags_text(&fields));
    if tags != before {
        set.insert("tags".to_owned(), tags.into());
    }
    if file.is_none() && !status.is_empty() && status != document.status {
        set.insert("status".to_owned(), status.into());
    }
    let summary = Some(summary).filter(|s| !s.is_empty());
    let actor = actor(session);
    match file {
        Some(file) => store.update_file(
            &actor,
            &document.id,
            file,
            content,
            &set,
            Some(revision),
            summary,
        ),
        None => store.update(
            &actor,
            store::Update {
                id: document.id.clone(),
                content: content.to_owned(),
                expected_revision: revision,
                front_matter: set,
                summary: summary.map(str::to_owned),
            },
        ),
    }
    .map_err(|e| WebError::from_store(&e))
}
