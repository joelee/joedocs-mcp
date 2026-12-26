//! The Front matter keys page (JD-124 D-09): the server key file,
//! `<home>/.joedocs.toml`, with a dialog that writes it, and the built-in
//! key list it extends. A project's own key file is on its page.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, redirect, render};
use super::{Chrome, Section};
use crate::document::keys::ShortForm;
use crate::store::{KeyScope, Store};

#[derive(Template)]
#[template(path = "front_matter.html")]
struct FrontMatterPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    revision: u64,
    file: Option<String>,
    built_in: &'static str,
    short_forms: Vec<ShortFormRow>,
    mode: &'static str,
    message: Option<String>,
    error: Option<String>,
    /// The text the dialog holds: what was sent, after a refusal, else the
    /// file.
    value: String,
    /// The revision the dialog's form sends: after a refusal, the one the
    /// text sent was based on (when it was a number), so saving it again
    /// after a conflict is refused again (JD-124 AMD01-REQ-07); else the
    /// file's.
    base_revision: u64,
    /// Whether the dialog opens with the page, after a refusal.
    open: bool,
    /// The form's request limit, which the page checks before sending
    /// (JD-141 REQ-04).
    max_bytes: usize,
}

/// One short form of quick links, beside its pattern (JD-164 REQ-10).
pub(super) struct ShortFormRow {
    pub(super) doc_type: String,
    pub(super) pattern: String,
    pub(super) form: String,
    pub(super) file: String,
}

/// The short forms in force in `project` (or on the server, without one),
/// for each document type the server has.
pub(super) fn short_forms(
    store: &Store,
    project: Option<&str>,
) -> Result<Vec<ShortFormRow>, WebError> {
    let list = store
        .key_list(project)
        .map_err(|e| WebError::from_store(&e))?;
    let row = |doc_type: &String, (pattern, form): (&str, &ShortForm)| ShortFormRow {
        doc_type: doc_type.clone(),
        pattern: pattern.to_owned(),
        form: form.form.clone(),
        file: form.file.clone(),
    };
    Ok(store
        .settings()
        .types
        .iter()
        .flat_map(|t| {
            list.short_forms(t)
                .into_iter()
                .map(move |form| row(t, form))
        })
        .collect())
}

/// `GET /admin/front-matter`, saying what was written when the URL says
/// `written`.
pub(crate) fn page(
    store: &Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let (revision, _) = store
        .key_file(KeyScope::Server)
        .map_err(|e| WebError::from_store(&e))?;
    let message = request
        .query("written")
        .map(|_| format!("Wrote the server key file: revision {revision}"));
    show(store, session, StatusCode::OK, message, None, None)
}

/// `POST /admin/front-matter`: `content`, `expected_revision` and an
/// optional `summary`, as `joedocs front-matter put`.
pub(crate) fn write(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let content = request.form("content").unwrap_or("").replace("\r\n", "\n");
    let written = expected_revision(request).and_then(|expected| {
        store
            .write_key_file(
                &super::actor(session),
                KeyScope::Server,
                &content,
                expected,
                summary(request),
            )
            .map_err(|e| WebError::from_store(&e))
    });
    match written {
        Ok(_) => Ok(redirect("/admin/front-matter?written=1")),
        Err(refused) => {
            let shown = show(
                store,
                session,
                refused.status,
                None,
                Some(refused.message.clone()),
                Some((content, expected_revision(request).ok())),
            )?;
            Err(refused.with_page(shown))
        }
    }
}

fn show(
    store: &Store,
    session: &Session,
    status: StatusCode,
    message: Option<String>,
    error: Option<String>,
    sent: Option<(String, Option<u64>)>,
) -> Result<Response, WebError> {
    let (revision, file) = store
        .key_file(KeyScope::Server)
        .map_err(|e| WebError::from_store(&e))?;
    let page = FrontMatterPage {
        title: "Front matter keys",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Projects, ""),
        revision,
        open: sent.is_some(),
        max_bytes: crate::mcp::BODY_LIMIT,
        base_revision: sent
            .as_ref()
            .and_then(|(_, base)| *base)
            .unwrap_or(revision),
        value: sent
            .map(|(text, _)| text)
            .or_else(|| file.clone())
            .unwrap_or_default(),
        file,
        built_in: crate::document::keys::BUILT_IN,
        short_forms: short_forms(store, None)?,
        mode: store.settings().front_matter_keys.name(),
        message,
        error,
    };
    Ok(render(status, &page))
}

/// The form's `expected_revision`, or `invalid_argument`.
pub(super) fn expected_revision(request: &WebRequest) -> Result<u64, WebError> {
    request
        .form("expected_revision")
        .and_then(|r| r.trim().parse::<u64>().ok())
        .ok_or_else(|| {
            WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "`expected_revision` must be the revision the page showed",
            )
        })
}

/// The form's `summary`, when it is not blank.
pub(super) fn summary(request: &WebRequest) -> Option<&str> {
    request
        .form("summary")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
