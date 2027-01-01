//! The document view: one file of a document at one revision, rendered or
//! as stored, with its properties, its other files, its revisions and an
//! "On this page" list.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;

use super::super::assets::{self, Urls};
use super::super::link_map::{self, LinkMap};
use super::super::markdown::{self, ApprovalRecord, CommentState, QuickDocument, Resolver, Target};
use super::super::on_this_page::{Listed, listed};
use super::super::plantuml::Diagrams;
use super::super::quick_links::QuickLinks;
use super::super::{Session, WebError, WebRequest, WebState, redirect, render};
use super::answering::{self, Answering};
use super::view::SessionView;
use super::{Chrome, Section, actor, link, refused_with_link};
use crate::document::front_matter::{self, SERVER_OWNED};
use crate::document::headings::Headings;
use crate::document::is_project_key;
use crate::document::links::{QuickParse, quick_link_at};
use crate::store::{self, Capability, Fetched, FileInfo, Store};
use crate::web::key_names::{Author, KeyNames};

/// Most revisions the picker links; the History tab has the rest.
const PICKER_REVISIONS: u64 = 30;

/// The star form's `back` on the Overview, the only place besides the
/// document itself that a star returns to (JD-156 D-16).
const BACK_TO_OVERVIEW: &str = "overview";

/// Links resolved against the store, for the renderer.
pub(crate) struct StoreResolver<'s> {
    store: &'s Store,
    /// The project whose titles wiki links name; `None` before the create
    /// page's is chosen, when they name nothing (JD-159 AMD02-D-02).
    project: Option<&'s str>,
    /// The document shown, when it is multi-file: links may name its files.
    folder: Option<&'s str>,
    /// What the reader views: a link to a document of a project hidden
    /// from them names nothing (JD-148 REQ-03).
    view: &'s SessionView,
    /// The headings of the files read so far, by document and file.
    headings: RefCell<HashMap<HeadingsOf, Rc<Headings>>>,
}

/// A document's ID and one of its files (`None`: its main file).
type HeadingsOf = (String, Option<String>);

impl<'s> StoreResolver<'s> {
    /// A resolver for a text of `project`, in the multi-file document
    /// `folder`, as `view` sees it. One serves a whole page, so what it
    /// keeps is read once.
    pub(super) fn new(
        store: &'s Store,
        project: Option<&'s str>,
        folder: Option<&'s str>,
        view: &'s SessionView,
    ) -> Self {
        Self {
            store,
            project,
            folder,
            view,
            headings: RefCell::default(),
        }
    }

    /// The resolver for a text of `document`: its own or a comment's.
    pub(crate) fn of(
        store: &'s Store,
        document: &'s store::DocumentInfo,
        view: &'s SessionView,
    ) -> Self {
        let folder = document.multifile.then_some(document.id.as_str());
        Self::new(store, Some(&document.project), folder, view)
    }

    /// Whether the document `id` is in a project the reader may see; one
    /// that does not exist is left to the caller.
    fn sees(&self, id: &str) -> bool {
        match self.store.document_project(id) {
            Ok(Some(project)) => self.view.sees(&project),
            Ok(None) => true,
            Err(_) => false,
        }
    }
}

impl Resolver for StoreResolver<'_> {
    fn wiki(&self, target: &str) -> Option<Target> {
        if let Some(project) = self.project
            && let Ok(Some(id)) = self.store.find_by_title(project, target)
        {
            return Some(Target { id, file: None });
        }
        let folder = self.folder?;
        let file = self.store.find_file(folder, target).ok().flatten()?;
        Some(Target {
            id: folder.to_owned(),
            file: Some(file),
        })
    }

    fn document(&self, id: &str) -> bool {
        self.store
            .document_info(id)
            .is_ok_and(|info| self.view.sees(&info.project))
    }

    fn quick_document(&self, id: &str) -> QuickDocument {
        if !self.sees(id) {
            return QuickDocument::Missing;
        }
        match self.store.document_info(id) {
            Ok(info) => QuickDocument::Live {
                inside: self.view.covers(&info.project),
                title: info.title,
                revision: info.revision,
            },
            Err(store::Error::Archived(_)) => QuickDocument::Archived,
            Err(_) => QuickDocument::Missing,
        }
    }

    fn comment(&self, id: &str, number: u64) -> CommentState {
        if !self.sees(id) {
            return CommentState::Missing;
        }
        match self.store.find_comment(id, number) {
            Ok(Some(row)) if row.removed_at.is_some() => CommentState::Removed,
            Ok(Some(_)) => CommentState::Live,
            Ok(None) | Err(_) => CommentState::Missing,
        }
    }

    fn approval(&self, id: &str, number: u64) -> Option<ApprovalRecord> {
        if !self.sees(id) {
            return None;
        }
        let (record, withdrawn) = self.store.find_approval(id, number).ok()??;
        Some(match record.withdraws {
            Some(of) => ApprovalRecord::Withdrawal { of },
            None => ApprovalRecord::Approval {
                file: record.file,
                withdrawn,
            },
        })
    }

    fn files(&self, id: &str, revision: Option<u64>) -> store::LinkFiles {
        if !self.sees(id) {
            return store::LinkFiles::default();
        }
        self.store.link_files(id, revision).unwrap_or_else(|error| {
            tracing::warn!(document = id, %error, "a quick link's files could not be read");
            store::LinkFiles::default()
        })
    }

    fn key_list(&self, id: &str) -> Option<std::sync::Arc<crate::document::keys::KeyList>> {
        self.store.short_form_list(id)
    }

    fn headings(&self, id: &str, file: Option<&str>) -> Rc<Headings> {
        let key = (id.to_owned(), file.map(str::to_owned));
        if let Some(known) = self.headings.borrow().get(&key) {
            return Rc::clone(known);
        }
        let mut read = Rc::default();
        if self.sees(id) {
            let fetched = match file {
                Some(file) => self.store.get_file(id, file, None),
                None => self.store.get(id, None),
            };
            match fetched {
                Ok(fetched) => read = Rc::new(Headings::of(&fetched.markdown)),
                Err(error) => {
                    tracing::warn!(document = id, %error, "a quick link's headings could not be read");
                }
            }
        }
        self.headings.borrow_mut().insert(key, Rc::clone(&read));
        read
    }
}

/// One shown value of a property.
pub(crate) enum PropValue {
    Text(String),
    Document(String),
    Url(String),
}

/// One front matter key and its values.
pub(crate) struct Property {
    pub(crate) key: String,
    pub(crate) values: Vec<PropValue>,
}

/// A link in a side list, marked when it is the page shown.
pub(crate) struct Link {
    pub(crate) href: String,
    pub(crate) label: String,
    pub(crate) current: bool,
}

#[derive(Template)]
#[template(path = "document.html")]
struct DocumentPage<'a> {
    title: &'a str,
    facts: &'a Facts,
    /// The shown revision's author, with a renamed key's current name.
    revision_author: Author,
    assets: Urls,
    chrome: Chrome<'a>,
    fetched: &'a Fetched,
    /// The file shown, for a sub-file.
    file: Option<&'a str>,
    source: bool,
    rendered: String,
    /// `admin.web_text_width` for the text's cap (`app.js`); 0 for none.
    text_width: u32,
    needs_pele: bool,
    /// highlight.js's address when the text has code for it (`app.js`
    /// loads it).
    highlight: Option<&'static str>,
    markdown: &'a str,
    tags: Vec<String>,
    aliases: Vec<String>,
    properties: Vec<Property>,
    /// The Files panel, as a tree flattened for the template.
    files: Vec<FileItem>,
    revisions: Vec<Link>,
    older: bool,
    headings: Vec<Listed>,
    rendered_href: String,
    source_href: String,
    latest_href: String,
    history_href: String,
    /// The print page of the revision and file shown (JD-84 REQ-07).
    print_href: String,
    download_href: String,
    /// All files as a `.tgz`, for a multi-file document.
    archive_href: Option<String>,
    /// What the last action did, when the URL says.
    notice: Option<String>,
    /// The notice's class: `ok`, or `warn` for an action that needs
    /// following up (JD-124 AMD02-REQ-04).
    notice_kind: &'static str,
    /// What the Actions menu offers.
    menu: Menu,
    /// The stream of the document's revisions, on its latest revision
    /// only: the page then updates itself (`document.js`).
    live: Option<String>,
    /// The star toggle, for a signed-in user (JD-84 REQ-11).
    star: Option<String>,
    /// The link map, on the latest revision only (JD-122).
    link_map: Option<LinkMap>,
    /// The Comments tab, unless the comments cannot be read (JD-137).
    comments_tab: Option<super::comments::CommentsTab>,
    /// The Approvals tab, unless the approvals cannot be read (JD-173).
    approvals_tab: Option<super::approvals::ApprovalsTab>,
    /// What the document asks (JD-173 REQ-01), on the latest revision: on
    /// the main page every file's request, on a file's page its own.
    outstanding: super::approvals::Outstanding,
    /// What the page shows of the questions of its text (JD-179 REQ-03).
    answering: Answering,
}

impl DocumentPage<'_> {
    /// The approval page the button beside Actions opens, the first
    /// request's, and which file that is on.
    fn answer(&self) -> Option<(&str, &str)> {
        let first = self.outstanding.requests.first()?;
        let shown = first.file.as_ref().map(|(name, _)| name.as_str());
        let on = shown.or(self.file).unwrap_or("the main file");
        Some((first.answer.as_deref()?, on))
    }
}

/// The Actions menu of the page shown.
pub(crate) struct Menu {
    /// The structural action it offers.
    pub(crate) offer: Offer,
    /// Whether it offers to archive the document: on the latest revision
    /// of its main page.
    pub(crate) archive: bool,
    /// The statuses Change status offers, on the latest revision of the
    /// main page, to a signed-in user, while the status workflow is on
    /// (JD-128 D-05); empty for no action.
    pub(crate) statuses: Vec<String>,
    /// Add new comment…, to a signed-in user on a multi-file document
    /// (JD-137 REQ-13); the page it opens, when offered.
    pub(crate) comment: Option<String>,
    /// The document's attention flag, on the latest revision of its main
    /// page (JD-159 REQ-09): the notice shows it to every reader.
    pub(crate) attention: Option<String>,
    /// Resolve attention with comment, on the latest revision of a flagged
    /// document's main page, to a user `may_write` allows, on every type
    /// (JD-159 REQ-09); the page it opens, when offered.
    pub(crate) resolve: Option<String>,
    /// Edit, on the latest revision of a file of an editable type, to a
    /// user `may_write` allows (JD-141 REQ-08); the edit page, when
    /// offered.
    pub(crate) edit: Option<String>,
    /// New file, on the latest revision, to who may edit the document
    /// (JD-159 REQ-04); the page it opens, when offered.
    pub(crate) new_file: Option<String>,
    /// Upload file's dialog, offered with New file (JD-159 AMD01-REQ-06).
    pub(crate) upload: Option<super::upload::Dialog>,
    /// Revert to this revision…, on an earlier revision of the main page,
    /// to a user `may_write` allows (JD-141 REQ-10).
    pub(crate) revert: Option<Revert>,
}

/// The revert dialog's revisions.
pub(crate) struct Revert {
    /// The revision shown, which the revert brings back.
    pub(crate) version: u64,
    /// The latest revision, as the page saw it.
    pub(crate) latest: u64,
}

impl Menu {
    /// The menu of `document`'s page for `session`, at revision `pinned`
    /// (`None` for the latest) of `file` (`None` for the main file).
    fn of(
        store: &Store,
        state: &WebState,
        session: &Session,
        document: &store::DocumentInfo,
        (pinned, file): (Option<u64>, Option<&str>),
    ) -> Self {
        let main_latest = pinned.is_none() && file.is_none();
        // What the person's role allows here (JD-148 REQ-04).
        let may = |capability| session.roles.allows(&document.project, capability);
        let user = session.admin.user().is_some();
        let editable =
            pinned.is_none() && super::editing::may_edit(state, session, document).is_ok();
        let addable =
            pinned.is_none() && super::editing::may_add_file(state, session, document).is_ok();
        let attention = main_latest
            .then(|| store.attention_text(&document.id))
            .transpose()
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot read the attention flag of {}", document.id);
                None
            })
            .flatten();
        Self {
            new_file: addable.then(|| format!("/admin/documents/{}/files/new", document.id)),
            upload: addable.then(|| super::upload::Dialog::file(store, state, &document.id)),
            revert: pinned
                .filter(|version| {
                    file.is_none()
                        && *version < document.revision
                        && super::editing::may_write(session, &document.project).is_ok()
                })
                .map(|version| Revert {
                    version,
                    latest: document.revision,
                }),
            edit: editable.then(|| super::editing::edit_href(&document.id, file)),
            resolve: (attention.is_some()
                && document.multifile
                && super::attention::may_resolve(session, document).is_ok())
            .then(|| super::attention::page_href(&document.id)),
            attention,
            comment: (document.multifile && user && may(Capability::Comment))
                .then(|| format!("/admin/documents/{}/comments/new", document.id)),
            archive: main_latest && may(Capability::Write),
            statuses: if main_latest && user && may(Capability::Write) {
                store.status_choices(&document.doc_type, &document.status)
            } else {
                Vec::new()
            },
            offer: match (pinned, document.multifile, file) {
                _ if !may(Capability::ManageProject) => Offer::Nothing,
                (None, false, None) => Offer::Convert,
                (None, true, Some(_)) => Offer::Move,
                _ => Offer::Nothing,
            },
        }
    }
}

/// What the Actions menu offers on the page shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offer {
    /// Nothing: an older revision, or a multi-file document's main file.
    Nothing,
    /// Convert, on the latest single-file document.
    Convert,
    /// Move this file, on the latest revision of a multi-file document's
    /// file.
    Move,
}

/// The document's title, status, type and server facts as the page shows
/// them. They come from the stored front matter of the main file shown, so
/// an older revision shows its own. A file of a multi-file document stores
/// none of them, so its page shows the document's current ones, labelled as
/// current on an older revision.
pub(crate) struct Facts {
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) doc_type: String,
    pub(crate) created: String,
    /// Who created it, with a renamed key's current name (JD-108).
    pub(crate) created_by: Author,
    pub(crate) updated: String,
    /// Who wrote the revision, as `created_by`.
    pub(crate) updated_by: Author,
    pub(crate) client: String,
    /// Whether these are the current values on an older revision's page.
    pub(crate) current: bool,
}

fn facts(
    document: &crate::store::DocumentInfo,
    fields: &front_matter::Fields,
    sub_file: bool,
    pinned: bool,
    names: &KeyNames,
) -> Facts {
    // A key the stored front matter lacks falls back to the current value.
    let stored = |key: &str, now: &str| {
        fields
            .get(key)
            .filter(|_| !sub_file)
            .and_then(Value::as_str)
            .unwrap_or(now)
            .to_owned()
    };
    // The key IDs a main file records (JD-108); a file of a multi-file
    // document shows the document's names, whose IDs it lacks.
    let key = |name: &str| {
        fields
            .get(name)
            .filter(|_| !sub_file)
            .and_then(Value::as_str)
    };
    Facts {
        title: stored("title", &document.title),
        status: stored("status", &document.status),
        doc_type: stored("type", &document.doc_type),
        created: stored("created", &document.created),
        created_by: names.author(
            &stored("created_by", &document.created_by),
            key("created_by_key"),
        ),
        updated: stored("updated", &document.updated),
        updated_by: names.author(
            &stored("updated_by", &document.updated_by),
            key("updated_by_key"),
        ),
        client: stored("client", &document.client),
        current: sub_file && pinned,
    }
}

/// The key ID that wrote `revision`, from a main file's `fields`: only when
/// the main file was written in that revision, since a sub-file write leaves
/// it, and its key, as they were (JD-108 amendment 01).
fn revision_key(fields: &front_matter::Fields, sub_file: bool, revision: u64) -> Option<&str> {
    fields
        .get("revision")
        .and_then(Value::as_u64)
        .filter(|written| !sub_file && *written == revision)
        .and(fields.get("updated_by_key"))
        .and_then(Value::as_str)
}

/// The URL of this page with `file`, `version` and `view`.
pub(crate) fn href(id: &str, file: Option<&str>, version: Option<u64>, source: bool) -> String {
    let version = version.map(|v| v.to_string());
    link(
        &format!("/admin/documents/{id}"),
        &[
            ("file", file),
            ("version", version.as_deref()),
            ("view", source.then_some("source")),
        ],
    )
}

/// The `version` the query asks for, if any.
fn version(request: &WebRequest) -> Result<Option<u64>, WebError> {
    match request.query("version").filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => v.parse::<u64>().map(Some).map_err(|_| {
            WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                format!("\"{v}\" is not a revision number"),
            )
        }),
    }
}

/// Adds `id` to a signed-in user's recently viewed list (JD-88 REQ-03): a
/// failure is logged and never fails the page.
fn record_view(store: &Store, session: &Session, id: &str) {
    if let Some(user) = session.admin.user()
        && let Err(error) = store.record_view(&user.id, id)
    {
        tracing::warn!(%error, %id, "cannot record a recently viewed document");
    }
}

/// A redirect to the main file's own address when `file` names the main
/// file: it has one address, so the page never takes it for a sub-file
/// (JD-108 AMD02-REQ-03). Anything else, errors included, is left to the
/// page.
fn main_file_address(
    store: &Store,
    id: &str,
    file: Option<&str>,
    version: Option<u64>,
    source: bool,
) -> Option<Response> {
    let name = file?;
    matches!(store.names_main_file(id, name), Ok(true))
        .then(|| redirect(&href(id, None, version, source)))
}

/// The address the quick link in `?open=` opens: what follows the ID in
/// it, as in `/admin/documents/JD-137?open=%2FAMD01`. A link to a document
/// outside the reader's project set has such an address when its own would
/// show a file's name or a heading that its author did not write (JD-164
/// D-21). `None` without one, or when it names nothing: the page is then
/// the document's.
fn opened(store: &Store, session: &Session, request: &WebRequest, id: &str) -> Option<Response> {
    let after = request.query("open").filter(|open| !open.is_empty())?;
    let text = format!("(({id}{after}))");
    let (QuickParse::Link(link), len) = quick_link_at(&text)? else {
        return None;
    };
    let resolver = StoreResolver::new(store, None, None, &session.view);
    let address = QuickLinks::new(&resolver).address(&link).ok()?;
    (len == text.len()).then(|| redirect(&address))
}

/// A multi-file document's files at `version` (none for a single file).
fn listed_files(
    store: &Store,
    document: &store::DocumentInfo,
    version: Option<u64>,
) -> Result<Vec<FileInfo>, WebError> {
    if !document.multifile {
        return Ok(Vec::new());
    }
    store
        .list_files(&document.id, version)
        .map_err(|e| WebError::from_store(&e))
}

/// `GET /admin/documents/{id}`.
pub(crate) fn view(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let version = version(request)?;
    let file = request.query("file").filter(|f| !f.is_empty());
    let source = request.query("view") == Some("source");
    if let Some(to) = opened(store, session, request, id)
        .or_else(|| main_file_address(store, id, file, version, source))
    {
        return Ok(to);
    }
    let fetched = fetch(store, id, file, version)?;
    let document = &fetched.document;
    record_view(store, session, &document.id);
    let files = listed_files(store, document, version)?;
    let view = &session.view;
    let resolver = StoreResolver::of(store, document, view);
    let (answering, rendered) = if source {
        (Answering::default(), markdown::Rendered::default())
    } else {
        render_page(store, state, session, &fetched, file, &resolver)?
    };
    let body = (!source).then_some(&rendered);
    let link_map = page_link_map(store, state, session, &fetched, file, &resolver, body)?;
    let fields = front_matter::parse(&fetched.markdown)
        .map(|parsed| parsed.fields)
        .unwrap_or_default();
    let shown_version = fetched.revision.revision;
    let latest = document.revision;
    let pinned = (shown_version != latest).then_some(shown_version);
    // Print and the downloads name the revision on screen, the latest one
    // too, so a later write cannot change what they give (JD-84 amendment
    // 01, AMD01-REQ-07).
    let shown_text = shown_version.to_string();
    let names = KeyNames::load(store, state.options.current_key_names)
        .map_err(|e| WebError::from_store(&e))?;
    let facts = facts(document, &fields, file.is_some(), pinned.is_some(), &names);
    let revision_author = names.author(
        &fetched.revision.author,
        revision_key(&fields, file.is_some(), shown_version),
    );
    let page = DocumentPage {
        revision_author,
        title: &facts.title,
        facts: &facts,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Documents, "").draft_done(
            saved_draft(request, session, document, file),
            request.query("sent"),
        ),
        file,
        source,
        needs_pele: rendered.needs_pele,
        highlight: highlight_src(&rendered),
        rendered: rendered.html,
        text_width: state.options.text_width,
        markdown: &fetched.markdown,
        tags: strings(fields.get("tags")),
        aliases: strings(fields.get("aliases")),
        properties: properties(&fields, &resolver, file.is_some()),
        files: file_tree(&document.id, &files, file, pinned),
        revisions: revision_links(&document.id, file, source, latest, shown_version),
        older: latest > PICKER_REVISIONS,
        headings: listed(rendered.headings, state.options.toc_depth),
        rendered_href: href(&document.id, file, pinned, false),
        source_href: href(&document.id, file, pinned, true),
        latest_href: href(&document.id, file, None, source),
        live: pinned
            .is_none()
            .then(|| format!("/admin/documents/{}/stream", document.id)),
        notice: notice(request, document, file),
        notice_kind: notice_kind(request, document),
        menu: Menu::of(store, state, session, document, (pinned, file)),
        history_href: link(
            &format!("/admin/documents/{}/history", document.id),
            &[("file", file)],
        ),
        print_href: link(
            &format!("/admin/documents/{}/print", document.id),
            &[("file", file), ("version", Some(&shown_text))],
        ),
        download_href: link(
            &format!("/admin/documents/{}/download", document.id),
            &[("file", file), ("version", Some(&shown_text))],
        ),
        archive_href: document.multifile.then(|| {
            link(
                &format!("/admin/documents/{}/download", document.id),
                &[("archive", Some("true")), ("version", Some(&shown_text))],
            )
        }),
        star: star_toggle(store, session, &document.id, file),
        link_map,
        comments_tab: super::comments::tab(store, &document.id),
        approvals_tab: super::approvals::tab(store, &document.id),
        outstanding: super::approvals::outstanding(store, session, document, file, pinned),
        answering,
        fetched: &fetched,
    };
    let needs_pele = page.needs_pele;
    let response = render(StatusCode::OK, &page);
    Ok(if needs_pele {
        with_pele_policy(response, state)
    } else {
        response
    })
}

/// The document, or one of its files, at `version` (the latest when
/// `None`).
fn fetch(
    store: &Store,
    id: &str,
    file: Option<&str>,
    version: Option<u64>,
) -> Result<Fetched, WebError> {
    match file {
        Some(file) => store.get_file(id, file, version),
        None => store.get(id, version),
    }
    .map_err(|e| refused(&e))
}

/// One of `project`'s own files (`AGENTS.md`, `ABOUT.md`) rendered as a
/// document body is, its wiki links resolved in the project (JD-89 REQ-06).
pub(crate) fn render_project_file(
    store: &Store,
    state: &WebState,
    view: &SessionView,
    project: Option<&str>,
    markdown: &str,
) -> markdown::Rendered {
    let resolver = StoreResolver::new(store, project, None, view);
    render_body(store, state, markdown, &resolver)
}

/// The link map, on the latest revision only (JD-122). Its text links come
/// from the render; the Source view, which does not render, runs it once
/// for them alone (D-14).
fn page_link_map(
    store: &Store,
    state: &WebState,
    session: &Session,
    fetched: &Fetched,
    file: Option<&str>,
    resolver: &StoreResolver<'_>,
    rendered: Option<&markdown::Rendered>,
) -> Result<Option<LinkMap>, WebError> {
    let document = &fetched.document;
    if fetched.revision.revision != document.revision {
        return Ok(None);
    }
    let text = match rendered {
        Some(rendered) => rendered.links.clone(),
        None => markdown::render_with(&fetched.markdown, resolver, &Diagrams::Source).links,
    };
    let closed = &state.options.board.closed_statuses;
    link_map::build(store, &session.view, document, file, &text, closed)
        .map(Some)
        .map_err(|e| WebError::from_store(&e))
}

/// `markdown` (a comment's text) rendered as the body of `document` is,
/// its links resolved in its project and folder (JD-137 REQ-13).
pub(crate) fn render_markdown(
    store: &Store,
    state: &WebState,
    view: &SessionView,
    document: &store::DocumentInfo,
    markdown: &str,
) -> markdown::Rendered {
    let resolver = StoreResolver::of(store, document, view);
    render_body(store, state, markdown, &resolver)
}

/// highlight.js's address when `rendered` has code for it (JD-141
/// amendment 01 D-09), for the `data-highlight-src` `app.js` loads it from.
pub(crate) fn highlight_src(rendered: &markdown::Rendered) -> Option<&'static str> {
    rendered
        .needs_highlight
        .then(|| crate::web::assets::url("highlight.min.js"))
}

/// `markdown` rendered, with its `PlantUML` sources saved for the image
/// cache when the server draws them.
pub(crate) fn render_body(
    store: &Store,
    state: &WebState,
    markdown: &str,
    resolver: &StoreResolver<'_>,
) -> markdown::Rendered {
    let rendered = markdown::render_with(markdown, resolver, &state.options.diagrams);
    kept(store, state, rendered)
}

/// The text of `fetched`, and what its page has for answering its
/// questions: only the latest revision asks (JD-179 REQ-03).
fn render_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    fetched: &Fetched,
    file: Option<&str>,
    resolver: &StoreResolver<'_>,
) -> Result<(Answering, markdown::Rendered), WebError> {
    let document = &fetched.document;
    if fetched.revision.revision != document.revision {
        let rendered = render_body(store, state, &fetched.markdown, resolver);
        return Ok((Answering::default(), rendered));
    }
    let answering = answering::of(store, state, session, document, file, resolver)?;
    let rendered = render_asking(store, state, &fetched.markdown, resolver, &answering);
    Ok((answering, rendered))
}

/// [`render_body`] for the latest revision's page, with what `answering`
/// shows of each question.
fn render_asking(
    store: &Store,
    state: &WebState,
    markdown: &str,
    resolver: &StoreResolver<'_>,
    answering: &Answering,
) -> markdown::Rendered {
    let controls = |id: &str, anchor: Option<&str>| answering.control(id, anchor);
    let rendered = markdown::render_asking(markdown, resolver, &state.options.diagrams, &controls);
    kept(store, state, rendered)
}

/// `rendered`, with its `PlantUML` sources saved.
fn kept(store: &Store, state: &WebState, mut rendered: markdown::Rendered) -> markdown::Rendered {
    // With `admin.web_code_highlighting` off, no page offers highlight.js
    // (JD-141 amendment 01 D-10).
    rendered.needs_highlight &= state.options.code_highlighting;
    let cache = super::super::plantuml::Cache::new(&store.paths().state_dir);
    if let Err(error) = cache.save_sources(&rendered.diagrams) {
        tracing::warn!(%error, "cannot save PlantUML sources to the image cache");
    }
    rendered
}

#[derive(Template)]
#[template(path = "print.html")]
struct PrintPage<'a> {
    facts: &'a Facts,
    assets: Urls,
    id: &'a str,
    file: Option<&'a str>,
    revision: u64,
    at: &'a str,
    rendered: String,
    needs_pele: bool,
    highlight: Option<&'static str>,
    back_href: String,
}

/// `GET /admin/documents/{id}/print`: the revision and file the document
/// page shows (the same `file` and `version`), alone in the light theme,
/// to print or save as PDF (JD-84 REQ-07).
pub(crate) fn print(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let view = &session.view;
    let version = version(request)?;
    let file = request.query("file").filter(|f| !f.is_empty());
    let fetched = fetch(store, id, file, version)?;
    let document = &fetched.document;
    let resolver = StoreResolver::of(store, document, view);
    let rendered = render_body(store, state, &fetched.markdown, &resolver);
    let fields = front_matter::parse(&fetched.markdown)
        .map(|parsed| parsed.fields)
        .unwrap_or_default();
    let shown = fetched.revision.revision;
    let pinned = (shown != document.revision).then_some(shown);
    // The print page names no authors, so it reads no key names.
    let facts = facts(
        document,
        &fields,
        file.is_some(),
        pinned.is_some(),
        &KeyNames::default(),
    );
    let page = PrintPage {
        facts: &facts,
        assets: assets::urls(&state.default_look()),
        id: &document.id,
        file,
        revision: shown,
        at: &fetched.revision.at,
        needs_pele: rendered.needs_pele,
        highlight: highlight_src(&rendered),
        rendered: rendered.html,
        back_href: href(&document.id, file, pinned, false),
    };
    let response = render(StatusCode::OK, &page);
    Ok(if page.needs_pele {
        with_pele_policy(response, state)
    } else {
        response
    })
}

/// `response` with the policy a page that loads Pele needs: the usual one
/// plus `style-src-attr 'unsafe-inline'` (Pele styles the SVG it draws).
pub(crate) fn with_pele_policy(mut response: Response, state: &WebState) -> Response {
    let policy = format!(
        "{}{}",
        state.csp.to_str().unwrap_or("default-src 'none'"),
        super::super::PELE_STYLE_ATTRIBUTES
    );
    if let Ok(value) = axum::http::HeaderValue::from_str(&policy) {
        response
            .headers_mut()
            .insert(axum::http::header::CONTENT_SECURITY_POLICY, value);
    }
    response
}

/// The refusal for a document that cannot be shown; an archived one links
/// to the Archive.
pub(crate) fn refused(error: &store::Error) -> WebError {
    let refusal = WebError::from_store(error);
    if matches!(error, store::Error::Archived(_)) {
        return refusal.with_link(
            "Archived",
            ("/admin/archive", "Find it in the Archive"),
            None,
        );
    }
    refusal
}

/// `GET /admin/documents/{id}/download`: the file as `joedocs get -f`
/// writes it, or with `archive=true` every file as `get --archive` does.
pub(crate) fn download(
    store: &Store,
    request: &WebRequest,
    id: &str,
) -> Result<Response, WebError> {
    let version = version(request)?;
    let file = request.query("file").filter(|f| !f.is_empty());
    // The page's links always name the revision shown (JD-84 amendment
    // 01); the file name carries it only when it is no longer the latest,
    // as before. The latest revision comes from the metadata alone
    // (JD-86): no body is read to name the file.
    let named = match version {
        Some(asked) => {
            let latest = store.document_info(id).map_err(|e| refused(&e))?;
            (asked != latest.revision).then_some(asked)
        }
        None => None,
    };
    if request.query("archive") == Some("true") {
        let bytes = crate::admin::folder_archive(store, id, version).map_err(|e| failed(&e))?;
        return Ok(attachment(
            bytes,
            "application/gzip",
            &download_name(id, None, named, "tgz"),
        ));
    }
    let markdown = match file {
        Some(file) => crate::admin::fetch_file(store, id, file, version),
        None => crate::admin::fetch(store, id, version),
    }
    .map_err(|e| failed(&e))?;
    Ok(attachment(
        markdown.into_bytes(),
        "text/markdown; charset=utf-8",
        &download_name(id, file, named, "md"),
    ))
}

/// The refusal for an admin operation that failed.
fn failed(error: &crate::Error) -> WebError {
    match error {
        crate::Error::Store(error) => refused(error),
        crate::Error::Archived(id) => refused(&store::Error::Archived(id.clone())),
        other => {
            tracing::error!(error = %other, "web download failed");
            WebError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
        }
    }
}

/// `bytes` as a download named `name`.
fn attachment(bytes: Vec<u8>, content_type: &'static str, name: &str) -> Response {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse as _;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// A download's file name, ASCII letters, digits, `.`, `_` and `-` only:
/// `JD-3-items-first-r2.md` for file `items/first` of JD-3 at revision 2.
fn download_name(id: &str, file: Option<&str>, version: Option<u64>, extension: &str) -> String {
    let safe = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    };
    let mut name = safe(id);
    if let Some(file) = file {
        name.push('-');
        name.push_str(&safe(file));
    }
    match version {
        Some(version) => format!("{name}-r{version}.{extension}"),
        None => format!("{name}.{extension}"),
    }
}

/// The draft a successful edit or create is done with (JD-141 AMD01-D-02):
/// the edit page's for `done=edited`, the create page's for `done=created`.
fn saved_draft(
    request: &WebRequest,
    session: &Session,
    document: &crate::store::DocumentInfo,
    file: Option<&str>,
) -> Option<String> {
    match request.query("done")? {
        "edited" => Some(super::editing::draft_key(
            session,
            &format!("/admin/documents/{}/edit", document.id),
            &file.map(|f| format!("?file={f}")).unwrap_or_default(),
        )),
        "created" => Some(super::editing::draft_key(
            session,
            "/admin/documents",
            &format!("?project={}", document.project),
        )),
        "file-created" => Some(super::editing::draft_key(
            session,
            &format!("/admin/documents/{}/files", document.id),
            "",
        )),
        _ => None,
    }
}

/// The line that reports what an action did, from the `done` (and `from`)
/// the action redirected with. Only these known codes are shown.
fn notice(
    request: &WebRequest,
    document: &crate::store::DocumentInfo,
    file: Option<&str>,
) -> Option<String> {
    let (id, revision) = (&document.id, document.revision);
    let from = request.query("from").filter(|f| !f.is_empty());
    match request.query("done")? {
        "unarchived" => Some(format!(
            "Restored {id} from the archive; it is now at revision {revision}."
        )),
        // The restore could not convert it (JD-124 AMD02-REQ-04); the
        // store's warning text is not carried, only this fixed code. Once
        // the document is multi-file the address is stale (JD-126).
        "unarchived-single" if !document.multifile => Some(format!(
            "Restored {id} from the archive at revision {revision}, as a single-file document: it could not be converted to multi-file."
        )),
        "edited" => Some(format!("Saved {id}; it is now at revision {revision}.")),
        "created" => Some(format!("Created {id}.")),
        "file-created" => Some(format!(
            "Created {}; {id} is now at revision {revision}.",
            file?
        )),
        "reverted" => {
            let version = from?.parse::<u64>().ok()?;
            Some(format!(
                "Reverted {id} to revision {version}; it is now at revision {revision}."
            ))
        }
        "converted" => Some(format!(
            "Converted {id} to a multi-file document at revision {revision}."
        )),
        "status" => Some(format!(
            "Changed the status of {id} to {}; it is now at revision {revision}.",
            document.status
        )),
        "moved" => {
            let source = from?.parse::<crate::document::DocumentId>().ok()?;
            let links = match request.query("links").and_then(|n| n.parse::<u64>().ok()) {
                None => String::new(),
                Some(0) => " No links to it were found.".to_owned(),
                Some(1) => " The links to it in 1 document were rewritten.".to_owned(),
                Some(n) => format!(" The links to it in {n} documents were rewritten."),
            };
            Some(format!(
                "Moved here from {source}; {id} is now at revision {revision}.{links}"
            ))
        }
        "restored" => {
            let version = from?.parse::<u64>().ok()?;
            Some(format!(
                "Restored {} as it was at revision {version}; {id} is now at revision {revision}.",
                file?
            ))
        }
        _ => None,
    }
}

/// The class of [`notice`]'s line: `warn` for a restore left single-file
/// while the document still is, else `ok`.
fn notice_kind(request: &WebRequest, document: &crate::store::DocumentInfo) -> &'static str {
    if request.query("done") == Some("unarchived-single") && !document.multifile {
        "warn"
    } else {
        "ok"
    }
}

/// A link back to document `id`, for a refused action.
fn back(id: &str) -> String {
    format!("/admin/documents/{id}")
}

/// `POST /admin/documents/{id}/convert`, as `joedocs document convert`.
pub(crate) fn convert(
    store: &mut Store,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let converted = store
        .convert(&actor(session), id)
        .map_err(|e| refused_with_link(&e, &back(id), "Back to the document"))?;
    Ok(super::super::redirect(&link(
        &back(&converted.id),
        &[("done", Some("converted"))],
    )))
}

/// The star toggle beside a document's title (JD-84 REQ-11), for a
/// signed-in user only.
#[derive(Template)]
#[template(path = "star.html")]
struct StarToggle<'a> {
    id: &'a str,
    /// The file shown, sent back so a plain POST returns to it (JD-84
    /// amendment 01, D-A04); `None` on the main file.
    file: Option<&'a str>,
    csrf: &'a str,
    starred: bool,
}

/// The star toggle of `id` for `session`'s user, as HTML; `None` for an
/// admin token's session, which has no stars (JD-83 Q-04).
fn star_toggle(store: &Store, session: &Session, id: &str, file: Option<&str>) -> Option<String> {
    let user = session.admin.user()?;
    let starred = store
        .has_mark(&user.id, id, crate::store::STARRED)
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read the user's stars");
            false
        });
    let toggle = StarToggle {
        id,
        file,
        csrf: &session.csrf,
        starred,
    };
    toggle.render().ok()
}

/// `POST /admin/documents/{id}/star` with `starred=1` (star) or `0`
/// (unstar), by a signed-in user (`403 user_required` for an admin
/// token's session). htmx gets the toggle back; a plain form goes back to
/// the document. When `back` is [`BACK_TO_OVERVIEW`] (JD-156 D-16), htmx
/// gets the Overview's two panels, and a plain form goes to the Overview.
/// The panels belong to a page, so when that page was shown under another
/// project set, htmx gets the reload notice and nothing is changed
/// (AMD02-REQ-01).
pub(crate) fn star(
    store: &Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let on = match request.form("starred") {
        Some("1") => true,
        Some("0") => false,
        _ => {
            return Err(WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "starred must be 1 or 0",
            ));
        }
    };
    // One fixed value, so the field cannot name any other address.
    let from_overview = request.form("back") == Some(BACK_TO_OVERVIEW);
    let in_place = request.is_htmx() && from_overview;
    if in_place && super::view::check(request, session)? == super::view::SetCheck::Changed {
        return Ok(super::view::changed());
    }
    let canonical = store
        .set_mark(&user.id, id, crate::store::STARRED, on)
        .map_err(|e| refused_with_link(&e, &back(id), "Back to the document"))?;
    let file = request.form("file").filter(|f| !f.is_empty());
    if in_place {
        return super::overview::panels(store, session);
    }
    if request.is_htmx() {
        let toggle = StarToggle {
            id: &canonical,
            file,
            csrf: &session.csrf,
            starred: on,
        };
        return Ok(render(StatusCode::OK, &toggle));
    }
    if from_overview {
        return Ok(super::super::redirect(super::Section::Overview.href()));
    }
    // The file goes only into the query of the document's own address.
    Ok(super::super::redirect(&link(
        &back(&canonical),
        &[("file", file)],
    )))
}

/// `POST /admin/documents/{id}/archive` with a `reason`, as the MCP tool
/// `archive_document`: then to the Archive, where it can be restored.
pub(crate) fn archive(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let reason = request.form("reason").unwrap_or("");
    let archived = store
        .archive(&actor(session), id, reason)
        .map_err(|e| refused_with_link(&e, &back(id), "Back to the document"))?;
    Ok(super::super::redirect(&link(
        "/admin/archive",
        &[("done", Some("archived")), ("id", Some(&archived.id))],
    )))
}

/// `POST /admin/documents/{id}/status` with `status`, `reason` and the
/// `revision` shown (JD-128 D-05): a signed-in user's status change, as
/// `change_document_front_matter` with a summary, so the status workflow's
/// rules apply while it is on and the user is recorded in
/// `status_changed_by` and the history. A reason is needed with the
/// workflow on or off (`400 invalid_argument`, JD-156 REQ-04), where MCP's
/// summary is optional while it is off, and only a status the dialog offers
/// is taken (AMD01-REQ-07). `403 user_required` for an admin
/// token's session, and a conflict when any file of the document changed
/// since the revision shown (`409 conflict`, AMD01-REQ-05).
pub(crate) fn change_status(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let text = request.form("revision").unwrap_or("").trim();
    let revision = text.parse::<u64>().map_err(|_| {
        WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("`revision` must be a revision number, not \"{text}\""),
        )
    })?;
    let status = request.form("status").unwrap_or("").trim();
    let reason = request.form("reason").unwrap_or("").trim();
    if reason.is_empty() {
        let refused = store::Error::invalid("reason", "a status change needs a reason");
        return Err(refused_with_link(
            &refused,
            &back(id),
            "Back to the document",
        ));
    }
    // A page older than the document conflicts in the write instead.
    let changed = store
        .document_info(id)
        .and_then(|now| {
            if now.revision == revision {
                store.check_offered(&now.doc_type, &now.status, status)?;
            }
            store.change_status_as_shown(&actor(session), id, status, revision, reason)
        })
        .map_err(|e| refused_with_link(&e, &back(id), "Back to the document"))?;
    Ok(super::super::redirect(&link(
        &back(&changed.id),
        &[("done", Some("status"))],
    )))
}

/// `POST /admin/documents/{id}/move-file` with `file`, `to`, an optional
/// `as` and, when its box is ticked, `rewrite_links`, as `joedocs document
/// move-file`. The store checks the person's role on the document the file
/// joins (JD-164 AMD01-REQ-01), the route the one it leaves.
pub(crate) fn move_file(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let field = |key: &str| request.form(key).unwrap_or("").trim();
    let as_file = Some(field("as")).filter(|a| !a.is_empty());
    let options = crate::store::MoveOptions {
        rewrite_links: field("rewrite_links") == "1",
        mover: Some(&session.roles),
    };
    let (file, to) = (field("file"), field("to"));
    let moved = store
        .move_file_with(&actor(session), id, file, to, as_file, options)
        .map_err(|e| refused_with_link(&e, &back(id), "Back to the document"))?;
    let links = moved.relinked.len().to_string();
    Ok(super::super::redirect(&link(
        &back(&moved.target),
        &[
            ("file", Some(&moved.file)),
            ("done", Some("moved")),
            ("from", Some(&moved.source)),
            ("links", options.rewrite_links.then_some(links.as_str())),
        ],
    )))
}

/// `POST /admin/documents/{id}/restore-file` with `file` and `version`, as
/// `joedocs document restore-file`.
pub(crate) fn restore_file(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let file = request.form("file").unwrap_or("").trim();
    let text = request.form("version").unwrap_or("").trim();
    let version = text.parse::<u64>().map_err(|_| {
        WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("`version` must be a revision number, not \"{text}\""),
        )
    })?;
    let restored = store
        .restore_file(&actor(session), id, file, version)
        .map_err(|e| refused_with_link(&e, &back(id), "Back to the document"))?;
    let version = version.to_string();
    Ok(super::super::redirect(&link(
        &back(&restored.id),
        &[
            ("file", restored.file.as_deref()),
            ("done", Some("restored")),
            ("from", Some(&version)),
        ],
    )))
}

/// The newest revisions for the picker, newest first, the one shown
/// marked.
fn revision_links(
    id: &str,
    file: Option<&str>,
    source: bool,
    latest: u64,
    shown: u64,
) -> Vec<Link> {
    (latest.saturating_sub(PICKER_REVISIONS) + 1..=latest)
        .rev()
        .map(|v| Link {
            href: href(id, file, (v != latest).then_some(v), source),
            label: if v == latest {
                format!("{v} (latest)")
            } else {
                v.to_string()
            },
            current: v == shown,
        })
        .collect()
}

/// A directory of the Files panel: its name, its path in the document,
/// how many files it holds (its subdirectories' included), and whether it
/// starts open (it holds the file shown).
pub(crate) struct FileDir {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) count: usize,
    pub(crate) open: bool,
}

/// One entry of the Files panel in the order the template writes it:
/// a directory opens, its files and subdirectories follow, then it closes.
pub(crate) enum FileItem {
    Open(FileDir),
    File(Link),
    Close,
}

/// The files of a directory and its subdirectories, by name.
#[derive(Default)]
struct FileNode {
    files: Vec<Link>,
    dirs: std::collections::BTreeMap<String, FileNode>,
}

impl FileNode {
    fn count(&self) -> usize {
        self.files.len() + self.dirs.values().map(Self::count).sum::<usize>()
    }

    /// Writes this node's files, then each subdirectory, into `out`.
    fn flatten(self, prefix: &str, shown: Option<&str>, out: &mut Vec<FileItem>) {
        out.extend(self.files.into_iter().map(FileItem::File));
        for (name, dir) in self.dirs {
            let path = format!("{prefix}{name}");
            let inner = format!("{path}/");
            out.push(FileItem::Open(FileDir {
                count: dir.count(),
                open: shown.is_some_and(|s| s.starts_with(&inner)),
                name,
                path,
            }));
            dir.flatten(&inner, shown, out);
            out.push(FileItem::Close);
        }
    }
}

/// The files of a multi-file document as a tree: the main file and the
/// files at the top level first, then each directory with its files and
/// subdirectories, in name order (D-06). A file is labelled by its name in
/// its directory.
fn file_tree(
    id: &str,
    files: &[FileInfo],
    shown: Option<&str>,
    version: Option<u64>,
) -> Vec<FileItem> {
    let mut root = FileNode::default();
    let mut main = Vec::new();
    for f in files {
        let file = (!f.main).then_some(f.file.as_str());
        let link = |label: String| Link {
            href: href(id, file, version, false),
            label,
            current: file == shown,
        };
        if f.main {
            main.push(link(format!("{} (main file)", f.file)));
            continue;
        }
        let mut parts: Vec<&str> = f.file.split('/').collect();
        let name = parts.pop().unwrap_or_default().to_owned();
        let mut node = &mut root;
        for part in parts {
            node = node.dirs.entry(part.to_owned()).or_default();
        }
        node.files.push(link(name));
    }
    sort_files(&mut root);
    let mut out: Vec<FileItem> = main.into_iter().map(FileItem::File).collect();
    root.flatten("", shown, &mut out);
    out
}

/// Sorts every directory's files by name.
fn sort_files(node: &mut FileNode) {
    node.files.sort_by(|a, b| a.label.cmp(&b.label));
    for dir in node.dirs.values_mut() {
        sort_files(dir);
    }
}

/// A front matter value as a list of strings (for tags and aliases).
fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(scalar).collect(),
        Some(other) => scalar(other).into_iter().collect(),
        None => Vec::new(),
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// The keys the properties panel lists: custom keys for a main file (its
/// server keys are shown as facts), every key but tags and aliases for a
/// sub-file.
pub(crate) fn properties(
    fields: &front_matter::Fields,
    resolver: &dyn Resolver,
    sub_file: bool,
) -> Vec<Property> {
    fields
        .iter()
        .filter(|(key, _)| {
            !matches!(key.as_str(), "tags" | "aliases")
                && (sub_file || !SERVER_OWNED.contains(&key.as_str()) && key.as_str() != "status")
        })
        .map(|(key, value)| property(key, value, resolver))
        .collect()
}

/// A front matter key as a properties panel lists it.
pub(crate) fn property(key: &str, value: &Value, resolver: &dyn Resolver) -> Property {
    Property {
        key: key.to_owned(),
        values: match value {
            Value::Array(items) => items.iter().map(|v| prop_value(v, resolver)).collect(),
            other => vec![prop_value(other, resolver)],
        },
    }
}

/// A value shown as a document link, an external link or text.
fn prop_value(value: &Value, resolver: &dyn Resolver) -> PropValue {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    };
    let looks_like_id = text.split_once('-').is_some_and(|(key, n)| {
        is_project_key(key) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    });
    if looks_like_id && resolver.document(&text) {
        return PropValue::Document(text);
    }
    let lower = text.to_ascii_lowercase();
    if (lower.starts_with("https://") || lower.starts_with("http://"))
        && !text.contains(char::is_whitespace)
    {
        return PropValue::Url(text);
    }
    PropValue::Text(text)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use super::super::super::markdown::Resolver as _;
    use super::super::view::SessionView;
    use super::{FileItem, StoreResolver, download_name, file_tree};
    use crate::store::{FileInfo, NewDocument, Store};

    #[test]
    fn a_page_reads_a_files_headings_once_and_none_of_a_hidden_document() {
        let dir = tempfile::TempDir::new().unwrap();
        let paths = crate::store::Paths {
            home: dir.path().join("vault"),
            state_dir: dir.path().join("state"),
        };
        let git = crate::history::GitCli::new(paths.git_dir(), &paths.home);
        Store::init(&paths, &git).unwrap();
        let mut store = Store::open(
            paths,
            crate::store::Settings::from_config(&crate::Config::default()),
            Box::new(git),
            Arc::new(crate::clock::FixedClock::at(1_793_000_000)),
        )
        .unwrap();
        store.add_project("joedocs", "JD", None).unwrap();
        store
            .create(
                &crate::store::Actor::new("laptop", "test"),
                NewDocument {
                    project: "joedocs".into(),
                    doc_type: Some("notes".into()),
                    title: "One".into(),
                    content: "# Scope\n".into(),
                    multifile: true,
                    ..NewDocument::default()
                },
            )
            .unwrap();
        let all = SessionView::all();
        let resolver = StoreResolver::new(&store, Some("joedocs"), None, &all);
        let first = resolver.headings("JD-1", None);
        assert!(first.find("scope").is_some());
        assert!(Rc::ptr_eq(&first, &resolver.headings("JD-1", None)));
        // A file that is not there, and a document hidden from the person.
        assert!(
            resolver
                .headings("JD-1", Some("no/file"))
                .find("scope")
                .is_none()
        );
        let none = SessionView::within(
            crate::store::ProjectSets::default(),
            Some(std::collections::BTreeSet::new()),
        );
        let resolver = StoreResolver::new(&store, None, None, &none);
        assert!(resolver.headings("JD-1", None).find("scope").is_none());
    }

    fn info(file: &str, main: bool) -> FileInfo {
        FileInfo {
            file: file.to_owned(),
            main,
            revision: 1,
            updated: String::new(),
        }
    }

    /// The tree as lines: `+dir (count) open|closed`, `-` to close it, and
    /// `label` (with `*` when current) for a file.
    fn outline(items: &[FileItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                FileItem::Open(dir) => format!(
                    "+{} ({}) {}",
                    dir.path,
                    dir.count,
                    if dir.open { "open" } else { "closed" }
                ),
                FileItem::Close => "-".to_owned(),
                FileItem::File(link) => {
                    format!("{}{}", link.label, if link.current { "*" } else { "" })
                }
            })
            .collect()
    }

    #[test]
    fn files_are_grouped_by_directory_after_the_main_and_top_level_files() {
        let files = [
            info("Research", true),
            info("brief", false),
            info("coordinator/log", false),
            info("coordinator/state", false),
            info("plan", false),
            info("sources/S-001-one", false),
            info("sources/deep/S-003-three", false),
            info("sources/S-002-two", false),
        ];
        let tree = file_tree("JD-7", &files, Some("sources/deep/S-003-three"), None);
        assert_eq!(
            outline(&tree),
            [
                "Research (main file)",
                "brief",
                "plan",
                "+coordinator (2) closed",
                "log",
                "state",
                "-",
                "+sources (3) open",
                "S-001-one",
                "S-002-two",
                "+sources/deep (1) open",
                "S-003-three*",
                "-",
                "-",
            ]
        );
        let FileItem::File(link) = &tree[10 + 1] else {
            panic!("a file");
        };
        assert_eq!(
            link.href,
            "/admin/documents/JD-7?file=sources%2Fdeep%2FS-003-three"
        );
    }

    #[test]
    fn the_main_file_shown_leaves_every_directory_closed() {
        let files = [
            info("Backlog", true),
            info("items/one", false),
            info("items", false),
        ];
        let tree = file_tree("JD-3", &files, None, Some(4));
        assert_eq!(
            outline(&tree),
            [
                "Backlog (main file)*",
                "items",
                "+items (1) closed",
                "one",
                "-"
            ]
        );
        let FileItem::File(main) = &tree[0] else {
            panic!("a file");
        };
        assert_eq!(main.href, "/admin/documents/JD-3?version=4");
    }

    #[test]
    fn download_names_are_plain_ascii() {
        assert_eq!(download_name("JD-1", None, None, "md"), "JD-1.md");
        assert_eq!(
            download_name("JD-3", Some("items/first"), Some(2), "md"),
            "JD-3-items-first-r2.md"
        );
        assert_eq!(
            download_name("JD-3", Some("caf\u{e9} \"x\";\r\n"), None, "md"),
            "JD-3-caf---x----.md"
        );
        assert_eq!(download_name("JD-3", None, Some(4), "tgz"), "JD-3-r4.tgz");
    }
}
