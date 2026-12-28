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
use crate::web::reasons::Reasons;

/// How long before `now` the timestamp `updated` was, in one short unit:
/// "5 min", "3 h", "2 d", and weeks from 14 days on; "now" within a minute
/// (JD-156 REQ-02).
fn age(now: &str, updated: &str) -> String {
    let seconds = |at: &str| {
        at.parse::<jiff::Timestamp>()
            .ok()
            .map(jiff::Timestamp::as_second)
    };
    let (Some(now), Some(updated)) = (seconds(now), seconds(updated)) else {
        return String::new();
    };
    let minutes = (now - updated) / 60;
    let (hours, days) = (minutes / 60, minutes / (60 * 24));
    match minutes {
        ..=0 => "now".to_owned(),
        1..60 => format!("{minutes} min"),
        _ if days == 0 => format!("{hours} h"),
        _ if days < 14 => format!("{days} d"),
        _ => format!("{} w", days / 7),
    }
}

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
    attention: Vec<(DocumentInfo, Reasons)>,
    /// More need attention than are shown: "View more…".
    attention_more: bool,
    /// The Board that shows each of them ([`super::board::attention_href`]).
    attention_href: String,
    /// Starred and Recently viewed ([`Panels`]); `None` when both are
    /// empty.
    panels: Option<String>,
    /// Every project's open `AGENTS.md` notice (JD-89 REQ-05).
    notices: Vec<super::projects::NoticeView>,
    /// The active project set's name, if one is active: Recent activity
    /// and the History card's last change, which may be another
    /// project's, are then left out (JD-100 REQ-12).
    set: Option<&'a str>,
    /// The time of the last change, when the panels show every project.
    last_change: Option<&'a str>,
    /// The live comment counts of the documents that need attention, for 💬
    /// (JD-138 D-11).
    comments: HashMap<String, u64>,
    /// The server's time as the page is made, for the ages (JD-156 D-18).
    now: String,
}

impl OverviewPage<'_> {
    /// How many live comments `id` has: 💬 beside its ID when any.
    fn comments(&self, id: &str) -> u64 {
        self.comments.get(id).copied().unwrap_or(0)
    }

    /// How long ago `updated` was, in short.
    fn age(&self, updated: &str) -> String {
        age(&self.now, updated)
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

/// Starred and Recently viewed, side by side: part of the Overview, and
/// alone the reply to an unstar there, which htmx puts in their place
/// (JD-156 AMD01-REQ-06). Both together, since empty rows keep them the
/// same height.
#[derive(Template)]
#[template(path = "overview_panels.html")]
struct Panels<'a> {
    csrf: &'a str,
    /// The set these panels are shown under, sent with an unstar.
    set_token: Option<String>,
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
    /// The listed documents' live comment counts, for 💬 (JD-138 D-11).
    comments: HashMap<String, u64>,
}

impl<'a> Panels<'a> {
    /// The panels of `session`, of the documents in `within` (`None`:
    /// every project).
    fn of(
        store: &Store,
        session: &'a Session,
        within: Option<&[String]>,
    ) -> Result<Self, WebError> {
        let user = session.admin.user();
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
        let listed: Vec<DocumentInfo> = starred.iter().chain(&viewed).cloned().collect();
        Ok(Self {
            csrf: &session.csrf,
            set_token: super::view::page_token(session),
            starred_pad: pad(&starred),
            viewed_pad: pad(&viewed),
            comments: super::comment_counts(store, &listed)?,
            starred,
            starred_more,
            viewed,
        })
    }

    /// How many live comments `id` has: 💬 beside its ID when any.
    fn comments(&self, id: &str) -> u64 {
        self.comments.get(id).copied().unwrap_or(0)
    }
}

/// Whether the Overview shows only some projects to `session`: under a
/// project set, or when some are hidden from the person.
fn is_scoped(session: &Session) -> bool {
    session.view.active().is_some() || session.view.hides_some()
}

/// The two panels alone, as they are now: the reply to an unstar on the
/// Overview (`super::document::star`).
pub(super) fn panels(store: &Store, session: &Session) -> Result<Response, WebError> {
    let within = if is_scoped(session) {
        let all = store.projects().map_err(|e| WebError::from_store(&e))?;
        let viewed = session.view.scope(all);
        Some(viewed.into_iter().map(|p| p.name).collect::<Vec<_>>())
    } else {
        None
    };
    let panels = Panels::of(store, session, within.as_deref())?;
    Ok(render(StatusCode::OK, &panels))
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
    let scoped = is_scoped(session);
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
    let within = scoped.then_some(projects.as_slice());
    let panels = Panels::of(store, session, within)?;
    let panels = if panels.starred.is_empty() && panels.viewed.is_empty() {
        None
    } else {
        Some(panels.render().map_err(|error| {
            tracing::error!(%error, "cannot render the Overview's panels");
            WebError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
        })?)
    };
    let lit: Vec<DocumentInfo> = attention.iter().map(|(d, _)| d.clone()).collect();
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
        comments: super::comment_counts(store, &lit)?,
        now: store.now(),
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
        panels,
        last_change: report.store.last_change.as_deref().filter(|_| !scoped),
        report: &report,
        set,
    };
    Ok(render(StatusCode::OK, &page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_is_one_short_unit() {
        const MINUTE: i64 = 60;
        const HOUR: i64 = 60 * MINUTE;
        const DAY: i64 = 24 * HOUR;
        let now = 1_793_000_000;
        let at = |seconds| {
            crate::clock::format_timestamp(jiff::Timestamp::from_second(seconds).unwrap())
        };
        for (before, want) in [
            (0, "now"),
            (59, "now"),
            (MINUTE, "1 min"),
            (HOUR - 1, "59 min"),
            (HOUR, "1 h"),
            (DAY - 1, "23 h"),
            (DAY, "1 d"),
            (14 * DAY - 1, "13 d"),
            (14 * DAY, "2 w"),
            (365 * DAY, "52 w"),
            // Another machine's clock may be ahead.
            (-MINUTE, "now"),
        ] {
            assert_eq!(age(&at(now), &at(now - before)), want, "{before} s");
        }
        assert_eq!(age(&at(now), "not a time"), "");
    }
}
