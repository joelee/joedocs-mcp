//! The Projects page: every project with its key, title and live and
//! archived document counts, and adding one with the rules and messages of
//! `joedocs project add`. And each project's own page (JD-89): its details
//! and keys, its `AGENTS.md` and `ABOUT.md` with their history and diffs,
//! the `AGENTS.md` notice and its Reviewed action, and its Actions menu
//! (its document list, and its title; its fields and key file; renaming a
//! key; and fixing the keys the list refuses, JD-128 REQ-08).

use std::fmt::Write as _;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::pins::Pins;
use super::super::{Session, WebError, WebRequest, WebState, redirect, render};
use super::document::render_project_file;
use super::history::{DiffLine, classify};
use super::{Chrome, NavItem, Section, link};
use crate::store::{
    AgentsNotice, Capability, FieldChange, KeyChange, KeyScope, PreviewedKeyFix, ProjectFields,
    ProjectFieldsChange, ProjectFile, ProjectFiles, ProjectKeyFix, ProjectRow, STARRED, Store,
};

/// One project in the table.
pub(crate) struct ProjectLine {
    pub(crate) name: String,
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) live: u64,
    pub(crate) archived: u64,
    /// The Pin button, for a user while pinning is on (JD-159 REQ-01).
    pub(crate) pin: Option<String>,
}

/// What the Add project form holds.
#[derive(Default)]
pub(crate) struct AddForm {
    pub(crate) name: String,
    pub(crate) key: String,
    pub(crate) title: String,
}

#[derive(Template)]
#[template(path = "projects.html")]
struct ProjectsPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    projects: Vec<ProjectLine>,
    /// Whether the rows have a Pin button.
    pins: bool,
    notice: Option<String>,
    error: Option<String>,
    form: AddForm,
    /// Whether the Add project dialog opens with the page (after a refusal).
    open: bool,
}

/// `GET /admin/projects`.
pub(crate) fn list(
    store: &Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let notice = match request.query("added").filter(|n| !n.is_empty()) {
        Some(name) => store
            .project(name)
            .map_err(|e| WebError::from_store(&e))?
            .map(|p| format!("Added project {} (key {}): {}", p.name, p.key, p.title)),
        None => None,
    };
    page(
        store,
        session,
        StatusCode::OK,
        notice,
        None,
        AddForm::default(),
    )
}

/// `POST /admin/projects`: `name`, `key` and an optional `title`.
pub(crate) fn add(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let form = AddForm {
        name: request.form("name").unwrap_or("").trim().to_owned(),
        key: request.form("key").unwrap_or("").trim().to_owned(),
        title: request.form("title").unwrap_or("").trim().to_owned(),
    };
    let title = Some(form.title.as_str()).filter(|t| !t.is_empty());
    match store.add_project(&form.name, &form.key, title) {
        Ok(project) => Ok(redirect(&link(
            "/admin/projects",
            &[("added", Some(&project.name))],
        ))),
        // The form again with the store's message, kept as the error so
        // the request is audited with its code.
        Err(error) => {
            let refused = WebError::from_store(&error);
            let shown = page(
                store,
                session,
                refused.status,
                None,
                Some(refused.message.clone()),
                form,
            )?;
            Err(refused.with_page(shown))
        }
    }
}

fn page(
    store: &Store,
    session: &Session,
    status: StatusCode,
    notice: Option<String>,
    error: Option<String>,
    form: AddForm,
) -> Result<Response, WebError> {
    let projects = super::view::projects(store, session)?;
    let counts = store
        .summary()
        .map_err(|e| WebError::from_store(&e))?
        .projects;
    let archived = |name: &str| {
        counts
            .iter()
            .find(|c| c.name == name)
            .map_or(0, |c| c.archived)
    };
    let page = ProjectsPage {
        title: "Projects",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Projects, ""),
        projects: projects
            .into_iter()
            .map(|p| ProjectLine {
                pin: pin_button(session, &session.pins, &p, true, None),
                archived: archived(&p.name),
                live: p.documents,
                name: p.name,
                key: p.key,
                title: p.title,
            })
            .collect(),
        pins: session.pins.on(),
        notice,
        open: error.is_some(),
        error,
        form,
    };
    Ok(render(status, &page))
}

/// The Pin button of a project (JD-159 REQ-01). Its requests wait for one
/// another (`hx-sync`): each reads the cookie the last one wrote.
#[derive(Template)]
#[template(path = "pin.html")]
struct PinButton<'a> {
    name: &'a str,
    title: &'a str,
    csrf: &'a str,
    /// The page's set token (JD-159 AMD03-REQ-08).
    set_token: Option<String>,
    pinned: bool,
    /// Whether it is in the Projects list, where a plain form goes back to.
    from_list: bool,
    /// Why the last press was refused.
    message: Option<&'a str>,
}

/// The reply to htmx: the button, and the menu's Projects item with the
/// pins as they are now, unless nothing changed.
#[derive(Template)]
#[template(path = "pin_reply.html")]
struct PinReply {
    button: String,
    item: Option<NavItem>,
}

/// `project`'s Pin button with `pins` as they are now; `None` for an admin
/// token's session and while pinning is off.
fn pin_button(
    session: &Session,
    pins: &Pins,
    project: &ProjectRow,
    from_list: bool,
    message: Option<&str>,
) -> Option<String> {
    pins.on()
        .then(|| {
            PinButton {
                name: &project.name,
                title: &project.title,
                csrf: &session.csrf,
                set_token: super::view::page_token(session),
                pinned: pins.has(project.id),
                from_list,
                message,
            }
            .render()
            .ok()
        })
        .flatten()
}

/// `POST /admin/projects/{name}/pin` with `pinned=1` (pin) or `0` (unpin),
/// by a signed-in user (`403 user_required` for an admin token's session).
/// The pins are the browser's, in a cookie, and nothing is stored. htmx
/// gets the button and the menu's item back; a plain form goes back to the
/// project, or to the list (`from=list`). A pin over the limit is refused,
/// naming the pinned projects (JD-159 D-02). A page shown under another
/// project set gets the reload notice in the button's place, and nothing
/// changes: its menu would show the new set's pins (AMD03-REQ-08).
pub(crate) fn pin(
    store: &Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let user = session
        .admin
        .user()
        .ok_or_else(super::users::user_required)?;
    let invalid =
        |message: &str| WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
    if !session.pins.on() {
        return Err(invalid("pinning is off on this server"));
    }
    if request.is_htmx() && super::view::check(request, session)? == super::view::SetCheck::Changed
    {
        return Ok(super::view::changed());
    }
    let on = match request.form("pinned") {
        Some("1") => true,
        Some("0") => false,
        _ => return Err(invalid("pinned must be 1 or 0")),
    };
    let project = store
        .project(name)
        .map_err(|e| WebError::from_store(&e))?
        .ok_or_else(|| {
            WebError::from_store(&crate::store::Error::ProjectNotFound(name.to_owned()))
        })?;
    let from_list = request.form("from") == Some("list");
    let page = if from_list {
        Section::Projects.href().to_owned()
    } else {
        format!("{}/{}", Section::Projects.href(), project.name)
    };
    let changed = if on {
        session.pins.with(&project, &session.view)
    } else {
        Ok(session.pins.without(project.id))
    };
    let pins = match changed {
        Ok(pins) => pins,
        Err(full) => {
            let refused = WebError::new(StatusCode::CONFLICT, "conflict", full.to_string());
            if !request.is_htmx() {
                return Err(refused.with_link("Refused", (&page, "Back"), None));
            }
            let message = full.to_string();
            let reply = PinReply {
                button: pin_button(session, &session.pins, &project, from_list, Some(&message))
                    .unwrap_or_default(),
                item: None,
            };
            return Err(refused.with_page(render(StatusCode::CONFLICT, &reply)));
        }
    };
    let reply = if request.is_htmx() {
        render(
            StatusCode::OK,
            &PinReply {
                button: pin_button(session, &pins, &project, from_list, None).unwrap_or_default(),
                item: Some(NavItem::of(
                    Section::Projects,
                    session,
                    Section::Projects,
                    &page,
                    &pins,
                )),
            },
        )
    } else {
        redirect(&page)
    };
    Ok(pins.written(reply, request.headers(), &user.id, &store.now()))
}

/// One of the project's own files on its page.
pub(crate) struct FilePanel {
    /// `agents` or `about`, for the section's IDs.
    pub(crate) slug: &'static str,
    pub(crate) name: &'static str,
    /// Rendered HTML; `None` before the file exists.
    pub(crate) html: Option<String>,
    /// highlight.js's address when the file has code for it.
    pub(crate) highlight: Option<&'static str>,
}

/// The `AGENTS.md` notice, as shown.
pub(crate) struct NoticeView {
    pub(crate) project: String,
    pub(crate) changed_by: String,
    pub(crate) changed_at: String,
    pub(crate) diff_href: String,
    /// On the Project page: the revision and CSRF token the Reviewed form
    /// sends, for a signed-in user's session only.
    pub(crate) review: Option<(u64, String)>,
    /// Whether it is shown on the project's own page (so it does not name
    /// the project again).
    pub(crate) here: bool,
    /// Whether the page is an admin token's session's, which cannot mark
    /// it reviewed (else a user without the project's admin role).
    pub(crate) by_token: bool,
}

impl NoticeView {
    /// The notice on the project's own page, with Reviewed for a
    /// signed-in user.
    pub(crate) fn on_project_page(notice: &AgentsNotice, session: &Session) -> Self {
        Self {
            review: (session.admin.user().is_some()
                && session
                    .roles
                    .allows(&notice.project, Capability::ManageProject))
            .then(|| (notice.revision, session.csrf.clone())),
            by_token: session.admin.user().is_none(),
            here: true,
            ..Self::elsewhere(notice)
        }
    }

    /// The notice on the Board or the Overview: it names the project and
    /// links its page, where it is reviewed.
    pub(crate) fn elsewhere(notice: &AgentsNotice) -> Self {
        Self {
            project: notice.project.clone(),
            changed_by: notice.changed_by.clone(),
            changed_at: notice.changed_at.clone(),
            diff_href: diff_href(
                &notice.project,
                ProjectFile::Agents,
                notice.reviewed,
                notice.revision,
            ),
            review: None,
            here: false,
            by_token: false,
        }
    }
}

/// The diff of `file` between two project revisions.
pub(crate) fn diff_href(project: &str, file: ProjectFile, from: u64, to: u64) -> String {
    link(
        &format!("/admin/projects/{project}/diff"),
        &[
            ("file", Some(file.param())),
            ("from", Some(&from.to_string())),
            ("to", Some(&to.to_string())),
        ],
    )
}

#[derive(Template)]
#[template(path = "project.html")]
struct ProjectPage<'a> {
    /// New document in the Actions menu, to a user `may_write` allows
    /// here while any type is editable (JD-141 REQ-09).
    new_in: Option<&'a str>,
    /// Upload document's dialog, to who is offered New document (JD-159).
    upload: Option<super::upload::Dialog>,
    /// The project admin's actions (JD-148 REQ-04): Edit AGENTS.md and
    /// Edit ABOUT.md (JD-141 REQ-11), the title, fields, key file and its
    /// fixes, and Mark reviewed, to a user with the role here.
    manage: bool,
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    /// The Pin button, for a user while pinning is on (JD-159 REQ-01).
    pin: Option<String>,
    files: &'a ProjectFiles,
    archived: u64,
    /// Its live documents that need attention (as the Board lights them).
    attention: usize,
    /// The Board that shows each of them ([`super::board::attention_href`]).
    attention_href: String,
    /// The signed-in user's starred documents of it; `None` for an admin
    /// token's session, which has no stars.
    starred: Option<u64>,
    /// The API keys section, to the project's admins (JD-148 D-03).
    keys: Option<super::project_keys::KeysSection>,
    /// The Roles section, to the project's admins (JD-148 REQ-05).
    roles: Option<super::project_roles::RolesSection>,
    notice: Option<NoticeView>,
    panels: Vec<FilePanel>,
    needs_pele: bool,
    message: Option<String>,
    error: Option<String>,
    title_value: String,
    /// The text the key file dialog holds: what was sent, after a
    /// refusal, else the file.
    keys_value: String,
    /// The revision the key file dialog sends: after a refusal, the one
    /// the text sent was based on (JD-124 AMD01-REQ-07), else the
    /// project's.
    keys_revision: u64,
    /// The short forms in force here, the project's own included.
    short_forms: Vec<super::front_matter::ShortFormRow>,
    /// The old and new keys the rename dialog holds, after a refusal.
    rename_old: String,
    rename_new: String,
    /// The project fields now (JD-124 REQ-10).
    fields: ProjectFields,
    /// The values the fields dialog holds: what was sent, after a
    /// refusal, else the fields now.
    fields_value: ProjectFields,
    /// The users who can own the project: live ones, by name.
    owners: Vec<String>,
    /// The Fix front matter keys dialog's dry run, when it is asked for.
    fix: Option<FixView>,
    /// Which dialog opens with the page, after a refusal.
    open: Option<Dialog>,
    /// The key file form's request limit, which the page checks before
    /// sending (JD-141 REQ-04).
    max_bytes: usize,
}

/// A Project page dialog that the server can send open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Title,
    Keys,
    Rename,
    Fields,
    Fix,
}

/// One key problem in the Fix front matter keys dialog.
struct FixRow {
    id: String,
    file: Option<String>,
    key: String,
    problem: String,
    /// The `x_` key it is renamed to.
    rename_to: Option<String>,
    /// The `x_` key that is already set, so it is skipped.
    taken: Option<String>,
    /// Why the `x_` key cannot be used, so it is skipped (AMD01-REQ-08).
    unusable: Option<String>,
}

/// The Fix front matter keys dialog: the dry run, or why it failed.
#[derive(Default)]
struct FixView {
    rows: Vec<FixRow>,
    renames: usize,
    skips: usize,
    missing: usize,
    /// The key files left out of the project's key list: while there is
    /// any, the fix is not offered (JD-128 AMD01-REQ-10).
    left_out: Vec<String>,
    /// The file patterns left out of a key file because a part starts
    /// with `~`, to remove by hand (JD-137 AMD02-REQ-01).
    patterns: Vec<String>,
    /// The preview's [`crate::store::key_fix_digest`], which the
    /// confirmation posts so it applies only this fix (AMD01-REQ-09).
    digest: String,
    /// Set when a confirmation found the fix changed since its preview.
    changed: Option<String>,
    error: Option<String>,
}

impl FixView {
    /// The dry run of one project (`found` holds it, or nothing).
    fn of(found: &[ProjectKeyFix]) -> Self {
        let mut view = Self {
            digest: crate::store::key_fix_digest(found),
            left_out: found
                .iter()
                .flat_map(|project| project.left_out.iter().cloned())
                .collect(),
            patterns: found
                .iter()
                .flat_map(|project| project.reserved_patterns.iter().cloned())
                .collect(),
            ..Self::default()
        };
        for fix in found.iter().flat_map(|project| &project.fixes) {
            let (rename_to, taken) = match &fix.change {
                KeyChange::Rename(to) => {
                    view.renames += 1;
                    (Some(to.clone()), None)
                }
                KeyChange::Skip(taken) => {
                    view.skips += 1;
                    (None, fix.unusable.is_none().then(|| taken.clone()))
                }
                KeyChange::Missing => {
                    view.missing += 1;
                    (None, None)
                }
            };
            view.rows.push(FixRow {
                id: fix.document_id.clone(),
                file: fix.file.clone(),
                key: fix.key.clone(),
                problem: fix.problem.clone(),
                rename_to,
                taken,
                unusable: fix.unusable.clone(),
            });
        }
        view
    }

    /// The problems the dialog counts, as `front-matter check` counts
    /// them: its rows and its reserved patterns.
    fn count(&self) -> usize {
        self.rows.len() + self.patterns.len()
    }

    /// `N problem(s)`.
    fn noun(&self) -> &'static str {
        if self.count() == 1 {
            "problem"
        } else {
            "problems"
        }
    }
}

/// What a form leaves on the Project page: its outcome, and after a
/// refusal the values sent and the dialog to open again.
#[derive(Default)]
struct Outcome {
    message: Option<String>,
    error: Option<String>,
    title_value: Option<String>,
    keys_value: Option<String>,
    /// The revision the key file text sent was based on, after a refusal.
    keys_revision: Option<u64>,
    /// The keys the rename dialog holds, after a refusal.
    rename: Option<(String, String)>,
    /// The values the fields dialog holds, after a refusal.
    fields: Option<ProjectFields>,
    /// The Fix front matter keys dialog's content.
    fix: Option<FixView>,
    open: Option<Dialog>,
    /// The editor draft a project file write is done with (JD-141
    /// AMD01-D-02), and the send ID the address names (AMD03-D-04).
    draft_done: Option<String>,
    draft_sent: Option<String>,
    /// Hide inactive users in the Roles section (`inactive=hide`, JD-148
    /// AMD01-REQ-09).
    hide_inactive: bool,
}

/// `GET /admin/projects/{name}`, with the outcome of the last action when
/// the URL names it (`titled` or `reviewed`); htmx asking for a part gets
/// the Roles section's table alone, which only the project's admins who
/// are signed-in users see.
pub(crate) fn project(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let files = store
        .project_files(name, None)
        .map_err(|e| WebError::from_store(&e))?;
    let hide_inactive = request.query("inactive") == Some("hide");
    if request.wants_fragment() {
        let name = &files.project.name;
        if !session.roles.allows(name, Capability::ManageProject) {
            return Err(super::super::role_required(
                Capability::ManageProject,
                Some(name),
            ));
        }
        super::users::user_of(session)?;
        let section = super::project_roles::section(store, session, name, hide_inactive)?;
        return Ok(render(StatusCode::OK, &section.results));
    }
    let message = if request.query("titled").is_some() {
        Some(format!(
            "Changed the title of project {} to: {}",
            files.project.name, files.project.title
        ))
    } else if let Some(revision) = request.query("keys") {
        revision.parse::<u64>().is_ok().then(|| {
            format!(
                "Wrote the key file of project {}: project revision {revision}",
                files.project.name
            )
        })
    } else if let Some(written) = request.query("written") {
        let file = crate::store::ProjectFile::from_param(written);
        let revision = request
            .query("revision")
            .and_then(|r| r.parse::<u64>().ok());
        file.zip(revision).map(|(file, revision)| {
            format!(
                "Wrote {} of project {}: project revision {revision}.",
                file.file_name(),
                files.project.name
            )
        })
    } else if request.query("fields").is_some() {
        Some(format!(
            "Changed the project fields of {}.",
            files.project.name
        ))
    } else if let Some(count) = request.query("renamed") {
        renamed_message(count, request.query("old"), request.query("new"))
    } else if let Some(fixed) = request.query("keys_fixed") {
        fixed_message(fixed, request.query("more"), request.query("left"))
    } else if let Some(text) = super::project_keys::message(request, &files.project.name) {
        Some(text)
    } else if let Some(text) = super::project_roles::message(request, &files.project.name) {
        Some(text)
    } else {
        request
            .query("reviewed")
            .map(|_| "Marked AGENTS.md reviewed.".to_owned())
    };
    // The dry run is read only when the dialog is asked for: it reads
    // every file of the project.
    let fix = (request.query("fix") == Some("keys")).then(|| {
        store.check_front_matter_keys(Some(name)).map_or_else(
            |e| FixView {
                error: Some(fix_refusal(&e).message),
                ..FixView::default()
            },
            |found| FixView::of(&found),
        )
    });
    let draft_done = request
        .query("written")
        .and_then(crate::store::ProjectFile::from_param)
        .map(|file| {
            super::editing::draft_key(
                session,
                &format!("/admin/projects/{name}/files"),
                &format!("?file={}", file.param().to_lowercase()),
            )
        });
    let outcome = Outcome {
        message,
        open: fix.is_some().then_some(Dialog::Fix),
        fix,
        draft_done,
        draft_sent: request.query("sent").map(str::to_owned),
        hide_inactive,
        ..Outcome::default()
    };
    project_page(store, state, session, StatusCode::OK, &files, outcome)
}

/// How many of project `name`'s live documents need attention, and the
/// Board that shows each of them.
fn attention_of(
    store: &Store,
    state: &WebState,
    name: &String,
) -> Result<(usize, String), WebError> {
    let closed = &state.options.board.closed_statuses;
    let count = super::board::needing_attention(store, std::slice::from_ref(name), closed)?.len();
    Ok((
        count,
        super::board::attention_href(store, closed, Some(name)),
    ))
}

/// The users who can own a project: live ones, by name.
fn live_users(store: &Store) -> Result<Vec<String>, WebError> {
    let users = store.users().map_err(|e| WebError::from_store(&e))?;
    Ok(users
        .into_iter()
        .filter(|user| user.row.removed_at.is_none())
        .map(|user| user.row.name)
        .collect())
}

fn project_page(
    store: &Store,
    state: &WebState,
    session: &Session,
    status: StatusCode,
    files: &ProjectFiles,
    outcome: Outcome,
) -> Result<Response, WebError> {
    let name = &files.project.name;
    let stored = |e: crate::store::Error| WebError::from_store(&e);
    let archived = store
        .summary()
        .map_err(stored)?
        .projects
        .iter()
        .find(|c| &c.name == name)
        .map_or(0, |c| c.archived);
    let manage = session.roles.allows(name, Capability::ManageProject);
    let keys = manage
        .then(|| super::project_keys::section(store, name))
        .transpose()?;
    // Roles are set by people: an admin token's session gets no section
    // (JD-148 AMD01-D-02).
    let roles = (manage && session.admin.user().is_some())
        .then(|| super::project_roles::section(store, session, name, outcome.hide_inactive))
        .transpose()?;
    let notice = store
        .agents_notice(name)
        .map_err(stored)?
        .map(|n| NoticeView::on_project_page(&n, session));
    let (attention, attention_href) = attention_of(store, state, name)?;
    let starred = session
        .admin
        .user()
        .map(|user| store.count_marked_in(&user.id, STARRED, name))
        .transpose()
        .map_err(stored)?;
    let fields = store.project_fields(name).map_err(stored)?;
    let owners = live_users(store)?;
    let mut needs_pele = false;
    let panels = [
        (ProjectFile::About, "about", files.about.as_deref()),
        (ProjectFile::Agents, "agents", files.agents.as_deref()),
    ]
    .into_iter()
    .map(|(file, slug, text)| {
        let render = |text| render_project_file(store, state, &session.view, Some(name), text);
        let rendered = text.map(render);
        needs_pele |= rendered.as_ref().is_some_and(|r| r.needs_pele);
        FilePanel {
            slug,
            name: file.file_name(),
            highlight: rendered.as_ref().and_then(super::document::highlight_src),
            html: rendered.map(|r| r.html),
        }
    })
    .collect();
    let (rename_old, rename_new) = outcome.rename.unwrap_or_default();
    let creates = !state.options.editable_types.is_empty()
        && super::editing::may_write(session, name).is_ok();
    let page = ProjectPage {
        new_in: creates.then_some(name),
        upload: creates.then(|| super::upload::Dialog::document(store, state, name)),
        manage: manage && super::editing::may(session, name, Capability::ManageProject).is_ok(),
        title: &files.project.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Projects, "")
            .draft_done(outcome.draft_done.clone(), outcome.draft_sent.as_deref()),
        pin: pin_button(session, &session.pins, &files.project, false, None),
        files,
        archived,
        attention,
        attention_href,
        starred,
        keys,
        roles,
        notice,
        panels,
        needs_pele,
        message: outcome.message,
        error: outcome.error,
        title_value: outcome
            .title_value
            .unwrap_or_else(|| files.project.title.clone()),
        keys_value: outcome
            .keys_value
            .or_else(|| files.keys.clone())
            .unwrap_or_default(),
        keys_revision: outcome.keys_revision.unwrap_or(files.revision),
        short_forms: super::front_matter::short_forms(store, Some(&files.project.name))?,
        rename_old,
        rename_new,
        fields_value: outcome.fields.unwrap_or_else(|| fields.clone()),
        fields,
        owners,
        fix: outcome.fix,
        open: outcome.open,
        max_bytes: crate::mcp::BODY_LIMIT,
    };
    let response = render(status, &page);
    Ok(if needs_pele {
        super::document::with_pele_policy(response, state)
    } else {
        response
    })
}

/// `POST /admin/projects/{name}/title`: `title`, as `joedocs project title`.
pub(crate) fn title(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let wanted = request.form("title").unwrap_or("").to_owned();
    match store.set_project_title(name, &wanted) {
        Ok(project) => Ok(redirect(&format!(
            "/admin/projects/{}?titled=1",
            project.name
        ))),
        Err(error) => {
            let refused = WebError::from_store(&error);
            if matches!(error, crate::store::Error::ProjectNotFound(_)) {
                return Err(refused);
            }
            let files = store
                .project_files(name, None)
                .map_err(|e| WebError::from_store(&e))?;
            let outcome = Outcome {
                error: Some(refused.message.clone()),
                title_value: Some(wanted),
                open: Some(Dialog::Title),
                ..Outcome::default()
            };
            let shown = project_page(store, state, session, refused.status, &files, outcome)?;
            Err(refused.with_page(shown))
        }
    }
}

/// `POST /admin/projects/{name}/fields`: `git_origin`, `agent_profile` and
/// `owner` (a user's name), as `joedocs project set` (JD-124 REQ-10). An
/// empty field clears it. A refusal shows the page with the dialog open
/// and the values kept, except a refused `git_origin`, which may hold a
/// token.
pub(crate) fn fields(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let form = |key: &str| request.form(key).unwrap_or("").trim().to_owned();
    let (git_origin, agent_profile, owner) =
        (form("git_origin"), form("agent_profile"), form("owner"));
    let owner_change = owner_change(store, session, name, request.form("owner"), &owner)?;
    let set = store
        .set_project_fields(
            &super::actor(session),
            name,
            &ProjectFieldsChange {
                git_origin: FieldChange::from_form(&git_origin),
                agent_profile: FieldChange::from_form(&agent_profile),
                owner: owner_change,
            },
        )
        .map_err(|e| WebError::from_store(&e));
    match set {
        Ok(_) => Ok(redirect(&format!("/admin/projects/{name}?fields=1"))),
        Err(refused)
            if refused.status == StatusCode::NOT_FOUND && store.project_fields(name).is_err() =>
        {
            Err(refused)
        }
        Err(refused) => {
            let files = store
                .project_files(name, None)
                .map_err(|e| WebError::from_store(&e))?;
            let kept_origin = if crate::document::keys::check_git_origin(&git_origin).is_ok() {
                Some(git_origin)
            } else {
                store
                    .project_fields(name)
                    .map_err(|e| WebError::from_store(&e))?
                    .git_origin
            };
            let nonempty = |value: String| (!value.is_empty()).then_some(value);
            let outcome = Outcome {
                error: Some(refused.message.clone()),
                fields: Some(ProjectFields {
                    git_origin: kept_origin,
                    agent_profile: nonempty(agent_profile),
                    owner: nonempty(owner),
                }),
                open: Some(Dialog::Fields),
                ..Outcome::default()
            };
            let shown = project_page(store, state, session, refused.status, &files, outcome)?;
            Err(refused.with_page(shown))
        }
    }
}

/// What the fields form does to the owner: a global admin's sets or clears
/// it as before; a project admin's form has no owner, so keeps it, and
/// one that changes it is refused (JD-148 REQ-04: `owner` is the global
/// admin's).
fn owner_change<'a>(
    store: &Store,
    session: &Session,
    project: &str,
    sent: Option<&str>,
    owner: &'a str,
) -> Result<FieldChange<'a>, WebError> {
    if session.roles.is_global_admin() {
        return Ok(sent.map_or(FieldChange::Keep, |_| FieldChange::from_form(owner)));
    }
    let Some(_) = sent else {
        return Ok(FieldChange::Keep);
    };
    let current = store
        .project_fields(project)
        .map_err(|e| WebError::from_store(&e))?
        .owner;
    if current.as_deref().unwrap_or_default() == owner {
        Ok(FieldChange::Keep)
    } else {
        Err(super::super::role_required(Capability::ManageServer, None))
    }
}

/// `POST /admin/projects/{name}/front-matter`: `content`,
/// `expected_revision` (the project revision the page showed) and an
/// optional `summary`, as `joedocs front-matter put --project` (JD-124
/// D-09).
pub(crate) fn front_matter(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let content = request.form("content").unwrap_or("").replace("\r\n", "\n");
    let written = super::front_matter::expected_revision(request).and_then(|expected| {
        store
            .write_key_file(
                &super::actor(session),
                KeyScope::Project(name),
                &content,
                expected,
                super::front_matter::summary(request),
            )
            .map_err(|e| WebError::from_store(&e))
    });
    match written {
        Ok(written) => Ok(redirect(&format!(
            "/admin/projects/{name}?keys={}",
            written.revision
        ))),
        Err(refused) if refused.status == StatusCode::NOT_FOUND => Err(refused),
        Err(refused) => {
            let files = store
                .project_files(name, None)
                .map_err(|e| WebError::from_store(&e))?;
            let outcome = Outcome {
                error: Some(refused.message.clone()),
                keys_value: Some(content),
                keys_revision: super::front_matter::expected_revision(request).ok(),
                open: Some(Dialog::Keys),
                ..Outcome::default()
            };
            let shown = project_page(store, state, session, refused.status, &files, outcome)?;
            Err(refused.with_page(shown))
        }
    }
}

/// The message after a key rename, from the redirect's query: only a
/// count and key names (letters, digits, `_` and `-`) are shown, so a
/// crafted link cannot put other text on the page.
fn renamed_message(count: &str, old: Option<&str>, new: Option<&str>) -> Option<String> {
    let count = count.parse::<u64>().ok()?;
    let (old, new) = (key_name(old?)?, key_name(new?)?);
    let noun = if count == 1 { "document" } else { "documents" };
    Some(format!("Renamed {old} to {new} in {count} {noun}."))
}

/// The most documents the message after a key fix names; the rest are
/// counted.
const FIXED_NAMED: usize = 20;

/// The message after a key fix, from the redirect's query: `keys_fixed`
/// holds `ID.revision` pairs, `more` how many documents it leaves out,
/// `left` the problems left. Only IDs and numbers are shown, so a crafted
/// link cannot put other text on the page.
fn fixed_message(fixed: &str, more: Option<&str>, left: Option<&str>) -> Option<String> {
    let mut named = Vec::new();
    // `none` when no key was renamed (only skips or missing keys).
    for pair in fixed.split(',').filter(|pair| *pair != "none") {
        let (id, revision) = pair.rsplit_once('.')?;
        let id = id.parse::<crate::document::DocumentId>().ok()?;
        let revision = revision.parse::<u64>().ok()?;
        named.push(format!("{id} revision {revision}"));
    }
    let more = more.map_or(Some(0), |more| more.parse::<u64>().ok())?;
    let left = left.map_or(Some(0), |left| left.parse::<u64>().ok())?;
    let mut text = if named.is_empty() {
        "No front matter key was renamed.".to_owned()
    } else {
        format!("Fixed front matter keys: {}", named.join(", "))
    };
    if more > 0 {
        let _ = write!(text, " and {more} more");
    }
    if !named.is_empty() {
        text.push('.');
    }
    match left {
        0 => {}
        1 => text.push_str(" 1 problem is left: see Fix front matter keys in the Actions menu."),
        n => {
            let _ = write!(
                text,
                " {n} problems are left: see Fix front matter keys in the Actions menu."
            );
        }
    }
    Some(text)
}

/// What the page says when a confirmed fix is no longer the one previewed.
const FIX_CHANGED: &str = "The fix changed since you opened it. Check it again.";

/// The refusal of a key check or fix: a file changed by hand is named,
/// with what to do, rather than reported as an internal error, since it
/// is the one refusal a person can resolve.
fn fix_refusal(error: &crate::store::Error) -> WebError {
    if let crate::store::Error::Integrity { .. } = error {
        return WebError::new(
            StatusCode::CONFLICT,
            "integrity",
            format!(
                "{error}. Nothing was changed: resolve it on the server (`joedocs check` lists it), then fix the keys."
            ),
        );
    }
    WebError::from_store(error)
}

/// `POST /admin/projects/{name}/front-matter/fix`: as `joedocs
/// front-matter check --fix -p NAME` (JD-128 REQ-08), as the signed-in
/// user. A refusal shows the page with the dialog open and what was wrong.
pub(crate) fn fix_keys(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    // Only the fix the user saw: a confirmation without the preview's
    // digest, or with an older one, writes nothing (AMD01-REQ-09).
    let digest = request.form("digest").unwrap_or("");
    let fixed = store
        .fix_previewed_front_matter_keys(&super::actor(session), Some(name), digest)
        .map_err(|e| fix_refusal(&e));
    match fixed {
        Ok(PreviewedKeyFix::Changed(now)) => {
            let refused = WebError::new(StatusCode::CONFLICT, "conflict", FIX_CHANGED);
            let files = store
                .project_files(name, None)
                .map_err(|e| WebError::from_store(&e))?;
            let outcome = Outcome {
                fix: Some(FixView {
                    changed: Some(FIX_CHANGED.to_owned()),
                    ..FixView::of(&now)
                }),
                open: Some(Dialog::Fix),
                ..Outcome::default()
            };
            let shown = project_page(store, state, session, refused.status, &files, outcome)?;
            Err(refused.with_page(shown))
        }
        Ok(PreviewedKeyFix::Fixed(fixed)) => {
            let documents: Vec<String> = fixed
                .iter()
                .flat_map(|project| &project.documents)
                .map(|d| format!("{}.{}", d.document_id, d.revision))
                .collect();
            let left = fixed
                .iter()
                .flat_map(|project| &project.fixes)
                .filter(|fix| !matches!(fix.change, KeyChange::Rename(_)))
                .count()
                + fixed
                    .iter()
                    .map(|project| project.left_out.len() + project.reserved_patterns.len())
                    .sum::<usize>();
            let more = documents.len().saturating_sub(FIXED_NAMED);
            let named = if documents.is_empty() {
                "none".to_owned()
            } else {
                documents
                    .iter()
                    .take(FIXED_NAMED)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let (more, left) = (more.to_string(), left.to_string());
            Ok(redirect(&link(
                &format!("/admin/projects/{name}"),
                &[
                    ("keys_fixed", Some(&named)),
                    ("more", (more != "0").then_some(more.as_str())),
                    ("left", (left != "0").then_some(left.as_str())),
                ],
            )))
        }
        Err(refused) if refused.status == StatusCode::NOT_FOUND => Err(refused),
        Err(refused) => {
            let files = store
                .project_files(name, None)
                .map_err(|e| WebError::from_store(&e))?;
            let outcome = Outcome {
                fix: Some(FixView {
                    error: Some(refused.message.clone()),
                    ..FixView::default()
                }),
                open: Some(Dialog::Fix),
                ..Outcome::default()
            };
            let shown = project_page(store, state, session, refused.status, &files, outcome)?;
            Err(refused.with_page(shown))
        }
    }
}

/// `key` when it is a plain key name: letters, digits, `_` and `-`.
fn key_name(key: &str) -> Option<&str> {
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    plain.then_some(key)
}

/// `POST /admin/projects/{name}/front-matter/rename`: `old` and `new`, as
/// `joedocs front-matter rename` (JD-124 REQ-08). A refusal shows the
/// page with the dialog open and the keys kept.
pub(crate) fn rename_key(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let old = request.form("old").unwrap_or("").trim().to_owned();
    let new = request.form("new").unwrap_or("").trim().to_owned();
    let renamed = store
        .rename_front_matter_key(&super::actor(session), name, &old, &new)
        .map_err(|e| WebError::from_store(&e));
    match renamed {
        Ok(renamed) => {
            let count = renamed.documents.len().to_string();
            Ok(redirect(&link(
                &format!("/admin/projects/{name}"),
                &[
                    ("renamed", Some(&count)),
                    ("old", Some(&old)),
                    ("new", Some(&new)),
                ],
            )))
        }
        Err(refused) if refused.status == StatusCode::NOT_FOUND => Err(refused),
        Err(refused) => {
            let files = store
                .project_files(name, None)
                .map_err(|e| WebError::from_store(&e))?;
            let outcome = Outcome {
                error: Some(refused.message.clone()),
                rename: Some((old, new)),
                open: Some(Dialog::Rename),
                ..Outcome::default()
            };
            let shown = project_page(store, state, session, refused.status, &files, outcome)?;
            Err(refused.with_page(shown))
        }
    }
}

/// `POST /admin/projects/{name}/agents-reviewed`: `revision`, the project
/// revision the page showed. A signed-in user's only (JD-89 D-05).
pub(crate) fn reviewed(
    store: &mut Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    if session.admin.user().is_none() {
        return Err(super::users::user_required());
    }
    let revision = request
        .form("revision")
        .and_then(|r| r.parse::<u64>().ok())
        .ok_or_else(|| {
            WebError::new(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "`revision` must be the project revision the page showed",
            )
        })?;
    store
        .mark_agents_reviewed(name, revision)
        .map_err(|e| WebError::from_store(&e))?;
    Ok(redirect(&format!("/admin/projects/{name}?reviewed=1")))
}

/// One revision of a project's files in its History.
pub(crate) struct HistoryLine {
    pub(crate) revision: u64,
    pub(crate) at: String,
    pub(crate) file: &'static str,
    pub(crate) author: String,
    pub(crate) client: String,
    pub(crate) summary: String,
    pub(crate) diff: String,
}

#[derive(Template)]
#[template(path = "project_history.html")]
struct HistoryPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    project: &'a str,
    project_title: &'a str,
    rows: Vec<HistoryLine>,
}

/// `GET /admin/projects/{name}/history`: every revision, newest first.
pub(crate) fn history(store: &Store, session: &Session, name: &str) -> Result<Response, WebError> {
    let files = store
        .project_files(name, None)
        .map_err(|e| WebError::from_store(&e))?;
    let revisions = store
        .project_history(name)
        .map_err(|e| WebError::from_store(&e))?;
    let rows = revisions
        .into_iter()
        .rev()
        .map(|r| HistoryLine {
            diff: diff_href(name, r.file, r.revision - 1, r.revision),
            revision: r.revision,
            at: r.at,
            file: r.file.file_name(),
            author: r.author,
            client: r.client,
            summary: r.summary,
        })
        .collect();
    let page = HistoryPage {
        title: &files.project.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Projects, ""),
        project: &files.project.name,
        project_title: &files.project.title,
        rows,
    };
    Ok(render(StatusCode::OK, &page))
}

#[derive(Template)]
#[template(path = "project_diff.html")]
struct DiffPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    project: &'a str,
    project_title: &'a str,
    file: ProjectFile,
    from: u64,
    to: u64,
    context: u32,
    lines: Vec<DiffLine>,
}

/// `GET /admin/projects/{name}/diff?file=AGENTS|ABOUT|KEYS&from=N[&to=M][&context=C]`.
pub(crate) fn diff(
    store: &Store,
    request: &WebRequest,
    session: &Session,
    name: &str,
) -> Result<Response, WebError> {
    let invalid =
        |message: String| WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message);
    let file = request
        .query("file")
        .and_then(ProjectFile::from_any_param)
        .ok_or_else(|| invalid("`file` must be AGENTS, ABOUT or KEYS".to_owned()))?;
    if request.query("from").is_none_or(str::is_empty) {
        return Err(invalid(
            "`from` is required: the older revision to compare".to_owned(),
        ));
    }
    let from = super::documents::number(request, "from", 0)?;
    let to = match request.query("to").filter(|t| !t.is_empty()) {
        None => None,
        Some(_) => Some(super::documents::number(request, "to", 0)?),
    };
    let context =
        u32::try_from(super::documents::number(request, "context", 3)?).unwrap_or(u32::MAX);
    let project = store
        .project_files(name, None)
        .map_err(|e| WebError::from_store(&e))?
        .project;
    let found = store
        .project_file_diff(name, file, from, to, context)
        .map_err(|e| WebError::from_store(&e))?;
    let page = DiffPage {
        title: &project.title,
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Projects, ""),
        project: &project.name,
        project_title: &project.title,
        file,
        from: found.from,
        to: found.to,
        context,
        lines: classify(&found.diff),
    };
    Ok(render(StatusCode::OK, &page))
}
