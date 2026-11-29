//! The Overview: what `joedocs status` reports, the documents that need
//! attention, a signed-in user's starred and recently viewed documents
//! (JD-88), the projects and the latest audit entries, each linking to its
//! workspace.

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

/// How many starred, and how many lit, documents the Overview lists
/// (JD-88 D-05).
const PANEL_ROWS: usize = 10;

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
    audit: Vec<AuditRow>,
    /// The documents that need attention, with their reasons.
    attention: Vec<(DocumentInfo, String)>,
    /// The signed-in user's starred documents; none for an admin token's
    /// session (JD-83 Q-04).
    starred: Option<Vec<DocumentInfo>>,
    /// The signed-in user's recently viewed documents, likewise.
    viewed: Option<Vec<DocumentInfo>>,
}

/// `GET /admin/`.
pub(crate) fn page(
    store: &Store,
    state: &WebState,
    session: &Session,
) -> Result<Response, WebError> {
    let report = status::collect_parts(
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
    let audit = store
        .audit_entries(&AuditRequest {
            start: 1,
            limit: RECENT,
            ..AuditRequest::default()
        })
        .map_err(|e| WebError::from_store(&e))?
        .items;
    let projects: Vec<String> = report
        .store
        .projects
        .iter()
        .map(|p| p.name.clone())
        .collect();
    let mut attention =
        super::board::needing_attention(store, &projects, &state.options.board.closed_statuses)?;
    attention.truncate(PANEL_ROWS);
    let user = session.admin.user();
    let marked = |mark: &str, limit: u64| match user {
        Some(user) => store
            .marked_by(&user.id, mark, limit)
            .map(Some)
            .map_err(|e| WebError::from_store(&e)),
        None => Ok(None),
    };
    let starred = marked(STARRED, PANEL_ROWS as u64)?;
    let viewed = marked(VIEWED, RECENT_VIEWS)?;
    let (health, health_ok) = match &report.health {
        Health::Ok => ("ok".to_owned(), true),
        Health::Unexpected(first) => (format!("unexpected answer ({first})"), false),
        Health::Unreachable(error) => (format!("not reachable ({error})"), false),
    };
    let size = |d: &status::DirSize| format!("{} in {} files", status::human(d.bytes), d.files);
    let page = OverviewPage {
        title: "Overview",
        assets: assets::urls(),
        chrome: Chrome::new(session, Section::Overview, ""),
        health,
        health_ok,
        vault: size(&report.vault),
        state: size(&report.state),
        database: status::human(report.database_bytes),
        history: size(&report.history),
        audit,
        attention,
        starred,
        viewed,
        report: &report,
    };
    Ok(render(StatusCode::OK, &page))
}
