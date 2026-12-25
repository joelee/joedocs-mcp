//! Creating a document, or a file in one, from a `.md` file (JD-159
//! REQ-05 to REQ-07). The page's script reads the file and posts its text
//! as a form field (D-12). [`preview`] reads the front matter, fills the
//! fields and shows the text rendered; the body then travels with the form,
//! and nothing is stored until Create, which is the create pages' own
//! `POST` with `from=upload`.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, WebState, redirect, render};
use super::document::{highlight_src, refused, render_markdown, render_project_file};
use super::editing::{self, FileForm, NewForm, Shown};
use super::{Chrome, Section, link};
use crate::document::front_matter::{self, Fields};
use crate::document::links::first_heading;
use crate::store::{DocumentInfo, Store};

// --- Reading a file ----------------------------------------------------------

/// What an uploaded file brings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Upload {
    /// The front matter's `title`.
    title: Option<String>,
    /// The front matter's `tags`; a string is split at its commas.
    tags: Vec<String>,
    /// The front matter's `project`, `type` and `status`.
    project: Option<String>,
    doc_type: Option<String>,
    status: Option<String>,
    /// The text, without the front matter, its line breaks `\n`.
    body: String,
    /// The front matter's other keys, which are left out.
    left_out: Vec<String>,
}

/// `value` as one line of text, when it is a string or a number.
fn scalar(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// The name of an uploaded file without its `.md`; `None` for another
/// kind of file.
fn stem(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(3)?;
    let (stem, extension) = (name.get(..at)?, name.get(at..)?);
    (extension.eq_ignore_ascii_case(".md") && !stem.is_empty()).then_some(stem)
}

/// Splits `text` at its front matter: the YAML, and the body after it.
/// `None` when it has none: a first line that is not `---`, or a `---`
/// rule, which no `---` line closes and no `key:` line follows.
fn front_matter_of(text: &str) -> Result<Option<(&str, &str)>, String> {
    let Some(rest) = text
        .split_once('\n')
        .and_then(|(first, rest)| (first.trim_end() == "---").then_some(rest))
    else {
        return Ok(None);
    };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Ok(Some((&rest[..at], &rest[at + line.len()..])));
        }
        at += line.len();
    }
    let keyed = rest.lines().next().is_some_and(|line| {
        line.split_once(':').is_some_and(|(key, _)| {
            !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        })
    });
    if keyed {
        return Err("its front matter is not closed with a --- line".to_owned());
    }
    Ok(None)
}

/// Reads the text of an uploaded file.
///
/// # Errors
///
/// Returns why its front matter cannot be read.
fn read(text: &str) -> Result<Upload, String> {
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if text.contains('\0') {
        return Err("it is not a text file".to_owned());
    }
    let whole = |body: String| {
        Ok(Upload {
            body,
            ..Upload::default()
        })
    };
    let Some((yaml, body)) = front_matter_of(&text)? else {
        return whole(text);
    };
    let fields = if yaml.trim().is_empty() {
        Fields::new()
    } else {
        // The store's reader, for the same YAML; text between two rules is
        // YAML too, but no mapping of keys.
        match front_matter::parse(&format!("---\n{yaml}---\n")) {
            Ok(parsed) => parsed.fields,
            Err(_) if serde_saphyr::from_str::<Value>(yaml).is_ok_and(|v| !v.is_object()) => {
                return whole(text);
            }
            Err(error) => return Err(error.0),
        }
    };
    let mut upload = Upload {
        body: body.to_owned(),
        ..Upload::default()
    };
    for (key, value) in fields {
        let used = match key.as_str() {
            "title" => {
                upload.title = scalar(&value);
                upload.title.is_some()
            }
            "project" => {
                upload.project = scalar(&value);
                upload.project.is_some()
            }
            "type" => {
                upload.doc_type = scalar(&value);
                upload.doc_type.is_some()
            }
            "status" => {
                upload.status = scalar(&value);
                upload.status.is_some()
            }
            "tags" => match &value {
                Value::Array(tags) => {
                    upload.tags = tags.iter().filter_map(scalar).collect();
                    upload.tags.len() == tags.len()
                }
                Value::Null => true,
                one => {
                    upload.tags = scalar(one)
                        .map(|tags| editing::parse_tags(&tags))
                        .unwrap_or_default();
                    !upload.tags.is_empty()
                }
            },
            _ => false,
        };
        if !used {
            upload.left_out.push(key);
        }
    }
    Ok(upload)
}

// --- Upload document: the dialog, then the create page ----------------------

/// The upload dialog (`templates/upload_dialog.html`, JD-159
/// AMD01-REQ-04).
pub(crate) struct Dialog {
    pub(crate) heading: &'static str,
    /// Where the file's text is posted.
    pub(crate) action: String,
    /// The project whose page it opens on; empty on the Documents page.
    pub(crate) project: String,
    /// Why the server refused a file: the dialog is then sent open.
    pub(crate) error: Option<String>,
    pub(crate) max_bytes: usize,
    pub(crate) max_document_bytes: u64,
}

impl Dialog {
    /// Upload document, begun in `project`.
    pub(crate) fn document(store: &Store, state: &WebState, project: &str) -> Self {
        Self {
            heading: "Upload document",
            action: "/admin/documents/upload".to_owned(),
            project: project.to_owned(),
            error: None,
            max_bytes: state.content_limit.max(super::super::BODY_LIMIT),
            max_document_bytes: store.settings().max_document_bytes,
        }
    }

    /// The dialog, open with why a file was refused.
    pub(crate) fn refused(mut self, refusal: &WebError) -> Self {
        self.error = Some(refusal.message.clone());
        self
    }
}

/// What the create page says of the file that filled it in
/// (`templates/uploaded.html`).
#[derive(Debug, Default)]
pub(crate) struct Uploaded {
    /// The file's name.
    pub(crate) name: String,
    /// Why a field does not hold what the file says.
    pub(crate) notes: Vec<String>,
    /// The front matter's keys that are left out.
    pub(crate) left_out: Vec<String>,
}

impl Uploaded {
    /// What a create form that a file filled in sends back, for the page of
    /// a refused Create; `None` for a form no file filled in. The notes are
    /// not sent: the person has seen them, and chosen.
    pub(crate) fn of(request: &WebRequest) -> Option<Self> {
        let name = request.form("uploaded").filter(|n| !n.is_empty())?;
        Some(Self {
            name: name.to_owned(),
            notes: Vec::new(),
            left_out: request
                .form_all("left_out")
                .into_iter()
                .map(str::to_owned)
                .collect(),
        })
    }
}

/// The chosen file (`chosen_name`, `upload`), read: its name and what it
/// brings.
fn chosen<'a>(store: &Store, request: &'a WebRequest) -> Result<(&'a str, Upload), WebError> {
    let name = request.form("chosen_name").unwrap_or("").trim();
    if name.is_empty() {
        return Err(invalid("Choose a .md file."));
    }
    if stem(name).is_none() {
        return Err(invalid(format!(
            "\"{name}\" is not a Markdown file: choose one whose name ends in .md."
        )));
    }
    let limit = store.settings().max_document_bytes;
    let upload = read(request.form("upload").unwrap_or(""))
        .map_err(|why| invalid(format!("\"{name}\" cannot be used: {why}.")))?;
    if upload.body.len() as u64 > limit {
        return Err(invalid(format!(
            "\"{name}\" is {} bytes, over the limit of {limit} (server.max_document_bytes).",
            upload.body.len()
        )));
    }
    Ok((name, upload))
}

/// `POST /admin/documents/upload` with `chosen_name`, `upload` (the file's
/// text) and the `project` it was begun in: the create page filled in from
/// the file (AMD01-REQ-05). Nothing is stored. A file that cannot be used
/// opens the create page with the dialog open, saying why. Audited only
/// when refused.
pub(crate) fn document(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let begun = request.form("project").unwrap_or("").trim();
    let (name, upload) = match chosen(store, request) {
        Ok(chosen) => chosen,
        Err(refusal) => {
            let form = NewForm {
                project: begun,
                ..NewForm::default()
            };
            let shown = Shown {
                file_refusal: Some(&refusal),
                ..Shown::default()
            };
            let page = editing::new_form_page(store, state, session, &form, &shown)?;
            return Err(refusal.with_page(page));
        }
    };
    let mut notes = Vec::new();
    // Only the projects and types this person may create in are known here,
    // so a hidden project reads as one that does not exist (AMD01-D-08).
    let offered = editing::choices(store, state, session, (begun, "", ""))?;
    let mut project = offered.project;
    if let Some(wanted) = upload.project {
        if offered.projects.iter().any(|(name, _)| *name == wanted) {
            if !begun.is_empty() && begun != wanted {
                notes.push(format!(
                    "The file says project \"{wanted}\", so it is chosen in place of \"{begun}\"."
                ));
            }
            project = wanted;
        } else {
            notes.push(format!(
                "The file says project \"{wanted}\", where you cannot create documents."
            ));
        }
    }
    let doc_type = upload.doc_type.unwrap_or_default();
    let known = doc_type.is_empty() || offered.types.contains(&doc_type);
    let wanted = upload.status.unwrap_or_default();
    let chosen = editing::choices(
        store,
        state,
        session,
        (&project, if known { &doc_type } else { "" }, &wanted),
    )?;
    if !known {
        notes.push(format!(
            "The file says type \"{doc_type}\", which cannot be created in the browser, so \"{}\" is chosen.",
            chosen.doc_type
        ));
    }
    if !wanted.is_empty() && wanted != chosen.status {
        notes.push(format!(
            "The file says status \"{wanted}\", which a new document of type {} cannot start in, so \"{}\" is chosen.",
            chosen.doc_type, chosen.status
        ));
    }
    let title = upload
        .title
        .or_else(|| first_heading(&upload.body))
        .or_else(|| stem(name).map(str::to_owned))
        .unwrap_or_default();
    let uploaded = Uploaded {
        name: name.to_owned(),
        notes,
        left_out: upload.left_out,
    };
    let form = NewForm {
        project: &chosen.project,
        doc_type: &chosen.doc_type,
        title: &title,
        status: &chosen.status,
        tags: &upload.tags.join(", "),
        content: &upload.body,
    };
    let shown = Shown {
        uploaded: Some(&uploaded),
        ..Shown::default()
    };
    editing::new_form_page(store, state, session, &form, &shown)
}

// --- The page ------------------------------------------------------------------

/// The upload page's fields, for a document or, on a document's Upload
/// file, a file.
#[derive(Default)]
struct Form {
    project: String,
    doc_type: String,
    status: String,
    title: String,
    tags: String,
    /// The path to use in place of the uploaded file's name (D-21).
    filename: String,
    /// The uploaded file's name; empty before one is chosen.
    file_name: String,
    /// The uploaded text without its front matter.
    body: String,
    left_out: Vec<String>,
    /// The status the file asked for.
    wanted_status: String,
    /// What the last file put in Title and Tags, so the next one replaces
    /// it, but never what the person typed.
    filled_title: String,
    filled_tags: String,
}

impl Form {
    fn of(request: &WebRequest) -> Self {
        let field = |key: &str| request.form(key).unwrap_or("").trim().to_owned();
        Self {
            project: field("project"),
            doc_type: field("type"),
            status: field("status"),
            title: field("title"),
            tags: field("tags"),
            filename: field("filename"),
            file_name: field("file_name"),
            body: request.form("content").unwrap_or("").replace("\r\n", "\n"),
            left_out: request
                .form_all("left_out")
                .into_iter()
                .map(str::to_owned)
                .collect(),
            wanted_status: field("wanted_status"),
            filled_title: field("filled_title"),
            filled_tags: field("filled_tags"),
        }
    }

    /// Fills the fields from `upload`, a file named `name`. A sub-file has
    /// no status, and its first heading is its title (D-13).
    fn fill(&mut self, name: &str, upload: Upload, sub_file: bool) {
        name.clone_into(&mut self.file_name);
        self.left_out = upload.left_out;
        let typed_title = self.title != self.filled_title && !self.title.is_empty();
        let heading = first_heading(&upload.body);
        let title = if sub_file {
            if heading.is_some() && upload.title.is_some() {
                self.left_out.push("title".to_owned());
            }
            heading.or(upload.title)
        } else {
            let named = || heading.or_else(|| stem(name).map(str::to_owned));
            upload
                .title
                .or_else(|| (!typed_title).then(named).flatten())
        };
        if title.is_some() || !typed_title {
            self.title = title.unwrap_or_default();
            self.filled_title.clone_from(&self.title);
        }
        if !upload.tags.is_empty() || self.tags == self.filled_tags {
            self.tags = upload.tags.join(", ");
            self.filled_tags.clone_from(&self.tags);
        }
        let status = upload.status.unwrap_or_default();
        if sub_file {
            for (key, given) in [
                ("project", upload.project.is_some()),
                ("type", upload.doc_type.is_some()),
                ("status", !status.is_empty()),
            ] {
                if given {
                    self.left_out.push(key.to_owned());
                }
            }
        } else {
            if !status.is_empty() {
                self.status.clone_from(&status);
            }
            self.wanted_status = status;
        }
        self.body = upload.body;
    }

    /// The text a sub-file is stored with: the body, under Title as its
    /// first heading when it has none (D-13).
    fn file_text(&self) -> String {
        if self.title.is_empty() || first_heading(&self.body).is_some() {
            self.body.clone()
        } else {
            format!("# {}\n\n{}", self.title, self.body)
        }
    }
}

/// The upload page (`templates/upload.html`).
#[derive(Template)]
#[template(path = "upload.html")]
struct UploadPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    /// The document the file is added to; `None` when creating a document.
    document: Option<&'a DocumentInfo>,
    /// Where Create posts, and where the preview does.
    action: String,
    preview_action: String,
    cancel: String,
    /// The new document's choices ([`editing::Choices`]).
    choices: Option<editing::Choices>,
    form: &'a Form,
    /// Whether a sub-file's text has its own first heading, so Title is
    /// fixed.
    fixed: bool,
    /// The preview, once a file is read.
    shown: Option<Rendered>,
    /// The uploaded file's name without `.md`, used for a blank Filename.
    stem: &'a str,
    /// Why another status than the file's is chosen (D-14).
    status_note: Option<String>,
    error: Option<String>,
    max_bytes: usize,
    max_document_bytes: u64,
}

/// The rendered text.
struct Rendered {
    /// The heading Title adds above a sub-file's text.
    heading: Option<String>,
    html: String,
    needs_pele: bool,
    highlight: Option<&'static str>,
}

fn page(
    store: &Store,
    state: &WebState,
    session: &Session,
    document: Option<&DocumentInfo>,
    form: &Form,
    refusal: Option<&WebError>,
) -> Result<Response, WebError> {
    let choices = if document.is_some() {
        None
    } else {
        Some(editing::choices(
            store,
            state,
            session,
            (&form.project, &form.doc_type, &form.status),
        )?)
    };
    let project = choices.as_ref().map_or("", |c| &c.project);
    let fixed = document.is_some() && first_heading(&form.body).is_some();
    let shown = (!form.file_name.is_empty()).then(|| {
        let render = |text: &str| match document {
            Some(document) => render_markdown(store, state, &session.view, document, text),
            None => render_project_file(store, state, &session.view, project, text),
        };
        let rendered = render(&form.body);
        Rendered {
            heading: (document.is_some() && !fixed && !form.title.is_empty())
                .then(|| render(&format!("# {}\n", form.title)).html),
            highlight: highlight_src(&rendered),
            needs_pele: rendered.needs_pele,
            html: rendered.html,
        }
    });
    let status_note = choices
        .as_ref()
        .filter(|c| !form.wanted_status.is_empty() && !c.statuses.contains(&form.wanted_status))
        .map(|c| {
            format!(
                "The file says status \"{}\", which a new document of type {} cannot start in, so \"{}\" is chosen.",
                form.wanted_status, c.doc_type, c.status
            )
        });
    let base = document.map_or_else(
        || "/admin/documents".to_owned(),
        |d| format!("/admin/documents/{}", d.id),
    );
    let (action, preview_action) = if document.is_some() {
        (format!("{base}/files"), format!("{base}/files/upload"))
    } else {
        (base.clone(), format!("{base}/upload"))
    };
    let page = UploadPage {
        title: if document.is_some() {
            "Upload file"
        } else {
            "Upload document"
        },
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, ""),
        document,
        action,
        preview_action,
        cancel: base,
        choices,
        form,
        fixed,
        shown,
        stem: stem(&form.file_name).unwrap_or(""),
        status_note,
        error: refusal.map(|r| r.message.clone()),
        max_bytes: state.content_limit.max(super::super::BODY_LIMIT),
        max_document_bytes: store.settings().max_document_bytes,
    };
    Ok(render(refusal.map_or(StatusCode::OK, |r| r.status), &page))
}

/// The document of an Upload file page, which who may edit it opens.
fn target(
    store: &Store,
    state: &WebState,
    session: &Session,
    id: Option<&str>,
) -> Result<Option<DocumentInfo>, WebError> {
    let Some(id) = id else {
        session
            .admin
            .user()
            .ok_or_else(super::users::user_required)?;
        return Ok(None);
    };
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    editing::may_edit(state, session, &document)?;
    Ok(Some(document))
}

/// `GET /admin/documents/upload[?project=]` and
/// `GET /admin/documents/{id}/files/upload`: the page before a file is
/// chosen.
pub(crate) fn open(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: Option<&str>,
) -> Result<Response, WebError> {
    let document = target(store, state, session, id)?;
    let form = Form {
        project: request.query("project").unwrap_or("").to_owned(),
        ..Form::default()
    };
    page(store, state, session, document.as_ref(), &form, None)
}

fn invalid(message: impl Into<String>) -> WebError {
    WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message.into())
}

/// The chosen file (`chosen_name`, `upload`) read into `form`.
fn choose(
    store: &Store,
    request: &WebRequest,
    form: &mut Form,
    sub_file: bool,
) -> Result<(), WebError> {
    let name = request.form("chosen_name").unwrap_or("").trim();
    let text = request.form("upload").unwrap_or("");
    form.file_name.clear();
    form.body.clear();
    form.left_out.clear();
    form.wanted_status.clear();
    if stem(name).is_none() {
        return Err(invalid(format!(
            "\"{name}\" is not a Markdown file: choose one whose name ends in .md."
        )));
    }
    let limit = store.settings().max_document_bytes;
    let read = read(text).map_err(|why| invalid(format!("\"{name}\" cannot be used: {why}.")))?;
    if read.body.len() as u64 > limit {
        return Err(invalid(format!(
            "\"{name}\" is {} bytes, over the limit of {limit} (server.max_document_bytes).",
            read.body.len()
        )));
    }
    form.fill(name, read, sub_file);
    Ok(())
}

/// `POST /admin/documents/upload` and
/// `POST /admin/documents/{id}/files/upload`: reads the file chosen, or
/// without one renders the text again (for another project), and shows the
/// page with it. Nothing is stored. Audited only when refused.
pub(crate) fn preview(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: Option<&str>,
) -> Result<Response, WebError> {
    let document = target(store, state, session, id)?;
    let document = document.as_ref();
    let mut form = Form::of(request);
    if request.form("chosen_name").is_some_and(|n| !n.is_empty())
        && let Err(refusal) = choose(store, request, &mut form, document.is_some())
    {
        let shown = page(store, state, session, document, &form, Some(&refusal))?;
        return Err(refusal.with_page(shown));
    }
    page(store, state, session, document, &form, None)
}

/// Whether a create form came from the upload page.
pub(crate) fn sent(request: &WebRequest) -> bool {
    request.form("from") == Some("upload")
}

/// Create on the upload page: `POST /admin/documents`, or
/// `POST /admin/documents/{id}/files`, with `from=upload`. A refusal shows
/// the page again with the text and the fields kept.
pub(crate) fn create(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: Option<&str>,
) -> Result<Response, WebError> {
    let document = target(store, state, session, id)?;
    let form = Form::of(request);
    let created = match (stem(&form.file_name), &document) {
        (None, _) => Err(invalid("Choose a .md file first.")),
        (Some(_), None) => editing::create_document(
            store,
            state,
            session,
            &NewForm {
                project: &form.project,
                doc_type: &form.doc_type,
                title: &form.title,
                status: &form.status,
                tags: &form.tags,
                content: &form.body,
            },
        )
        .map(|id| {
            link(
                &format!("/admin/documents/{id}"),
                &[("done", Some("uploaded"))],
            )
        }),
        (Some(stem), Some(document)) => editing::add_file(
            store,
            session,
            document,
            &FileForm {
                path: if form.filename.is_empty() {
                    stem
                } else {
                    &form.filename
                },
                tags: &form.tags,
                content: &form.file_text(),
            },
        )
        .map(|file| {
            link(
                &format!("/admin/documents/{}", document.id),
                &[("file", Some(&file)), ("done", Some("file-uploaded"))],
            )
        }),
    };
    match created {
        Ok(address) => Ok(redirect(&address)),
        Err(refusal) => {
            let shown = page(
                store,
                state,
                session,
                document.as_ref(),
                &form,
                Some(&refusal),
            )?;
            Err(refusal.with_page(shown))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(name: &str, text: &str, sub_file: bool) -> Form {
        let mut form = Form::default();
        form.fill(name, read(text).unwrap(), sub_file);
        form
    }

    #[test]
    fn a_title_comes_from_the_front_matter_the_heading_or_the_name() {
        for (text, title) in [
            ("---\ntitle: The  title\n---\n# Heading\n", "The title"),
            ("---\ntitle: 2026\n---\n", "2026"),
            ("---\ntags: [a]\n---\nIntro\n\n# A *heading*\n", "A heading"),
            ("Only text.\n", "my notes"),
            ("---\ntitle: ''\n---\nText\n", "my notes"),
        ] {
            assert_eq!(filled("my notes.MD", text, false).title, title, "{text}");
        }
        for name in ["notes.txt", "notes", ".md", "md", "é"] {
            assert_eq!(stem(name), None, "{name}");
        }
    }

    #[test]
    fn a_file_is_titled_by_its_heading() {
        let form = filled(
            "a.md",
            "---\ntitle: Other\nstatus: done\ntags: [x]\n---\n# Its own\n",
            true,
        );
        assert_eq!(form.title, "Its own");
        assert_eq!(form.left_out, ["title", "status"]);
        assert_eq!(form.file_text(), "# Its own\n");
        let form = filled("a.md", "---\ntitle: Added\n---\nText\n", true);
        assert_eq!((form.title.as_str(), form.left_out.len()), ("Added", 0));
        assert_eq!(form.file_text(), "# Added\n\nText\n");
        let form = filled("a.md", "Text\n", true);
        assert_eq!(form.title, "");
        assert_eq!(form.file_text(), "Text\n");
    }

    #[test]
    fn tags_are_a_list_or_one_string() {
        for (yaml, tags) in [
            ("tags: [web, 2026]", "web, 2026"),
            ("tags: web, two", "web, two"),
            ("tags:\n  - web\n  - two", "web, two"),
            ("tags:", ""),
        ] {
            let form = filled("a.md", &format!("---\n{yaml}\n---\nx\n"), false);
            assert_eq!(form.tags, tags, "{yaml}");
            assert!(form.left_out.is_empty(), "{yaml}");
        }
        let odd = filled("a.md", "---\ntags: {a: 1}\n---\nx\n", false);
        assert_eq!(odd.left_out, ["tags"]);
    }

    #[test]
    fn the_other_keys_are_named_and_the_body_is_kept() {
        let upload = read(
            "\u{feff}---\r\nid: JD-9\r\ntitle: T\r\nstatus: review\r\nauthor: me\r\n---\r\n\r\n# T\r\nA\rB\r\n---\r\nC",
        )
        .unwrap();
        assert_eq!(upload.left_out, ["id", "author"]);
        assert_eq!(upload.status.as_deref(), Some("review"));
        assert_eq!(upload.body, "\n# T\nA\nB\n---\nC");
        let plain = read("# T\n\nText").unwrap();
        assert_eq!(plain.body, "# T\n\nText");
        assert_eq!(read("---\n---\nText").unwrap().body, "Text");
    }

    #[test]
    fn a_rule_is_not_front_matter() {
        for text in [
            "---\n\nText under a rule.\n",
            "---\nText between\n---\nrules.\n",
            "---\n- a\n- b\n---\nx\n",
            "Text\n---\ntitle: x\n---\n",
            "---",
            "",
        ] {
            assert_eq!(read(text).unwrap().body, text, "{text}");
        }
    }

    #[test]
    fn front_matter_that_cannot_be_read_is_refused() {
        for (text, why) in [
            ("---\ntitle: [\n---\nx\n", "invalid front matter"),
            ("---\ntitle: a: b\n---\nx\n", "invalid front matter"),
            ("---\ntitle: x\nText\n", "not closed"),
            ("a\0b", "not a text file"),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.contains(why), "{text}: {error}");
        }
    }

    /// Another file replaces what the last one filled in, not what was
    /// typed.
    #[test]
    fn another_file_keeps_what_was_typed() {
        let mut form = filled("a.md", "---\ntitle: A\ntags: [one]\n---\nx\n", false);
        form.fill("b.md", read("x\n").unwrap(), false);
        assert_eq!((form.title.as_str(), form.tags.as_str()), ("b", ""));
        form.title = "Mine".into();
        form.tags = "mine".into();
        form.fill("c.md", read("# C\n").unwrap(), false);
        assert_eq!((form.title.as_str(), form.tags.as_str()), ("Mine", "mine"));
        form.fill("d.md", read("---\ntitle: D\n---\n").unwrap(), false);
        assert_eq!(form.title, "D");
    }
}
