//! Filling the create page, or the new file page, from a `.md` file (JD-159
//! AMD01-REQ-04 to 07). The dialog's script reads the file and posts its
//! text as a form field (D-12); [`document`] and [`file`] read its front
//! matter and answer with the page filled in. Nothing is stored until
//! Create, which is the page's own.

use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;

use super::super::{Session, WebError, WebRequest, WebState};
use super::document::refused;
use super::editing::{self, FileForm, NewForm, Shown};
use crate::document::front_matter::{self, FILE_SERVER_OWNED, Fields, SERVER_OWNED};
use crate::document::keys::{self, CUSTOM_PREFIX, KeyList};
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
    /// The front matter's other keys, some of which are kept ([`Uploaded`]).
    others: Fields,
    /// Those of the keys above whose value is of no use.
    left_out: Vec<LeftOut>,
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
    fn as_file(&self) -> (String, Vec<LeftOut>) {
        let mut left_out = self.left_out.clone();
        let mut content = self.body.clone();
        if let Some(title) = &self.title {
            if first_heading(&self.body).is_some() {
                left_out.push(LeftOut::new(
                    "title",
                    "is not needed: the text has its own heading",
                ));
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
                left_out.push(LeftOut::new(key, "is the document's, not a file's"));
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
/// rule, which no `---` line closes and no `key:` line follows. After blank
/// lines or `#` lines only a key `JoeDocs` knows counts, as "Note: ..." may
/// well follow a rule there (AMD03-D-03).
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
    let gap = |line: &str| line.trim().is_empty() || line.starts_with('#');
    let first = rest.lines().enumerate().find(|(_, line)| !gap(line));
    let keyed = first.and_then(|(at, line)| {
        let (key, _) = line.split_once(':')?;
        let named = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'));
        named.then_some((at, key))
    });
    if keyed.is_some_and(|(at, key)| at == 0 || known_key(key)) {
        return Err("its front matter is not closed with a --- line".to_owned());
    }
    Ok(None)
}

/// Whether `key` is one a `JoeDocs` file has: a key every document has, one
/// on the built-in list, or an `x_` key.
fn known_key(key: &str) -> bool {
    ["title", "project", "type", "status", "tags"].contains(&key)
        || key.starts_with(CUSTOM_PREFIX)
        || KeyList::built_in().is_ok_and(|list| list.names(key))
}

/// The size of a file received as `text`, as the dialog measured it: each
/// line break counts as one byte, for a form sends every one as two
/// (AMD03-D-04).
fn size_of(text: &str) -> usize {
    text.len() - text.matches("\r\n").count()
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
            _ => {
                upload.others.insert(key, value);
                continue;
            }
        };
        if !used {
            upload
                .left_out
                .push(LeftOut::new(&key, "has a value that cannot be used"));
        }
    }
    Ok(upload)
}

// --- The keys an upload keeps (JD-159 AMD01-REQ-07) -------------------------

/// The keys an upload keeps, besides every `x_` key (AMD01-D-06): those that
/// inform, never one that approves, lights the Board or changes links.
const KEPT_KEYS: [&str; 10] = [
    "related",
    "related_plans",
    "related_ideas",
    "related_issues",
    "related_reviews",
    "sources",
    "repository",
    "pr_reference",
    "confidence",
    "web_research_used",
];

/// A key of the file that is left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) key: String,
    /// Why, as the rest of a sentence the key begins.
    pub(crate) reason: String,
}

impl LeftOut {
    fn new(key: &str, reason: impl Into<String>) -> Self {
        Self {
            key: key.to_owned(),
            reason: reason.into(),
        }
    }

    /// The form field that carries it, `["key","reason"]`.
    pub(crate) fn field(&self) -> String {
        serde_json::json!([self.key, self.reason]).to_string()
    }
}

/// A key of the file that Create stores, unless its box is cleared.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Kept {
    pub(crate) key: String,
    value: Value,
    pub(crate) keep: bool,
}

impl Kept {
    /// The form field that carries it, `["key",value]`.
    pub(crate) fn field(&self) -> String {
        serde_json::json!([self.key, self.value]).to_string()
    }

    /// The value as the page shows it.
    pub(crate) fn shown(&self) -> String {
        let one = |value: &Value| {
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
        };
        match &self.value {
            Value::Array(list) if list.is_empty() => "(an empty list)".to_owned(),
            Value::Array(list) => list.iter().map(one).collect::<Vec<_>>().join(", "),
            value => one(value),
        }
    }
}

/// Where the keys are to be stored: the key list of the project, the
/// document's type and, for a file of a document, its path.
pub(crate) struct Place<'a> {
    list: std::sync::Arc<KeyList>,
    doc_type: &'a str,
    file: Option<&'a str>,
}

impl<'a> Place<'a> {
    /// `project` may be empty, while none is chosen.
    pub(crate) fn new(
        store: &Store,
        project: &str,
        doc_type: &'a str,
        file: Option<&'a str>,
    ) -> Result<Self, WebError> {
        let list = store
            .key_list(Some(project).filter(|p| !p.is_empty()))
            .map_err(|e| WebError::from_store(&e))?;
        Ok(Self {
            list,
            doc_type,
            file: file.map(|path| stem(path).unwrap_or(path)),
        })
    }

    /// The key `key` is kept as, its official name when it is an old one,
    /// or why it is left out. The value is checked as an agent's write is.
    fn check(&self, key: &str, value: &Value) -> Result<String, String> {
        if key == "status" || SERVER_OWNED.contains(&key) || FILE_SERVER_OWNED.contains(&key) {
            return Err("is set by JoeDocs".to_owned());
        }
        let rules = self.list.rules_for(self.doc_type, self.file);
        let official = rules.replacement(key).unwrap_or(key);
        if !official.starts_with(CUSTOM_PREFIX) && !KEPT_KEYS.contains(&official) {
            return Err("is not a key an upload keeps".to_owned());
        }
        if value.is_null() {
            return Err("has no value".to_owned());
        }
        // The messages begin with the key, which the page shows before them.
        let reason = |message: &str| {
            let quoted = format!("\"{official}\" ");
            let rest = message.strip_prefix("key ").unwrap_or(message);
            rest.strip_prefix(&quoted).unwrap_or(message).to_owned()
        };
        let one = Fields::from_iter([(official.to_owned(), value.clone())]);
        front_matter::apply_file(&mut Fields::new(), &one, &[]).map_err(|e| reason(&e.0))?;
        let place = keys::place(self.doc_type, self.file);
        let main = self.file.is_none();
        keys::check_change(&rules, &place, &Fields::new(), &one, false, main)
            .first()
            .map_or_else(
                || Ok(official.to_owned()),
                |problem| Err(reason(&problem.message)),
            )
    }
}

/// `value` with every `${` written `$${`, so the store keeps it as it
/// stands and fills no variable (AMD01-D-10).
fn literal(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace("${", "$${")),
        Value::Array(list) => list.iter().map(literal).collect(),
        other => other.clone(),
    }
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
    /// The front matter's keys that Create stores.
    pub(crate) kept: Vec<Kept>,
    /// The front matter's keys that are left out.
    pub(crate) left_out: Vec<LeftOut>,
}

impl Uploaded {
    /// What the file `name` brings to `place`: its `others` kept or left
    /// out, besides those already in `left_out`.
    fn new(name: &str, others: &Fields, mut left_out: Vec<LeftOut>, place: &Place<'_>) -> Self {
        let mut kept: Vec<Kept> = Vec::new();
        for (key, value) in others {
            match place.check(key, value) {
                Ok(official)
                    if official != *key
                        && (others.contains_key(&official)
                            || kept.iter().any(|k| k.key == official)) =>
                {
                    left_out.push(LeftOut::new(
                        key,
                        format!("is an old name of {official}, which the file also has"),
                    ));
                }
                Ok(key) => kept.push(Kept {
                    key,
                    value: value.clone(),
                    keep: true,
                }),
                Err(reason) => left_out.push(LeftOut::new(key, reason)),
            }
        }
        Self {
            name: name.to_owned(),
            notes: Vec::new(),
            kept,
            left_out,
        }
    }

    /// What a create form that a file filled in sends back, for the page of
    /// a refused Create; `None` for a form no file filled in. The notes are
    /// not sent: the person has seen them, and chosen.
    pub(crate) fn of(request: &WebRequest) -> Option<Self> {
        let name = request.form("uploaded").filter(|n| !n.is_empty())?;
        let ticked = request.form_all("keep");
        let kept = request
            .form_all("kept")
            .into_iter()
            .filter_map(|field| serde_json::from_str::<(String, Value)>(field).ok())
            .map(|(key, value)| Kept {
                keep: ticked.contains(&key.as_str()),
                key,
                value,
            })
            .collect();
        let left_out = request
            .form_all("left_out")
            .into_iter()
            .filter_map(|field| serde_json::from_str::<(String, String)>(field).ok())
            .map(|(key, reason)| LeftOut { key, reason })
            .collect();
        Some(Self {
            name: name.to_owned(),
            notes: Vec::new(),
            kept,
            left_out,
        })
    }

    /// The ticked keys as the store is to write them, checked again: a form
    /// changed by hand sets no other key.
    pub(crate) fn front_matter(&self, place: &Place<'_>) -> Result<Fields, WebError> {
        self.kept
            .iter()
            .filter(|kept| kept.keep)
            .map(|kept| match place.check(&kept.key, &kept.value) {
                Ok(key) => Ok((key, literal(&kept.value))),
                Err(reason) => Err(invalid(format!(
                    "\"{}\" {reason}. Clear its box, or upload the file again.",
                    kept.key
                ))),
            })
            .collect()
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
    let text = request.form("upload").unwrap_or("");
    let size = size_of(text);
    if size as u64 > limit {
        return Err(invalid(format!(
            "\"{name}\" is {size} bytes, over the limit of {limit} (server.max_document_bytes)."
        )));
    }
    let upload = read(text).map_err(|why| invalid(format!("\"{name}\" cannot be used: {why}.")))?;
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
    let place = Place::new(store, &chosen.project, &chosen.doc_type, None)?;
    let uploaded = Uploaded {
        notes,
        ..Uploaded::new(name, &upload.others, upload.left_out, &place)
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
/// `upload`: the new file page filled in from the file, for who may add
/// one (AMD01-REQ-06). Nothing is stored. A file that cannot be used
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
    editing::may_add_file(state, session, &document)?;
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
    let path = stem(name).unwrap_or_default();
    let place = Place::new(store, &document.project, &document.doc_type, Some(path))?;
    let uploaded = Uploaded::new(name, &upload.others, left_out, &place);
    let form = FileForm {
        path,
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

    fn names(left_out: &[LeftOut]) -> Vec<&str> {
        left_out.iter().map(|l| l.key.as_str()).collect()
    }

    /// AMD01-D-06: a kept key is on the built-in list of every type.
    #[test]
    fn every_kept_key_is_on_the_built_in_list() {
        let list = KeyList::built_in().unwrap();
        let types = crate::config::Config::default().documents.types;
        assert!(types.iter().any(|t| t == "notes"));
        for doc_type in &types {
            for file in [None, Some("notes")] {
                let rules = list.rules_for(doc_type, file);
                for key in KEPT_KEYS {
                    assert!(rules.get(key).is_some(), "{doc_type} {file:?} {key}");
                }
            }
        }
    }

    #[test]
    fn a_kept_value_is_stored_as_written() {
        for (text, stored) in [
            ("a ${now}", "a $${now}"),
            ("$${client}", "$$${client}"),
            ("$5", "$5"),
        ] {
            assert_eq!(literal(&text.into()), Value::from(stored));
            assert_eq!(
                literal(&serde_json::json!([text, 1])),
                serde_json::json!([stored, 1])
            );
        }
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
                &["title", "project", "type", "status"][..],
            ),
            ("---\ntitle: Added\n---\n\nText\n", "# Added\n\nText\n", &[]),
            ("Text\n", "Text\n", &[]),
        ] {
            let (got, keys) = read(text).unwrap().as_file();
            assert_eq!(got, content, "{text}");
            assert_eq!(names(&keys), left_out, "{text}");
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
        assert_eq!(names(&odd.left_out), ["tags"]);
    }

    #[test]
    fn the_other_keys_are_named_and_the_body_is_kept() {
        let upload = read(
            "\u{feff}---\r\nid: JD-9\r\ntitle: T\r\nstatus: review\r\nauthor: me\r\n---\r\n\r\n# T\r\nA\rB\r\n---\r\nC",
        )
        .unwrap();
        assert_eq!(upload.others.keys().collect::<Vec<_>>(), ["id", "author"]);
        assert_eq!(names(&upload.left_out), [""; 0]);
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
            "---\n\nNote: text under a rule.\n",
            "---\n# Heading: one\nNote: text\n",
            "---\n\n# Title: a heading\n",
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
            ("---\nNote: x\nText\n", "not closed"),
            ("---\n\ntitle: x\nText\n", "not closed"),
            ("---\n# a comment\n\nrelated_plans: [JD-1]\n", "not closed"),
            ("---\n\nx_mine: 1\n", "not closed"),
            ("a\0b", "not a text file"),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.contains(why), "{text}: {error}");
        }
    }
}
