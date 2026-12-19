//! The Overview: what `joedocs status` reports, the documents that need
//! attention, a signed-in user's starred and recently viewed documents
//! (JD-88), the projects and the latest audit entries, each linking to its
//! workspace.

use std::collections::HashMap;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebState, render};
use super::{Chrome, Section};
use crate::db::AuditRow;
use crate::status::{self, Health, StatusReport};
use crate::store::{AuditRequest, DocumentInfo, RECENT_VIEWS, STARRED, Store, VIEWED};

/// How many audit entries the Overview shows.
const RECENT: u64 = 10;

/// How many lit and starred documents the Overview lists before "View
/// more…" (JD-88 AMD01-REQ-04).
const PANEL_ROWS: usize = 5;

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    report: &'a StatusReport,
    health: String,
    health_ok: bool,
    vault: String,
    state: String,
    database: String,
    history: String,
    /// The latest audit entries; `None` leaves Recent activity out.
    audit: Option<Vec<AuditRow>>,
    /// The documents that need attention, longest waiting first, with
    /// their reasons; at most [`PANEL_ROWS`].
    attention: Vec<(DocumentInfo, String)>,
    /// More need attention than are shown: "View more…".
    attention_more: bool,
    /// The Board that shows each of them ([`super::board::attention_href`]).
    attention_href: String,
    /// The signed-in user's starred documents, most recently starred
    /// first, at most [`PANEL_ROWS`]; empty for an admin token's session
    /// (JD-83 Q-04). An empty panel is not shown.
    starred: Vec<DocumentInfo>,
    /// More are starred than are shown: "View more…".
    starred_more: bool,
    /// The signed-in user's recently viewed documents, likewise.
    viewed: Vec<DocumentInfo>,
    /// Empty rows that keep Starred and Recently viewed five rows tall
    /// (JD-88 AMD02-REQ-02).
    starred_pad: usize,
    viewed_pad: usize,
    /// Every project's open `AGENTS.md` notice (JD-89 REQ-05).
    notices: Vec<super::projects::NoticeView>,
    /// The active project set's name, if one is active: Recent activity
    /// and the History card's last change, which may be another
    /// project's, are then left out (JD-100 REQ-12).
    set: Option<&'a str>,
    /// The time of the last change, when the panels show every project.
    last_change: Option<&'a str>,
    /// The listed documents' live comment counts, for 💬 (JD-138 D-11).
    comments: HashMap<String, u64>,
}

impl OverviewPage<'_> {
    /// How many live comments `id` has: 💬 beside its ID when any.
    fn comments(&self, id: &str) -> u64 {
        self.comments.get(id).copied().unwrap_or(0)
    }
}

/// The empty rows that bring a shown list up to [`PANEL_ROWS`]; none for
/// an empty list, which is not shown.
fn pad(docs: &[DocumentInfo]) -> usize {
    if docs.is_empty() {
        0
    } else {
        PANEL_ROWS.saturating_sub(docs.len())
    }
}

/// The live comment counts of the documents the three tables list, in
/// one query (JD-138 D-11).
fn listed_comments(
    store: &Store,
    attention: &[(DocumentInfo, String)],
    starred: &[DocumentInfo],
    viewed: &[DocumentInfo],
) -> Result<HashMap<String, u64>, WebError> {
    let listed: Vec<DocumentInfo> = attention
        .iter()
        .map(|(d, _)| d)
        .chain(starred)
        .chain(viewed)
        .cloned()
        .collect();
    super::comment_counts(store, &listed)
}

/// The latest audit entries for Recent activity: none when the panels
/// show only some projects, since the audit names no project, nor for a
/// person who is not a global admin (JD-148 REQ-04).
fn recent_activity(
    store: &Store,
    session: &Session,
    scoped: bool,
) -> Result<Option<Vec<AuditRow>>, WebError> {
    if scoped || !session.roles.is_global_admin() {
        return Ok(None);
    }
    store
        .audit_entries(&AuditRequest {
            start: 1,
            limit: RECENT,
            ..AuditRequest::default()
        })
        .map(|page| Some(page.items))
        .map_err(|e| WebError::from_store(&e))
}

/// `GET /admin/`.
pub(crate) fn page(
    store: &Store,
    state: &WebState,
    session: &Session,
) -> Result<Response, WebError> {
    let mut report = status::collect_parts(
        store,
        state.config_file.clone(),
        state.bind,
        true,
        true,
        &crate::systemd::Systemctl,
    )
    .map_err(|error| match error {
        crate::Error::Store(error) => WebError::from_store(&error),
        other => {
            tracing::error!(error = %other, "cannot gather the status for the Overview");
            WebError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
        }
    })?;
    // Under a project set, every panel shows only its projects (JD-100
    // REQ-12); the audit names no project, so Recent activity is left out.
    // So it is for a person some projects are hidden from (JD-148 REQ-03),
    // and the audit log is a global admin's alone (REQ-04).
    let set = session.view.active().map(|set| set.name.as_str());
    let scoped = set.is_some() || session.view.hides_some();
    report
        .store
        .projects
        .retain(|p| session.view.covers(&p.name));
    let audit = recent_activity(store, session, scoped)?;
    let projects: Vec<String> = report
        .store
        .projects
        .iter()
        .map(|p| p.name.clone())
        .collect();
    let mut attention =
        super::board::needing_attention(store, &projects, &state.options.board.closed_statuses)?;
    let attention_more = attention.len() > PANEL_ROWS;
    let attention_href =
        super::board::attention_href(store, &state.options.board.closed_statuses, None);
    attention.truncate(PANEL_ROWS);
    let user = session.admin.user();
    let within = scoped.then_some(projects.as_slice());
    let marked = |mark: &str, limit: u64| match user {
        Some(user) => store
            .marked_by(&user.id, mark, within, limit)
            .map_err(|e| WebError::from_store(&e)),
        None => Ok(Vec::new()),
    };
    // One more than shown says whether there are more.
    let mut starred = marked(STARRED, PANEL_ROWS as u64 + 1)?;
    let starred_more = starred.len() > PANEL_ROWS;
    starred.truncate(PANEL_ROWS);
    let viewed = marked(VIEWED, RECENT_VIEWS)?;
    let (starred_pad, viewed_pad) = (pad(&starred), pad(&viewed));
    let (health, health_ok) = match &report.health {
        Health::Ok => ("ok".to_owned(), true),
        Health::Unexpected(first) => (format!("unexpected answer ({first})"), false),
        Health::Unreachable(error) => (format!("not reachable ({error})"), false),
    };
    let size = |d: &status::DirSize| format!("{} in {} files", status::human(d.bytes), d.files);
    let notices = store
        .agents_notices(within)
        .map_err(|e| WebError::from_store(&e))?
        .iter()
        .map(super::projects::NoticeView::elsewhere)
        .collect();
    let page = OverviewPage {
        comments: listed_comments(store, &attention, &starred, &viewed)?,
        notices,
        title: "Overview",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Overview, ""),
        health,
        health_ok,
        vault: size(&report.vault),
        state: size(&report.state),
        database: status::human(report.database_bytes),
        history: size(&report.history),
        audit,
        attention,
        attention_more,
        attention_href,
        starred,
        starred_more,
        starred_pad,
        viewed_pad,
        viewed,
        last_change: report.store.last_change.as_deref().filter(|_| !scoped),
        report: &report,
        set,
    };
    Ok(render(StatusCode::OK, &page))
}
