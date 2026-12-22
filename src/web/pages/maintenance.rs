//! The Maintenance page: `check` with the advice the command prints and
//! the problem count; `reindex` after a confirmation, with its report; a
//! backup download (handled in `web::backup`, which shares the admin API's
//! code); and the commands that run only on the server.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebState, render};
use super::{Chrome, Section};
use crate::store::Store;

/// The deployment guide, for the commands that run only on the server.
const DEPLOYMENT_GUIDE: &str = "https://github.com/joelee/joedocs-mcp/blob/main/docs/deployment.md";

/// What `check` found.
pub(crate) struct CheckResult {
    pub(crate) problems: usize,
    /// The report as `joedocs check` prints it.
    pub(crate) text: String,
}

#[derive(Template)]
#[template(path = "maintenance.html")]
struct MaintenancePage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    /// Live and archived documents, which a backup holds.
    documents: u64,
    check: Option<CheckResult>,
    /// The report as `joedocs reindex` prints it.
    reindex: Option<String>,
    guide: &'static str,
}

/// `GET /admin/maintenance`.
pub(crate) fn page(store: &Store, session: &Session) -> Result<Response, WebError> {
    show(store, session, None, None)
}

/// `POST /admin/maintenance/check`: the report the admin API's `check`
/// gives, with the themes and skills directories read again and the configuration
/// warnings.
pub(crate) fn check(
    store: &Store,
    state: &WebState,
    session: &Session,
) -> Result<Response, WebError> {
    let options = &state.options;
    let start = crate::admin::StartProblems {
        themes: crate::web::themes::problems(
            &options.theme_settings,
            state.config_file.as_deref(),
            &crate::fs::RealFs,
        ),
        skills: crate::skills::problems(
            &options.skill_settings,
            &crate::skills::protected(store.paths()),
            &crate::fs::RealFs,
        ),
    };
    let mut text = Vec::new();
    let problems = match crate::admin::check(store, &options.config_warnings, &start, &mut text) {
        Ok(()) => 0,
        Err(crate::Error::Problems(count)) => count,
        Err(error) => return Err(WebError::from_crate(&error)),
    };
    let result = CheckResult {
        problems,
        text: String::from_utf8_lossy(&text).into_owned(),
    };
    show(store, session, Some(result), None)
}

/// `POST /admin/maintenance/reindex`.
pub(crate) fn reindex(store: &mut Store, session: &Session) -> Result<Response, WebError> {
    let report = store.reindex().map_err(|e| WebError::from_store(&e))?;
    let mut text = Vec::new();
    crate::admin::report_reindex(&report, &mut text).map_err(|e| WebError::from_crate(&e))?;
    let text = String::from_utf8_lossy(&text).into_owned();
    show(store, session, None, Some(text))
}

fn show(
    store: &Store,
    session: &Session,
    check: Option<CheckResult>,
    reindex: Option<String>,
) -> Result<Response, WebError> {
    let summary = store.summary().map_err(|e| WebError::from_store(&e))?;
    let page = MaintenancePage {
        title: "Maintenance",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Maintenance, ""),
        documents: summary.projects.iter().map(|p| p.live + p.archived).sum(),
        check,
        reindex,
        guide: DEPLOYMENT_GUIDE,
    };
    Ok(render(StatusCode::OK, &page))
}
