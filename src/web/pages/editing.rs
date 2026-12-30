//! Writing in the web interface (JD-141): the editor's preview, the edit
//! page, and the one permission check every write by a user asks.

use askama::Template;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};

use super::super::assets::{self, Urls};
use super::super::markdown::escape;
use super::super::{Session, WebError, WebRequest, WebState, redirect, render};
use super::document::{
    highlight_src, href, refused, render_markdown, render_project_file, with_pele_policy,
};
use super::upload::{Dialog, Place, Uploaded};
use super::{Chrome, Section, actor, link};
use crate::document::{front_matter, questions};
use crate::store::{self, Capability, DocumentInfo, ProjectFile, ProjectWrite, Store};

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
    /// Which document text a save replaces, so that the preview checks the
    /// markers of its questions as the save will (JD-179 D-07); none for a
    /// text that is no document's.
    pub(crate) replaces: Option<Replaces<'a>>,
    /// Where the draft is kept in the browser ([`draft_key`], JD-141
    /// AMD01-D-01).
    pub(crate) draft: String,
    /// The form's concurrency token the draft is written against
    /// (AMD01-D-01): the revision a page opened at, a comment's `shown`
    /// hash, or empty where the form has none.
    pub(crate) base: String,
    /// Where the page's text comes from, which says how it is kept as the
    /// draft.
    pub(crate) origin: Origin,
    /// The diff page of the text, without its `from`, which a stale
    /// draft's notice links from the draft's base (AMD01-D-03); none where
    /// the base is not a revision.
    pub(crate) diff: Option<String>,
    /// On the create page, the draft key without its project's name: the
    /// page keeps a draft per project (JD-141 AMD02-D-01).
    pub(crate) projects: Option<String>,
    /// The text area's height in lines.
    pub(crate) rows: u32,
    /// Whether the text must not be empty.
    pub(crate) required: bool,
    /// Whether the text area takes focus when the page opens.
    pub(crate) autofocus: bool,
}

/// The document text that an editor's text takes the place of.
#[derive(Clone, Copy)]
pub(crate) enum Replaces<'a> {
    /// None: it is a new document's, or a new file's.
    Nothing,
    /// The stored text of the editor's document: of this file, or of the
    /// main one.
    Stored(Option<&'a str>),
}

impl<'a> Replaces<'a> {
    /// As the editor's `data-checks` and the preview's `checks` say it.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Nothing => "new",
            Self::Stored(_) => "stored",
        }
    }

    /// The file it names.
    pub(crate) const fn file(&self) -> Option<&'a str> {
        match self {
            Self::Nothing => None,
            Self::Stored(file) => *file,
        }
    }
}

/// The key `session`'s draft of the form posted to `action` is kept under
/// in the browser (JD-141 AMD01-D-01):
/// `joedocs-draft:v2:<user>:<action><variant>`, where `variant` is such as
/// `?reply_to=JD-1-2` or `?file=log`. The user's name keeps one user's
/// drafts from another's on a shared browser; signing out removes them
/// all.
pub(crate) fn draft_key(session: &Session, action: &str, variant: &str) -> String {
    format!(
        "joedocs-draft:v2:{}:{action}{variant}",
        session.admin.name()
    )
}

/// The send ID a form's editor set in `draft_sent` (JD-141 AMD03-D-04):
/// 1 to 64 ASCII letters, digits and `-`; anything else is none. The
/// result page's address carries it as `sent`, so that the page removes
/// only the draft its own send marked. It is not a secret.
pub(crate) fn send_id(value: Option<&str>) -> Option<&str> {
    value.filter(|v| {
        (1..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Where an editor's text comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// What is stored, or an empty text: a kept draft comes back over it.
    Stored,
    /// A refused save: kept as the draft at once (JD-141 AMD01-D-02).
    Refused,
    /// An uploaded file: kept as the draft at once, but never over a
    /// different draft without the user's choice (JD-159 AMD01-D-09).
    Uploaded,
}

impl Origin {
    /// The editor's attribute that tells `editor.js`.
    pub(crate) const fn attribute(self) -> &'static str {
        match self {
            Self::Stored => "",
            Self::Refused => " data-draft-keep",
            Self::Uploaded => " data-draft-uploaded",
        }
    }
}

impl<'a> Editor<'a> {
    /// The editor of a form, its draft kept under `draft` ([`draft_key`]),
    /// its text sent as `content`.
    pub(crate) fn new(
        id: &'a str,
        label: &'a str,
        content: &'a str,
        project: &'a str,
        draft: String,
    ) -> Self {
        Self {
            id,
            name: "content",
            label,
            content,
            project,
            document: None,
            replaces: None,
            draft,
            base: String::new(),
            origin: Origin::Stored,
            diff: None,
            projects: None,
            rows: 16,
            required: true,
            autofocus: true,
        }
    }

    /// The editor, its preview rendered as `document`'s page.
    pub(crate) const fn of_document(mut self, document: &'a str) -> Self {
        self.document = Some(document);
        self
    }

    /// The editor of a document's text, which takes the place of `replaces`.
    pub(crate) const fn replacing(mut self, replaces: Replaces<'a>) -> Self {
        self.replaces = Some(replaces);
        self
    }

    /// The editor, its text allowed to be empty.
    pub(crate) const fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    /// The editor, leaving the page's focus to another field.
    pub(crate) const fn unfocused(mut self) -> Self {
        self.autofocus = false;
        self
    }

    /// The editor, `rows` lines high.
    pub(crate) const fn rows(mut self, rows: u32) -> Self {
        self.rows = rows;
        self
    }

    /// The editor, its draft written against `base`.
    pub(crate) fn based_on(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    /// The editor, its stale draft's changes shown by the diff page `diff`
    /// (without `from`).
    pub(crate) fn diffs_at(mut self, diff: String) -> Self {
        self.diff = Some(diff);
        self
    }

    /// The editor of the create page, its drafts kept per project under
    /// `prefix` and the project's name (AMD02-D-01).
    pub(crate) fn drafts_per_project(mut self, prefix: String) -> Self {
        self.projects = Some(prefix);
        self
    }

    /// The editor of a page that shows a refused save when `refused`: its
    /// text is kept as the draft at once.
    pub(crate) const fn refused(mut self, refused: bool) -> Self {
        if refused {
            self.origin = Origin::Refused;
        }
        self
    }

    /// The editor of a page that shows an uploaded file's text when
    /// `uploaded`.
    pub(crate) const fn uploaded(mut self, uploaded: bool) -> Self {
        if uploaded {
            self.origin = Origin::Uploaded;
        }
        self
    }
}

/// The header that says whether a preview needs the diagram renderer
/// (Pele), so the page loads it only then (JD-141 REQ-05).
pub(crate) const NEEDS_PELE_HEADER: &str = "x-joedocs-needs-pele";
/// The preview's header naming highlight.js's address when the preview
/// has code for it (JD-141 amendment 01 D-09); absent otherwise.
pub(crate) const HIGHLIGHT_SRC_HEADER: &str = "x-joedocs-highlight-src";

/// Whether `session` may write in `project` from the web interface
/// (JD-141 D-06): [`may`] with [`Capability::Write`].
///
/// # Errors
///
/// As [`may`].
pub(crate) fn may_write(session: &Session, project: &str) -> Result<(), WebError> {
    may(session, project, Capability::Write)
}

/// Whether `session` may change what `capability` names in `project`
/// from the web interface: a signed-in user, on a project the session
/// views, with a role that has it (JD-148 REQ-02). Every write by a user,
/// and every control that offers one, asks here.
///
/// # Errors
///
/// `403 user_required` for an admin token's session, `404` for a project
/// hidden from the person (as for no project; JD-148 REQ-03), `403
/// forbidden` for a project outside the session's project set, and `403
/// role_required` for a role without it (D-08).
pub(crate) fn may(
    session: &Session,
    project: &str,
    capability: Capability,
) -> Result<(), WebError> {
    sees(session, project)?;
    if !session.view.covers(project) {
        return Err(WebError::forbidden(
            "This project is outside your project set: switch to a set that has it, or to All Projects.",
        ));
    }
    allows(session, project, capability)
}

/// As [`may`], in the session's project set or not: what a person does on
/// a document opened by its address, such as a comment, a status change or
/// resolving its attention flag (JD-159 AMD03-D-05).
///
/// # Errors
///
/// As [`may`], but for the project set's `403 forbidden`.
pub(crate) fn may_in_any_set(
    session: &Session,
    project: &str,
    capability: Capability,
) -> Result<(), WebError> {
    sees(session, project)?;
    allows(session, project, capability)
}

/// A signed-in user, and a project not hidden from them.
fn sees(session: &Session, project: &str) -> Result<(), WebError> {
    if session.admin.user().is_none() {
        return Err(super::users::user_required());
    }
    if !session.view.sees(project) {
        return Err(WebError::from_store(&store::Error::ProjectNotFound(
            project.to_owned(),
        )));
    }
    Ok(())
}

/// A role on `project` that has `capability`.
fn allows(session: &Session, project: &str, capability: Capability) -> Result<(), WebError> {
    if !session.roles.allows(project, capability) {
        return Err(super::super::role_required(capability, Some(project)));
    }
    Ok(())
}

/// Whether `session` may do what `capability` names on some project: a
/// signed-in user with a role that has it (JD-159 AMD02-D-03).
fn may_somewhere(session: &Session, capability: Capability) -> Result<(), WebError> {
    if session.admin.user().is_none() {
        return Err(super::users::user_required());
    }
    if !session.roles.allows_anywhere(capability) {
        return Err(super::super::role_required(capability, None));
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
/// own files are, as an HTML fragment (JD-141 REQ-05). The create page may
/// ask before a project is chosen: its wiki links are then unresolved
/// (JD-159 AMD02-REQ-01). With `checks`, `new` or `stored`, the text is a
/// document's, and the preview starts with why a save will be refused, if it
/// will ([`refusal_ahead`]). Audited only when refused.
pub(crate) fn preview(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let project = request.form("project").filter(|p| !p.is_empty());
    let document = request.form("document").filter(|d| !d.is_empty());
    // The comment page's preview is the least of the editors' (JD-148).
    if let Some(project) = project {
        let known = super::view::projects(store, session)?;
        if !known.iter().any(|p| p.name == project) {
            return Err(WebError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("No project is named {project}."),
            ));
        }
        // A document is commented on outside the project set too.
        if document.is_some() {
            may_in_any_set(session, project, Capability::Comment)?;
        } else {
            may(session, project, Capability::Comment)?;
        }
    } else {
        may_somewhere(session, Capability::Comment)?;
    }
    let content = request.form("content").unwrap_or_default();
    let rendered = match (document, project) {
        (Some(_), None) => {
            return Err(WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "Say which project the document is in (project).",
            ));
        }
        (Some(id), Some(project)) => {
            // A document in a project hidden from the person, live or
            // archived, answers as a missing one, before it is read
            // (JD-148 AMD01-REQ-04).
            let hidden = store
                .document_project(id)
                .map_err(|e| WebError::from_store(&e))?
                .is_some_and(|p| !session.view.sees(&p));
            if hidden {
                return Err(WebError::from_store(&crate::store::Error::NotFound(
                    id.to_owned(),
                )));
            }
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
            render_markdown(store, state, &session.view, &document, content)
        }
        (None, project) => render_project_file(store, state, &session.view, project, content),
    };
    let highlight = highlight_src(&rendered);
    let ahead = refusal_ahead(store, request, document, content);
    let mut response = (StatusCode::OK, ahead + &rendered.html).into_response();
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
    if let Some(src) = highlight {
        headers.insert(HIGHLIGHT_SRC_HEADER, HeaderValue::from_static(src));
    }
    Ok(response)
}

/// Why saving `content` will be refused, as a notice, when a question's
/// marker in it has a mistake that the text it replaces does not have
/// (JD-179 D-07); else nothing. `document` was checked to be the person's to
/// see.
fn refusal_ahead(
    store: &Store,
    request: &WebRequest,
    document: Option<&str>,
    content: &str,
) -> String {
    let before = match (request.form("checks"), document) {
        (Some("new"), _) => None,
        (Some("stored"), Some(id)) => {
            let file = request.form("file").filter(|f| !f.is_empty());
            // A save finds out by itself that the file is gone.
            latest(store, id, file).ok().map(|(_, _, body)| body)
        }
        _ => return String::new(),
    };
    match questions::check(before.as_deref(), &content.replace("\r\n", "\n")) {
        Ok(()) => String::new(),
        Err(refusal) => format!(
            "<p class=\"notice error editor-mistake\">Saving this text will be refused: {}.</p>\n",
            escape(&refusal.to_string())
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// JD-141 AMD03-D-04: a send ID is 1 to 64 ASCII letters, digits and
    /// `-`; anything else is none.
    #[test]
    fn send_ids_are_short_and_plain() {
        let longest = "a".repeat(64);
        for id in ["0123456789abcdef0123456789abcdef", "A-1", longest.as_str()] {
            assert_eq!(send_id(Some(id)), Some(id), "{id}");
        }
        let long = "a".repeat(65);
        for id in [
            "",
            " ",
            "a b",
            "a&done=created",
            "é",
            "a_b",
            "a\n",
            long.as_str(),
        ] {
            assert_eq!(send_id(Some(id)), None, "{id:?}");
        }
        assert_eq!(send_id(None), None);
    }

    /// JD-147 MED-05: tags keep their first-seen order, without repeats,
    /// in linear time: 200 000 short tags, half of them repeats, parse at
    /// once (the quadratic parse took minutes).
    #[test]
    fn tags_parse_in_first_seen_order_in_linear_time() {
        assert_eq!(parse_tags(" b, a ,, b, c, a "), ["b", "a", "c"]);
        let text = (0..200_000)
            .map(|n| format!("t{}", n % 100_000))
            .collect::<Vec<_>>()
            .join(",");
        let started = std::time::Instant::now();
        let tags = parse_tags(&text);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(tags.len(), 100_000);
        assert_eq!((tags[0].as_str(), tags[99_999].as_str()), ("t0", "t99999"));
    }

    #[test]
    fn an_editor_keeps_its_draft_under_the_key_it_is_given() {
        let editor = Editor::new("t", "Text", "Hi", "joedocs", "k".to_owned())
            .of_document("JD-1")
            .rows(10)
            .based_on("7")
            .refused(true);
        assert_eq!(editor.draft, "k");
        assert_eq!(
            (editor.base.as_str(), editor.origin.attribute()),
            ("7", " data-draft-keep")
        );
        assert_eq!(editor.document, Some("JD-1"));
        assert_eq!((editor.name, editor.rows), ("content", 10));
        let plain = Editor::new("t", "Text", "", "joedocs", String::new());
        assert_eq!((plain.base.as_str(), plain.origin.attribute()), ("", ""));
        assert_eq!(plain.document, None);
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

/// Whether `session` may add a file to `document` in the browser (JD-159
/// REQ-04): [`may_edit`], and a multi-file document. The store would
/// convert a single-file one first, which is a project admin's action
/// (AMD03-D-01).
///
/// # Errors
///
/// As [`may_edit`], and `400 invalid_argument` for a single-file document.
pub(crate) fn may_add_file(
    state: &WebState,
    session: &Session,
    document: &DocumentInfo,
) -> Result<(), WebError> {
    may_edit(state, session, document)?;
    if !document.multifile {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!(
                "{} is a single-file document from before 0.7.0, which cannot take more files: a project admin converts it first",
                document.id
            ),
        ));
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
    /// The document's latest revision, which the conflict notice offers
    /// to save against once seen (AMD01-D-03).
    latest: u64,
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

/// The statuses the edit page offers `document`: its current status, then
/// the ones Change status offers (JD-156 AMD01-D-04).
fn status_choices(store: &Store, document: &DocumentInfo) -> Vec<String> {
    std::iter::once(document.status.clone())
        .chain(store.status_choices(&document.doc_type, &document.status))
        .collect()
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
        draft_key(session, &action, &variant),
    )
    .of_document(&document.id)
    .replacing(Replaces::Stored(file))
    .based_on(form.revision.to_string())
    .diffs_at(link(
        &format!("/admin/documents/{}/diff", document.id),
        &[("file", file)],
    ))
    .refused(refusal.is_some());
    let conflict = refusal.is_some_and(|r| r.status == StatusCode::CONFLICT);
    let page = EditPage {
        title: &document.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        document,
        file,
        revision: form.revision,
        latest: document.revision,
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
pub(crate) fn parse_tags(text: &str) -> Vec<String> {
    // A set beside the list keeps the parse linear: it runs while the
    // store is locked (JD-147 MED-05).
    let mut seen = std::collections::HashSet::new();
    text.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty() && seen.insert(*t))
        .map(str::to_owned)
        .collect()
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
            &[
                ("file", file),
                ("done", Some("edited")),
                ("sent", send_id(request.form("draft_sent"))),
            ],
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
        // A form older than the main file conflicts below instead.
        let written = fields.get("revision").and_then(serde_json::Value::as_u64);
        if written.is_none_or(|written| written <= revision) {
            store
                .check_offered(&document.doc_type, &document.status, status)
                .map_err(|e| WebError::from_store(&e))?;
        }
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

// --- Create new document (JD-141 REQ-09) ---------------------------------------

/// The create page (`templates/document_new.html`).
#[derive(Template)]
#[template(path = "document_new.html")]
struct NewPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    choices: &'a Choices,
    doc_title: &'a str,
    tags: &'a str,
    /// What an uploaded file filled in (JD-159 AMD01-REQ-05).
    uploaded: Option<&'a Uploaded>,
    /// The upload dialog, open with why a file was refused.
    upload: Option<Dialog>,
    editor: Editor<'a>,
    error: Option<String>,
    max_bytes: usize,
}

/// Why the create page or the new file page is shown: a new one by default.
#[derive(Default)]
pub(crate) struct Shown<'a> {
    /// A Create was refused.
    pub(crate) refusal: Option<&'a WebError>,
    /// A file filled the page in; also after a refused Create of it.
    pub(crate) uploaded: Option<&'a Uploaded>,
    /// A file was refused, which its dialog says.
    pub(crate) file_refusal: Option<&'a WebError>,
}

impl Shown<'_> {
    fn status(&self) -> StatusCode {
        self.refusal
            .or(self.file_refusal)
            .map_or(StatusCode::OK, |r| r.status)
    }
}

/// What the create page shows in its fields.
#[derive(Default)]
pub(crate) struct NewForm<'a> {
    pub(crate) project: &'a str,
    pub(crate) doc_type: &'a str,
    pub(crate) title: &'a str,
    pub(crate) status: &'a str,
    pub(crate) tags: &'a str,
    pub(crate) content: &'a str,
}

/// The statuses a new document of `doc_type` may start in: the workflow's
/// for the type while it is on, else every status.
fn starting_statuses(store: &Store, doc_type: &str) -> Vec<String> {
    let settings = store.settings();
    if settings.status_workflow.enabled {
        settings.status_workflow.initial_for(doc_type).to_vec()
    } else {
        settings.statuses.clone()
    }
}

/// The Project, Type and Status fields of a new document
/// (`templates/new_fields.html`), on the create page.
pub(crate) struct Choices {
    /// The projects the user may write in, by name and title.
    pub(crate) projects: Vec<(String, String)>,
    pub(crate) project: String,
    /// The editable types.
    pub(crate) types: Vec<String>,
    pub(crate) doc_type: String,
    /// The statuses a new document of each editable type may start in,
    /// as JSON for the page's script, and those of the type chosen.
    pub(crate) starts: String,
    /// The server's default status, which a change of type picks when
    /// the new type allows it.
    pub(crate) default_status: String,
    pub(crate) statuses: Vec<String>,
    pub(crate) status: String,
}

/// The choices for a form with this `(project, type, status)`; without a
/// type, the first editable one is chosen.
pub(crate) fn choices(
    store: &Store,
    state: &WebState,
    session: &Session,
    (project, doc_type, status): (&str, &str, &str),
) -> Result<Choices, WebError> {
    let projects = super::view::projects(store, session)?;
    // The projects the user may write in (JD-147 MED-04).
    let projects: Vec<(String, String)> = session
        .view
        .scope(projects)
        .into_iter()
        .filter(|p| may_write(session, &p.name).is_ok())
        .map(|p| (p.name, p.title))
        .collect();
    // A session with one project creates in it unless told otherwise; a
    // project not offered leaves "Choose a project" selected, so the
    // browser never picks one.
    let project = match projects.as_slice() {
        [(only, _)] if project.is_empty() => only.clone(),
        _ if projects.iter().any(|(name, _)| name == project) => project.to_owned(),
        _ => String::new(),
    };
    let types = &state.options.editable_types;
    let starts: std::collections::BTreeMap<&str, Vec<String>> = types
        .iter()
        .map(|t| (t.as_str(), starting_statuses(store, t)))
        .collect();
    let doc_type = match types.first() {
        Some(first) if doc_type.is_empty() => first,
        _ => doc_type,
    };
    let statuses = starting_statuses(store, doc_type);
    let default_status = store.settings().default_status.clone();
    // The status asked for, else the server's default, else the first.
    let status = statuses
        .iter()
        .find(|s| *s == status)
        .or_else(|| statuses.iter().find(|s| **s == default_status))
        .or_else(|| statuses.first())
        .cloned()
        .unwrap_or_default();
    Ok(Choices {
        projects,
        project,
        types: types.clone(),
        doc_type: doc_type.to_owned(),
        starts: serde_json::to_string(&starts).unwrap_or_default(),
        default_status,
        statuses,
        status,
    })
}

pub(crate) fn new_form_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    form: &NewForm<'_>,
    shown: &Shown<'_>,
) -> Result<Response, WebError> {
    let choices = choices(
        store,
        state,
        session,
        (form.project, form.doc_type, form.status),
    )?;
    let editor = Editor::new(
        "document-text",
        "Text",
        form.content,
        &choices.project,
        draft_key(
            session,
            "/admin/documents",
            &format!("?project={}", choices.project),
        ),
    )
    .drafts_per_project(draft_key(session, "/admin/documents", "?project="))
    .replacing(Replaces::Nothing)
    .optional()
    .unfocused()
    .refused(shown.refusal.is_some())
    .uploaded(shown.uploaded.is_some() && shown.refusal.is_none());
    let upload = shown
        .file_refusal
        .map(|refusal| Dialog::document(store, state, form.project).refused(refusal));
    let status = shown.status();
    let page = NewPage {
        title: "New document",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        choices: &choices,
        doc_title: form.title,
        tags: form.tags,
        uploaded: shown.uploaded,
        upload,
        editor,
        error: shown.refusal.map(|r| r.message.clone()),
        max_bytes: state.content_limit.max(super::super::BODY_LIMIT),
    };
    Ok(render(status, &page))
}

/// `GET /admin/documents/new[?project=][&type=]`: the create page, for a
/// signed-in user (JD-141 REQ-09).
pub(crate) fn new_page(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let first_type = state
        .options
        .editable_types
        .first()
        .map_or("", String::as_str);
    let doc_type = request
        .query("type")
        .filter(|t| state.options.editable_types.iter().any(|e| e == t))
        .unwrap_or(first_type);
    let form = NewForm {
        project: request.query("project").unwrap_or(""),
        doc_type,
        ..NewForm::default()
    };
    new_form_page(store, state, session, &form, &Shown::default())
}

/// `POST /admin/documents` with `project`, `type`, `title`, `status`,
/// `tags` and `content`: creates the document as the user, then opens its
/// page. A refusal shows the create page again with the text kept.
pub(crate) fn create(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let field = |key: &str| request.form(key).unwrap_or("").trim();
    let content = request.form("content").unwrap_or("").replace("\r\n", "\n");
    let form = NewForm {
        project: field("project"),
        doc_type: field("type"),
        title: field("title"),
        status: field("status"),
        tags: request.form("tags").unwrap_or(""),
        content: &content,
    };
    let uploaded = Uploaded::of(request);
    match create_document(store, state, session, &form, uploaded.as_ref()) {
        Ok(id) => Ok(redirect(&link(
            &format!("/admin/documents/{id}"),
            &[
                ("done", Some("created")),
                ("sent", send_id(request.form("draft_sent"))),
            ],
        ))),
        Err(refusal) => {
            let shown = Shown {
                refusal: Some(&refusal),
                uploaded: uploaded.as_ref(),
                file_refusal: None,
            };
            let page = new_form_page(store, state, session, &form, &shown)?;
            Err(refusal.with_page(page))
        }
    }
}

/// Checks the create page's fields and creates the document: its ID.
fn create_document(
    store: &mut Store,
    state: &WebState,
    session: &Session,
    form: &NewForm<'_>,
    uploaded: Option<&Uploaded>,
) -> Result<String, WebError> {
    if form.project.is_empty() {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "Choose a project.",
        ));
    }
    may_write(session, form.project)?;
    if !state
        .options
        .editable_types
        .iter()
        .any(|t| t == form.doc_type)
    {
        return Err(WebError::forbidden(format!(
            "Documents of type \"{}\" cannot be created in the browser: the server's documents.editable_types does not list it.",
            form.doc_type
        )));
    }
    let mut front_matter = match uploaded {
        Some(uploaded) => {
            uploaded.front_matter(&Place::new(store, form.project, form.doc_type, None)?)?
        }
        None => front_matter::Fields::new(),
    };
    let tags = parse_tags(form.tags);
    if !tags.is_empty() {
        front_matter.insert("tags".to_owned(), tags.into());
    }
    let created = store
        .create(
            &actor(session),
            store::NewDocument {
                project: form.project.to_owned(),
                doc_type: Some(form.doc_type.to_owned()),
                status: Some(form.status.to_owned()).filter(|s| !s.is_empty()),
                title: form.title.to_owned(),
                content: form.content.to_owned(),
                front_matter,
                summary: None,
                multifile: true,
            },
        )
        .map_err(|e| WebError::from_store(&e))?;
    Ok(created.id)
}

// --- New file (JD-159 REQ-04) --------------------------------------------------

/// The new file page (`templates/file_new.html`).
#[derive(Template)]
#[template(path = "file_new.html")]
struct NewFilePage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    document: &'a DocumentInfo,
    path: &'a str,
    tags: &'a str,
    /// What an uploaded file filled in (JD-159 AMD01-REQ-06).
    uploaded: Option<&'a Uploaded>,
    /// The upload dialog, open with why a file was refused.
    upload: Option<Dialog>,
    editor: Editor<'a>,
    error: Option<String>,
    max_bytes: usize,
}

/// What the new file page shows in its fields.
#[derive(Default)]
pub(crate) struct FileForm<'a> {
    pub(crate) path: &'a str,
    pub(crate) tags: &'a str,
    pub(crate) content: &'a str,
}

pub(crate) fn file_form_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    document: &DocumentInfo,
    form: &FileForm<'_>,
    shown: &Shown<'_>,
) -> Response {
    let action = format!("/admin/documents/{}/files", document.id);
    let editor = Editor::new(
        "document-text",
        "Text",
        form.content,
        &document.project,
        draft_key(session, &action, ""),
    )
    .of_document(&document.id)
    .replacing(Replaces::Nothing)
    .optional()
    .unfocused()
    .refused(shown.refusal.is_some())
    .uploaded(shown.uploaded.is_some() && shown.refusal.is_none());
    let page = NewFilePage {
        title: "New file",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        document,
        path: form.path,
        tags: form.tags,
        uploaded: shown.uploaded,
        upload: shown
            .file_refusal
            .map(|refusal| Dialog::file(store, state, &document.id).refused(refusal)),
        editor,
        error: shown.refusal.map(|r| r.message.clone()),
        max_bytes: state.content_limit.max(super::super::BODY_LIMIT),
    };
    render(shown.status(), &page)
}

/// `GET /admin/documents/{id}/files/new`: the new file page, for who may
/// add one ([`may_add_file`]).
pub(crate) fn new_file_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    may_add_file(state, session, &document)?;
    Ok(file_form_page(
        store,
        state,
        session,
        &document,
        &FileForm::default(),
        &Shown::default(),
    ))
}

/// `POST /admin/documents/{id}/files` with `path`, `tags` and `content`:
/// adds the file as the user, in one revision, then opens it. A refusal
/// shows the page again with the text kept.
pub(crate) fn create_file(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    may_add_file(state, session, &document)?;
    let content = request.form("content").unwrap_or("").replace("\r\n", "\n");
    let form = FileForm {
        path: request.form("path").unwrap_or("").trim(),
        tags: request.form("tags").unwrap_or(""),
        content: &content,
    };
    let uploaded = Uploaded::of(request);
    match add_file(store, session, &document, &form, uploaded.as_ref()) {
        Ok(file) => Ok(redirect(&link(
            &format!("/admin/documents/{}", document.id),
            &[
                ("file", Some(&file)),
                ("done", Some("file-created")),
                ("sent", send_id(request.form("draft_sent"))),
            ],
        ))),
        Err(refusal) => {
            let shown = Shown {
                refusal: Some(&refusal),
                uploaded: uploaded.as_ref(),
                file_refusal: None,
            };
            let page = file_form_page(store, state, session, &document, &form, &shown);
            Err(refusal.with_page(page))
        }
    }
}

/// Adds the file `form` describes to `document`: its path as stored.
fn add_file(
    store: &mut Store,
    session: &Session,
    document: &DocumentInfo,
    form: &FileForm<'_>,
    uploaded: Option<&Uploaded>,
) -> Result<String, WebError> {
    let mut front_matter = match uploaded {
        Some(uploaded) => uploaded.front_matter(&Place::new(
            store,
            &document.project,
            &document.doc_type,
            Some(form.path),
        )?)?,
        None => front_matter::Fields::new(),
    };
    let tags = parse_tags(form.tags);
    if !tags.is_empty() {
        front_matter.insert("tags".to_owned(), tags.into());
    }
    let created = store
        .create_file(
            &actor(session),
            &store::NewFile {
                document_id: document.id.clone(),
                file: form.path.to_owned(),
                content: form.content.to_owned(),
                front_matter,
                expected_revision: None,
                summary: None,
            },
        )
        .map_err(|e| WebError::from_store(&e))?;
    Ok(created.file.unwrap_or_else(|| form.path.to_owned()))
}

// --- Revert (JD-141 REQ-10) ----------------------------------------------------

/// `POST /admin/documents/{id}/revert` with `version`, `revision` (the
/// latest revision the page showed) and a `reason`: makes revision
/// `version` the latest, as `restore_document_version` does, with the
/// reason as the summary (D-05). A document changed since is `409`; the
/// status workflow checks the status it brings back.
pub(crate) fn revert(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    may_write(session, &document.project)?;
    let number = |key: &str| -> Result<u64, WebError> {
        let text = request.form(key).unwrap_or("").trim();
        text.parse::<u64>().map_err(|_| {
            WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                format!("`{key}` must be a revision number, not \"{text}\""),
            )
        })
    };
    let version = number("version")?;
    let revision = number("revision")?;
    let reason = request.form("reason").unwrap_or("").trim();
    let back = format!("/admin/documents/{}", document.id);
    if reason.is_empty() {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "Give a reason for the revert: it is the revision's summary.",
        )
        .with_link("Refused", (&back, "Back to the document"), None));
    }
    let changed = store
        .restore_version(
            &actor(session),
            &document.id,
            version,
            Some(revision),
            Some(reason),
        )
        .map_err(|e| super::refused_with_link(&e, &back, "Back to the document"))?;
    Ok(redirect(&link(
        &format!("/admin/documents/{}", changed.id),
        &[
            ("done", Some("reverted")),
            ("from", Some(&version.to_string())),
        ],
    )))
}

// --- The project file editor (JD-141 REQ-11) -----------------------------------

/// `GET /admin/projects/{name}/edit?file=agents|about`: a project's
/// `AGENTS.md` or `ABOUT.md` in the editor.
#[derive(Template)]
#[template(path = "project_file_edit.html")]
struct ProjectFilePage<'a> {
    title: String,
    assets: Urls,
    chrome: Chrome<'a>,
    project: &'a str,
    /// `agents` or `about`, as the address names it.
    slug: &'static str,
    /// `AGENTS.md` or `ABOUT.md`.
    name: &'static str,
    /// The project revision the text was read at, which the save sends.
    revision: u64,
    /// The project's latest revision, which the conflict notice offers to
    /// save against once seen (AMD01-D-03).
    latest: u64,
    editor: Editor<'a>,
    summary: &'a str,
    error: Option<String>,
    conflict: bool,
    diff_href: String,
    max_bytes: usize,
}

/// The project file `file=` names: `agents` or `about`, with its slug.
fn project_file_named(name: Option<&str>) -> Result<(ProjectFile, &'static str), WebError> {
    match name.unwrap_or("").trim() {
        "agents" => Ok((ProjectFile::Agents, "agents")),
        "about" => Ok((ProjectFile::About, "about")),
        other => Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("`file` must be agents or about, not \"{other}\""),
        )),
    }
}

/// The project file page, with `content`, `summary` and the refusal of a
/// save, if any.
fn project_file_form_page(
    state: &WebState,
    session: &Session,
    (project, file, slug): (&str, ProjectFile, &'static str),
    (revision, content, summary): (u64, &str, &str),
    latest: u64,
    refusal: Option<&WebError>,
) -> Response {
    let action = format!("/admin/projects/{project}/files");
    let variant = format!("?file={slug}");
    let editor = Editor::new(
        "project-text",
        "Text",
        content,
        project,
        draft_key(session, &action, &variant),
    )
    .based_on(revision.to_string())
    .diffs_at(link(
        &format!("/admin/projects/{project}/diff"),
        &[("file", Some(file.param()))],
    ))
    .refused(refusal.is_some());
    let conflict = refusal.is_some_and(|r| r.status == StatusCode::CONFLICT);
    let page = ProjectFilePage {
        title: format!("Edit {} of {project}", file.file_name()),
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Projects, ""),
        project,
        slug,
        name: file.file_name(),
        revision,
        latest,
        editor,
        summary,
        error: refusal.map(|r| {
            if conflict {
                format!(
                    "Project {project} changed since you opened this page at revision {revision}."
                )
            } else {
                r.message.clone()
            }
        }),
        conflict,
        // The diff page names the file it shows (JD-147 MED-02).
        diff_href: link(
            &format!("/admin/projects/{project}/diff"),
            &[
                ("file", Some(file.param())),
                ("from", Some(&revision.to_string())),
            ],
        ),
        max_bytes: state.content_limit.max(super::super::BODY_LIMIT),
    };
    render(refusal.map_or(StatusCode::OK, |r| r.status), &page)
}

/// `GET /admin/projects/{name}/edit?file=agents|about`, to a user
/// `may_write` allows.
pub(crate) fn project_file_page(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let (file, slug) = project_file_named(request.query("file"))?;
    let files = store
        .project_files(name, None)
        .map_err(|e| WebError::from_store(&e))?;
    may(session, &files.project.name, Capability::ManageProject)?;
    let content = match file {
        ProjectFile::Agents => files.agents.as_deref(),
        _ => files.about.as_deref(),
    }
    .unwrap_or("");
    Ok(project_file_form_page(
        state,
        session,
        (&files.project.name, file, slug),
        (files.revision, content, ""),
        files.revision,
        None,
    ))
}

/// `POST /admin/projects/{name}/files` with `file`, `revision`, `content`
/// and `summary`: writes the file as the user, as `update_project` does.
pub(crate) fn project_file(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let (file, slug) = project_file_named(request.form("file"))?;
    let project = store
        .project_files(name, None)
        .map_err(|e| WebError::from_store(&e))?
        .project
        .name;
    may(session, &project, Capability::ManageProject)?;
    let text = request.form("revision").unwrap_or("").trim();
    let revision = text.parse::<u64>().map_err(|_| {
        WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("`revision` must be a revision number, not \"{text}\""),
        )
    })?;
    let content = request.form("content").unwrap_or("").replace("\r\n", "\n");
    let summary = request.form("summary").unwrap_or("").trim();
    let written = store.write_project_file(
        &actor(session),
        &ProjectWrite {
            project: &project,
            file,
            content: &content,
            expected_revision: revision,
            summary: (!summary.is_empty()).then_some(summary),
        },
    );
    match written {
        Ok(written) => Ok(redirect(&link(
            &format!("/admin/projects/{project}"),
            &[
                ("written", Some(file.param())),
                ("revision", Some(&written.revision.to_string())),
                ("sent", send_id(request.form("draft_sent"))),
            ],
        ))),
        Err(e) => {
            let refusal = WebError::from_store(&e);
            let latest = store
                .project_files(&project, None)
                .map_or(revision, |files| files.revision);
            let page = project_file_form_page(
                state,
                session,
                (&project, file, slug),
                (revision, &content, summary),
                latest,
                Some(&refusal),
            );
            Err(refusal.with_page(page))
        }
    }
}
