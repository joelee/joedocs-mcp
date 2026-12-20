//! The Archive page: archived documents, filtered by several projects and
//! types with the filter parts and ordered by the View menu (JD-100
//! REQ-16), as `joedocs archive list` lists them, and restoring one as `archive restore`
//! does, by the signed-in admin.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, redirect, render};
use super::filters::{self, Group};
use super::view::{self, SetCheck};
use super::{Chrome, Section, actor, link, refused_with_link};
use crate::store::{ArchivedInfo, Settings, Store};

#[derive(Template)]
#[template(path = "archive.html")]
struct ArchivePage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    projects: Group,
    types: Group,
    /// How many filters are in force, for the bar's count.
    active: usize,
    view: View,
    /// What the last action did, when the URL says.
    notice: Option<String>,
    results: ArchiveResults,
}

/// The results region, also sent alone to htmx when a filter changes.
#[derive(Template)]
#[template(path = "archive_results.html")]
struct ArchiveResults {
    items: Vec<ArchivedInfo>,
    /// The session's CSRF token, for the restore forms.
    csrf: String,
    /// The active project set has no projects: no rows, and they say why.
    empty_set: bool,
    /// The projects whose documents the person may restore: a writer's
    /// (JD-148 REQ-04).
    restorable: std::collections::BTreeSet<String>,
}

impl ArchiveResults {
    /// Whether `project`'s documents offer Restore.
    fn restores(&self, project: &str) -> bool {
        self.restorable.contains(project)
    }
}

/// The orders the View menu offers, as `(sort, label)`; the first is the
/// default, newest first (JD-100 REQ-16).
const SORTS: [(&str, &str); 4] = [
    ("archived", "Archived"),
    ("id", "Document ID"),
    ("title", "Title"),
    ("project", "Project"),
];

/// The View menu: the order asked for.
struct View {
    /// The sort's name, `archived` by default.
    sort: &'static str,
    /// `desc` or `asc`.
    dir: &'static str,
    /// Every sort the menu offers, as `(value, label, chosen)`.
    sorts: Vec<(&'static str, &'static str, bool)>,
    /// What the menu's button says, e.g. "Archived ↓".
    summary: String,
}

impl View {
    /// The order the address asks for: none is newest archived first; a
    /// `sort` without `dir` is ascending, as on Documents.
    fn of(request: &WebRequest) -> Self {
        let asked = request.query("sort").filter(|s| !s.is_empty());
        let (sort, label) = SORTS
            .into_iter()
            .find(|(name, _)| Some(*name) == asked)
            .unwrap_or(SORTS[0]);
        let descending = asked.is_none() || request.query("dir") == Some("desc");
        Self {
            sort,
            dir: if descending { "desc" } else { "asc" },
            sorts: SORTS
                .iter()
                .map(|(name, label)| (*name, *label, *name == sort))
                .collect(),
            summary: format!("{label} {}", if descending { "↓" } else { "↑" }),
        }
    }

    /// `items`, which come newest archived first, in this order; equal
    /// ones keep that order.
    fn apply(&self, items: &mut [ArchivedInfo]) {
        let id_order = |id: &str| match id.rsplit_once('-') {
            Some((key, n)) => (key.to_owned(), n.parse::<u64>().unwrap_or(0)),
            None => (id.to_owned(), 0),
        };
        let descending = self.dir == "desc";
        items.sort_by(|a, b| {
            let order = match self.sort {
                "id" => id_order(&a.document.id).cmp(&id_order(&b.document.id)),
                "title" => a
                    .document
                    .title
                    .to_lowercase()
                    .cmp(&b.document.title.to_lowercase()),
                "project" => a.document.project.cmp(&b.document.project),
                _ => a.archived_at.cmp(&b.archived_at),
            };
            if descending { order.reverse() } else { order }
        });
    }
}

/// `GET /admin/archive`, with `project` and `type` (several of each), and
/// the View menu's `sort` and `dir`.
pub(crate) fn list(
    store: &Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let fragment = request.wants_fragment();
    // A later request of a page shown under another project set, or before
    // it changed, gets the reload notice (JD-100 REQ-09).
    if fragment && view::check(request, session)? == SetCheck::Changed {
        return Ok(view::changed());
    }
    let all = super::view::projects(store, session)?;
    // A project outside the set gets the neutral page (REQ-10).
    if let Some(page) = view::outside(request, session, &all, Section::Archive) {
        return Ok(if fragment { view::changed() } else { page });
    }
    let settings = store.settings();
    let names: Vec<String> = all.iter().map(|p| p.name.clone()).collect();
    check_address(request, &names, settings, session.admin.user().is_some())?;
    // From here the page shows only the session's projects (REQ-17).
    let all = session.view.scope(all);
    let names: Vec<String> = all.iter().map(|p| p.name.clone()).collect();
    let empty_set = session.view.active().is_some() && all.is_empty();
    let projects = filters::named(request, "project", &names);
    let types = filters::named(request, "type", &settings.types);
    // In view: the projects named, or every project.
    let in_view = if projects.is_empty() {
        names.clone()
    } else {
        projects.clone()
    };
    let mut items = store
        .archived_in(&in_view, &types)
        .map_err(|e| WebError::from_store(&e))?;
    let view = View::of(request);
    view.apply(&mut items);
    let results = ArchiveResults {
        items,
        csrf: session.csrf.clone(),
        restorable: all
            .iter()
            .filter(|p| {
                session
                    .roles
                    .allows(&p.name, crate::store::Capability::Write)
            })
            .map(|p| p.name.clone())
            .collect(),
        empty_set,
    };
    if fragment {
        return Ok(render(StatusCode::OK, &results));
    }
    let page = ArchivePage {
        title: "Archive",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Archive, ""),
        active: usize::from(!projects.is_empty()) + usize::from(!types.is_empty()),
        projects: filters::group(&all, &names, &projects, true),
        types: filters::group(&[], &settings.types, &types, false),
        view,
        notice: notice(request),
        results,
    };
    Ok(render(StatusCode::OK, &page))
}

/// Refuses an address naming a project or type that does not exist, or a
/// sort or order the View menu does not offer, as Documents does, or for
/// an admin token's session, which has no project set, any `set`.
fn check_address(
    request: &WebRequest,
    names: &[String],
    settings: &Settings,
    signed_in: bool,
) -> Result<(), WebError> {
    let sorts: Vec<&str> = SORTS.iter().map(|(name, _)| *name).collect();
    let mut unknown = filters::unknown_values(
        request,
        &[("project", names), ("type", &settings.types)],
        &[("sort", &sorts), ("dir", &["desc", "asc"])],
    );
    if !signed_in && let Some(set) = request.query("set") {
        unknown.push(format!("set: {set}"));
    }
    if unknown.is_empty() {
        return Ok(());
    }
    Err(filters::unknown_refusal(
        &filters::Refusing {
            address: "The Archive's address",
            path: "/admin/archive",
            reset: "Show the whole Archive",
            view: "archive",
        },
        &unknown,
    ))
}

/// The notice for `done=archived` and the archived `id`.
fn notice(request: &WebRequest) -> Option<String> {
    if request.query("done")? != "archived" {
        return None;
    }
    let id = request
        .query("id")?
        .parse::<crate::document::DocumentId>()
        .ok()?;
    Some(format!(
        "Archived {id}. Restore it from the list below to bring it back as a new revision."
    ))
}

/// `POST /admin/archive/{id}/restore`: back to the document, which reports
/// the new revision, with a warning when the restore could not convert it
/// to multi-file (JD-124 AMD02-REQ-04).
pub(crate) fn restore(
    store: &mut Store,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let restored = store
        .unarchive(&actor(session), id)
        .map_err(|e| refused_with_link(&e, "/admin/archive", "Back to the Archive"))?;
    Ok(redirect(&link(
        &format!("/admin/documents/{}", restored.id),
        &[(
            "done",
            Some(if restored.warnings.is_empty() {
                "unarchived"
            } else {
                "unarchived-single"
            }),
        )],
    )))
}
