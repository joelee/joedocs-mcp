//! Filling the create page, or the new file page, from a `.md` file (JD-159
//! AMD01-REQ-04 to 06). The dialog's script reads the file and posts its
//! text as a form field (D-12); [`document`] and [`file`] read its front
//! matter and answer with the page filled in. Nothing is stored until
//! Create, which is the page's own.

use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;

use super::super::{Session, WebError, WebRequest, WebState};
use super::document::refused;
use super::editing::{self, FileForm, NewForm, Shown};
use crate::document::front_matter::{self, Fields};
use crate::document::links::first_heading;
use crate::store::Store;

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

impl Upload {
    /// A document's title: the front matter's, else the first heading, else
    /// the file's name.
    fn document_title(&self, name: &str) -> String {
        self.title
            .clone()
            .or_else(|| first_heading(&self.body))
            .or_else(|| stem(name).map(str::to_owned))
            .unwrap_or_default()
    }

    /// The text of a file of a document, and the keys that are left out. A
    /// file is named by its first heading, so the front matter's title is
    /// put above a text that has none.
    fn as_file(&self) -> (String, Vec<String>) {
        let mut left_out = self.left_out.clone();
        let mut content = self.body.clone();
        if let Some(title) = &self.title {
            if first_heading(&self.body).is_some() {
                left_out.push("title".to_owned());
            } else {
                content = format!("# {title}\n\n{}", self.body.trim_start_matches('\n'));
            }
        }
        for (key, value) in [
            ("project", &self.project),
            ("type", &self.doc_type),
            ("status", &self.status),
        ] {
            if value.is_some() {
                left_out.push(key.to_owned());
            }
        }
        (content, left_out)
    }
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

    /// Upload file, for document `id`.
    pub(crate) fn file(store: &Store, state: &WebState, id: &str) -> Self {
        Self {
            heading: "Upload file",
            action: format!("/admin/documents/{id}/files/upload"),
            ..Self::document(store, state, "")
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

fn invalid(message: impl Into<String>) -> WebError {
    WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message.into())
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
    let title = upload.document_title(name);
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

// --- Upload file: the same dialog, then the new file page -------------------

/// `POST /admin/documents/{id}/files/upload` with `chosen_name` and
/// `upload`: the new file page filled in from the file, for who may edit the
/// document (AMD01-REQ-06). Nothing is stored. A file that cannot be used
/// opens the page with the dialog open, saying why. Audited only when
/// refused.
pub(crate) fn file(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let document = store.document_info(id).map_err(|e| refused(&e))?;
    editing::may_edit(state, session, &document)?;
    let page = |form: &FileForm<'_>, shown: &Shown<'_>| {
        editing::file_form_page(store, state, session, &document, form, shown)
    };
    let (name, upload) = match chosen(store, request) {
        Ok(chosen) => chosen,
        Err(refusal) => {
            let shown = Shown {
                file_refusal: Some(&refusal),
                ..Shown::default()
            };
            let page = page(&FileForm::default(), &shown);
            return Err(refusal.with_page(page));
        }
    };
    let (content, left_out) = upload.as_file();
    let uploaded = Uploaded {
        name: name.to_owned(),
        notes: Vec::new(),
        left_out,
    };
    let form = FileForm {
        path: stem(name).unwrap_or_default(),
        tags: &upload.tags.join(", "),
        content: &content,
    };
    let shown = Shown {
        uploaded: Some(&uploaded),
        ..Shown::default()
    };
    Ok(page(&form, &shown))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_comes_from_the_front_matter_the_heading_or_the_name() {
        for (text, title) in [
            ("---\ntitle: The  title\n---\n# Heading\n", "The title"),
            ("---\ntitle: 2026\n---\n", "2026"),
            ("---\ntags: [a]\n---\nIntro\n\n# A *heading*\n", "A heading"),
            ("Only text.\n", "my notes"),
            ("---\ntitle: ''\n---\nText\n", "my notes"),
        ] {
            assert_eq!(
                read(text).unwrap().document_title("my notes.MD"),
                title,
                "{text}"
            );
        }
        for name in ["notes.txt", "notes", ".md", "md", "é"] {
            assert_eq!(stem(name), None, "{name}");
        }
    }

    #[test]
    fn a_file_is_titled_by_its_heading() {
        for (text, content, left_out) in [
            (
                "---\ntitle: Other\nid: JD-9\nstatus: done\nproject: p\ntype: notes\n---\n# Its own\n",
                "# Its own\n",
                &["id", "title", "project", "type", "status"][..],
            ),
            ("---\ntitle: Added\n---\n\nText\n", "# Added\n\nText\n", &[]),
            ("Text\n", "Text\n", &[]),
        ] {
            let (got, keys) = read(text).unwrap().as_file();
            assert_eq!(got, content, "{text}");
            assert_eq!(keys, left_out, "{text}");
        }
    }

    #[test]
    fn tags_are_a_list_or_one_string() {
        for (yaml, tags) in [
            ("tags: [web, 2026]", "web, 2026"),
            ("tags: web, two", "web, two"),
            ("tags:\n  - web\n  - two", "web, two"),
            ("tags:", ""),
        ] {
            let upload = read(&format!("---\n{yaml}\n---\nx\n")).unwrap();
            assert_eq!(upload.tags.join(", "), tags, "{yaml}");
            assert!(upload.left_out.is_empty(), "{yaml}");
        }
        let odd = read("---\ntags: {a: 1}\n---\nx\n").unwrap();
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
}
