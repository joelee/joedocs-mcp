//! The Board (JD-47): the live documents of the chosen projects as cards, in
//! a column per status and a row per type, per project, or one row. It only
//! reads. The page script (`board.js`) fetches the grid again
//! (`?fragment=1`) when the change stream says something changed.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, WebState, render};
use super::filters::{self, Group};
use super::view::{self, SetCheck};
use super::{Chrome, Section};
use crate::db::Sort;
use crate::document::links::without_html_comments;
use crate::store::{
    ApprovalRequested, DocumentInfo, ListRequest, MAX_LIST_LIMIT, MAX_SEARCH_LIMIT, STARRED,
    SearchHit, SearchRequest, Store, Waiting,
};
use crate::web::key_names::{Author, KeyNames};
use crate::web::reasons::{self, Reasons, cut};

/// The most opening text a preview shows, in characters.
const PREVIEW_CHARS: usize = 700;

/// The card preview of a document outside the session's project set
/// (JD-100 REQ-11, B8): it says so, and nothing of the document.
#[derive(Template)]
#[template(
    source = "<p class=\"hint\">This document is outside your project set.</p>",
    ext = "html"
)]
struct OutsidePreview;

/// The card preview: the document's facts and its opening text.
#[derive(Template)]
#[template(path = "board_preview.html")]
struct Preview {
    id: String,
    title: String,
    project: String,
    doc_type: String,
    status: String,
    revision: u64,
    updated: String,
    /// Who wrote the latest revision, with a renamed key's current name.
    updated_by: Author,
    attention: Option<Reasons>,
    paragraphs: Vec<String>,
    cut: bool,
}

#[derive(Template)]
#[template(path = "board.html")]
struct BoardPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    panel: Panel,
    view: View,
    refresh_ms: u32,
    preview_ms: u32,
    /// `?debug=1`: show the page script's counters (developer use).
    debug: bool,
    grid: BoardGrid,
    notices: BoardNotices,
}

/// The `AGENTS.md` notices of the projects in view (JD-89 REQ-05), above
/// the grid, and sent with it to the page script so a refresh updates them.
#[derive(Template)]
#[template(path = "board_notices.html")]
struct BoardNotices {
    notices: Vec<super::projects::NoticeView>,
}

impl BoardNotices {
    fn of(store: &Store, projects: &[String]) -> Result<Self, WebError> {
        Ok(Self {
            notices: store
                .agents_notices(Some(projects))
                .map_err(|e| WebError::from_store(&e))?
                .iter()
                .map(super::projects::NoticeView::elsewhere)
                .collect(),
        })
    }
}

/// What `?fragment=1` sends: the grid first, then the notices.
#[derive(Template)]
#[template(source = "{{ grid|safe }}\n{{ notices|safe }}", ext = "html")]
struct BoardFragment {
    grid: BoardGrid,
    notices: BoardNotices,
}

/// The filter panel's choices (JD-71).
struct Panel {
    projects: Group,
    types: Group,
    statuses: Group,
    /// The statuses lit by default (the active ones), comma-separated.
    status_default: String,
    /// How many filters differ from their defaults: the header line's
    /// chips (Clear all shows from two, JD-71 amendment 03).
    active: usize,
    /// The lit statuses are the default, so Active only would do nothing.
    statuses_at_default: bool,
    /// Every status is lit, so All would do nothing.
    statuses_all_lit: bool,
    /// The Only starred switch, for a signed-in user only: whether it is
    /// on (JD-88 REQ-06).
    starred: Option<bool>,
}

/// How the grid is grouped and sorted, and whether only lit cards show.
#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    attention_only: bool,
    /// `starred=1`: only the signed-in user's starred cards.
    starred_only: bool,
    /// `type`, `project` or `none`.
    group: &'static str,
    /// `updated`, `created` or `id`.
    sort: &'static str,
    /// `desc` or `asc`.
    dir: &'static str,
    /// The keys of the rows folded to one line (`collapse`, any number).
    collapsed: Vec<String>,
    /// Whether the Filters panel is shut (`filters=closed`).
    filters_closed: bool,
}

impl View {
    fn of(request: &WebRequest) -> Self {
        let pick = |key: &str, allowed: &[&'static str]| -> &'static str {
            request
                .query(key)
                .and_then(|v| allowed.iter().find(|a| **a == v).copied())
                .unwrap_or(allowed[0])
        };
        Self {
            attention_only: request.query("attention") == Some("1"),
            starred_only: request.query("starred") == Some("1"),
            filters_closed: request.query("filters") == Some("closed"),
            group: pick("group", &["type", "project", "none"]),
            sort: pick("sort", &["updated", "created", "id"]),
            dir: pick("dir", &["desc", "asc"]),
            collapsed: request.query_list("collapse"),
        }
    }
}

/// The grid, also sent alone to the page script.
#[derive(Template)]
#[template(path = "board_grid.html")]
struct BoardGrid {
    /// The store's change marker when the grid was read, for the stream.
    marker: String,
    columns: Vec<Column>,
    rows: Vec<Row>,
    /// Whether rows have titles (not when ungrouped).
    titled: bool,
    /// How many of its documents need attention, folded rows included.
    lit: usize,
    /// The active project set has no projects: the empty grid says so.
    empty_set: bool,
}

struct Column {
    status: String,
    count: usize,
}

struct Row {
    key: String,
    label: String,
    /// Folded to one line: each status's count, without its cards.
    folded: bool,
    cells: Vec<Cell>,
}

struct Cell {
    status: String,
    cards: Vec<Card>,
}

struct Card {
    id: String,
    title: String,
    status: String,
    doc_type: String,
    revision: u64,
    created: String,
    updated: String,
    /// Who wrote the latest revision, with a renamed key's current name.
    updated_by: Author,
    /// Why the card is lit, when it is.
    attention: Option<Reasons>,
    /// For a plan being built (approved, or in progress under the 0.7.1
    /// workflow), its state and current step; for a built plan in
    /// review, its finished state (JD-128 D-16).
    building: Option<Building>,
    /// The key of the row the card sits in.
    row: String,
    /// How many live comments it has: 💬 beside its ID when any, and
    /// `data-comments` for the live refresh (JD-138 D-11).
    comments: u64,
    /// Starred by the signed-in user: ★ beside its ID.
    starred: bool,
}

/// `GET /admin/board`: `project`, `type` and `status` (any number each;
/// none means every project, every type, and every status that is not
/// closed), `attention=1`, `group`, `sort`, `dir`, `collapse` (the keys of
/// rows folded to one line, any number), `filters=closed` (the Filters
/// panel shut); `fragment=1` for the grid alone. The list keys (`project`,
/// `type`, `status`, `collapse`) take their values comma-separated
/// (`project=a,b`), repeated (`project=a&project=b`), or both.
pub(crate) fn page(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    let board = &state.options.board;
    // Stars are a signed-in user's own; an admin token's session has none
    // (JD-83 Q-04).
    let user = session.admin.user().map(|u| u.id.as_str());
    let all_projects = super::view::projects(store, session)?;
    // A later request of a page shown under another project set, or before
    // it changed, gets the reload notice (JD-100 REQ-09).
    let fragment = request.query("fragment") == Some("1");
    if fragment && view::check(request, session)? == SetCheck::Changed {
        return Ok(view::changed());
    }
    // A project outside the set gets the neutral page (REQ-10); its grid
    // was never shown under this set.
    if let Some(page) = view::outside(request, session, &all_projects, Section::Board) {
        return Ok(if fragment { view::changed() } else { page });
    }
    // From here the Board knows only the session's projects (REQ-11).
    let all_projects = session.view.scope(all_projects);
    let settings = store.settings();
    let chosen = |key: &str, all: &[String], default: &dyn Fn(&str) -> bool| {
        filters::chosen(request, key, all, default)
    };
    // What the form ticks for projects and types: only the values the
    // address names, and none when it names none or every one (both mean
    // all).
    let named = |key: &str, all: &[String]| filters::named(request, key, all);
    let project_names: Vec<String> = all_projects.iter().map(|p| p.name.clone()).collect();
    check_address(request, &project_names, settings, user.is_some())?;
    let projects = chosen("project", &project_names, &|_| true);
    let types = chosen("type", &settings.types, &|_| true);
    let statuses = chosen("status", &settings.statuses, &|s| {
        board.active_statuses.iter().any(|a| a == s)
    });
    let view = View::of(request);
    let mut grid = grid(
        store,
        &Chosen {
            projects: &projects,
            types: &types,
            statuses: &statuses,
            closed: &board.closed_statuses,
        },
        user,
        &view,
        &KeyNames::load_with_writers(store, state.options.current_key_names)
            .map_err(|e| WebError::from_store(&e))?,
    )?;
    grid.empty_set = session.view.active().is_some() && all_projects.is_empty();
    let notices = BoardNotices::of(store, &projects)?;
    if fragment {
        return Ok(render(StatusCode::OK, &BoardFragment { grid, notices }));
    }
    let status_default: Vec<String> = settings
        .statuses
        .iter()
        .filter(|s| board.active_statuses.contains(s))
        .cloned()
        .collect();
    let panel = Panel {
        projects: filters::group(
            &all_projects,
            &project_names,
            &named("project", &project_names),
            true,
        ),
        // Only projects have titles: a type or status named like a project
        // keeps its own name.
        types: filters::group(&[], &settings.types, &named("type", &settings.types), false),
        statuses: filters::group(&[], &settings.statuses, &statuses, false),
        active: usize::from(!named("project", &project_names).is_empty())
            + usize::from(!named("type", &settings.types).is_empty())
            + usize::from(statuses != status_default)
            + usize::from(view.attention_only)
            + usize::from(view.starred_only),
        statuses_at_default: statuses == status_default,
        statuses_all_lit: statuses.len() == settings.statuses.len(),
        status_default: status_default.join(","),
        starred: user.map(|_| view.starred_only),
    };
    let page = BoardPage {
        title: "Board",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Board, ""),
        panel,
        view,
        refresh_ms: board.refresh_ms,
        preview_ms: board.preview_ms,
        debug: request.query("debug") == Some("1"),
        grid,
        notices,
    };
    Ok(render(StatusCode::OK, &page))
}

/// Refuses an address naming a project, type or status the Board does not
/// know, a view value out of range, a `starred` other than `1`, or, for
/// an admin token's session, `starred` or `set` at all (JD-83 Q-04, JD-100
/// REQ-09).
fn check_address(
    request: &WebRequest,
    project_names: &[String],
    settings: &crate::store::Settings,
    signed_in: bool,
) -> Result<(), WebError> {
    let unknown = filters::unknown_values(
        request,
        &[
            ("project", project_names),
            ("type", &settings.types),
            ("status", &settings.statuses),
        ],
        &[
            ("group", &["type", "project", "none"]),
            ("sort", &["updated", "created", "id"]),
            ("dir", &["desc", "asc"]),
            ("starred", if signed_in { &["1"] } else { &[] }),
        ],
    );
    let mut unknown = unknown;
    // `starred` names its one value exactly, as on Documents: present but
    // empty is refused too (JD-84 amendment 01, D-A03).
    if request.query("starred") == Some("") {
        unknown.push("starred: (empty)".to_owned());
    }
    // An admin token's session has no project set, so no `set` either.
    if !signed_in && let Some(set) = request.query("set") {
        unknown.push(format!("set: {set}"));
    }
    if unknown.is_empty() {
        return Ok(());
    }
    Err(filters::unknown_refusal(
        &filters::Refusing {
            address: "The Board's address",
            path: "/admin/board",
            reset: "Reset the Board's view",
            view: "board",
        },
        &unknown,
    ))
}

/// `GET /admin/board/preview/{id}`: the facts and the opening text of a
/// live document, with code and diagrams left out: nothing is drawn, and
/// nothing is sent to a diagram server. Under a project set, a document
/// outside it gets a line saying so, and a page shown under another set
/// the reload notice (JD-100 REQ-11, B8).
pub(crate) fn preview(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    if view::check(request, session)? == SetCheck::Changed {
        return Ok(view::changed());
    }
    let fetched = store.get(id, None).map_err(|e| WebError::from_store(&e))?;
    if !session.view.covers(&fetched.document.project) {
        return Ok(render(StatusCode::OK, &OutsidePreview));
    }
    let requests = store
        .approval_requests(&fetched.document.id)
        .map_err(|e| WebError::from_store(&e))?;
    let closed = &state.options.board.closed_statuses;
    let waiting =
        reasons::waiting(store, &fetched.document, closed).map_err(|e| WebError::from_store(&e))?;
    let attention = Reasons::of(attention_reason(&fetched.markdown), &requests, &waiting);
    let names = KeyNames::load(store, state.options.current_key_names)
        .map_err(|e| WebError::from_store(&e))?;
    let d = fetched.document;
    // The main file's key wrote the latest revision only when the main file
    // was written in it: a sub-file write leaves it as it was.
    let writer = crate::document::front_matter::parse(&fetched.markdown)
        .ok()
        .filter(|parsed| parsed.fields.get("revision").and_then(Value::as_u64) == Some(d.revision))
        .and_then(|parsed| {
            parsed
                .fields
                .get("updated_by_key")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let (_, body) = split_front_matter(&fetched.markdown);
    let updated_by = names.author(&d.updated_by, writer.as_deref());
    let (mut paragraphs, cut) = opening_text(body);
    if paragraphs.first().is_some_and(|p| p == &d.title) {
        paragraphs.remove(0);
    }
    let page = Preview {
        id: d.id,
        title: d.title,
        project: d.project,
        doc_type: d.doc_type,
        status: d.status,
        revision: d.revision,
        updated: d.updated,
        updated_by,
        attention,
        paragraphs,
        cut,
    };
    Ok(render(StatusCode::OK, &page))
}

/// The opening paragraphs of a Markdown body as plain text, at most
/// [`PREVIEW_CHARS`] characters, and whether it was cut. Headings and list
/// items are paragraphs of their own, without their marks; quotes and
/// callouts lose theirs; a fenced block is `[diagram]` (Mermaid, `PlantUML`)
/// or `[code]`; HTML comments are left out.
fn opening_text(body: &str) -> (Vec<String>, bool) {
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut fence: Option<&str> = None;
    let flush = |current: &mut String, paragraphs: &mut Vec<String>| {
        let text = current.trim();
        if !text.is_empty() {
            paragraphs.push(text.to_owned());
        }
        current.clear();
    };
    for line in without_html_comments(body).lines() {
        let trimmed = line.trim();
        if let Some(open) = fence {
            if trimmed.starts_with(open) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = ["```", "~~~"].into_iter().find(|f| trimmed.starts_with(f)) {
            flush(&mut current, &mut paragraphs);
            let lang = trimmed.trim_start_matches(['`', '~']).trim();
            let label = if matches!(lang, "mermaid" | "plantuml" | "puml") {
                "[diagram]"
            } else {
                "[code]"
            };
            paragraphs.push(label.to_owned());
            fence = Some(open);
            continue;
        }
        if trimmed.is_empty() {
            flush(&mut current, &mut paragraphs);
            continue;
        }
        let (own_line, text) = strip_marks(trimmed);
        if own_line {
            flush(&mut current, &mut paragraphs);
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(text);
        if own_line {
            flush(&mut current, &mut paragraphs);
        }
    }
    flush(&mut current, &mut paragraphs);
    let mut left = PREVIEW_CHARS;
    let mut kept = Vec::new();
    let mut cut = false;
    for paragraph in paragraphs {
        if left == 0 {
            cut = true;
            break;
        }
        let count = paragraph.chars().count();
        if count > left {
            kept.push(paragraph.chars().take(left).collect());
            cut = true;
            break;
        }
        left -= count;
        kept.push(paragraph);
    }
    (kept, cut)
}

/// A line without its heading, list, quote or callout marks, and whether
/// it stands on its own (a heading or a list item).
fn strip_marks(line: &str) -> (bool, &str) {
    if line.starts_with('#') {
        return (true, line.trim_start_matches('#').trim_start());
    }
    for mark in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(mark) {
            return (
                true,
                rest.strip_prefix("[ ] ")
                    .or_else(|| rest.strip_prefix("[x] "))
                    .unwrap_or(rest),
            );
        }
    }
    if let Some((number, rest)) = line.split_once(". ")
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        return (true, rest);
    }
    let text = line.trim_start_matches(['>', ' ']);
    let text = text
        .strip_prefix("[!")
        .and_then(|t| t.split_once(']'))
        .map_or(text, |(_, rest)| {
            rest.trim_start_matches(['-', '+']).trim_start()
        });
    (false, text)
}

/// `KEY-12` as (`KEY`, 12), so IDs sort by their number.
fn id_order(id: &str) -> (String, u64) {
    match id.rsplit_once('-') {
        Some((key, n)) => (key.to_owned(), n.parse().unwrap_or(0)),
        None => (id.to_owned(), 0),
    }
}

/// The projects, types and statuses a grid shows, and the closed statuses.
struct Chosen<'a> {
    projects: &'a [String],
    types: &'a [String],
    statuses: &'a [String],
    closed: &'a [String],
}

/// Which of `docs` the user `user` has starred, read in chunks well under
/// SQLite's limit on bound values.
fn starred_among(
    store: &Store,
    user: &str,
    docs: &[DocumentInfo],
) -> Result<HashSet<String>, WebError> {
    let ids: Vec<String> = docs.iter().map(|d| d.id.clone()).collect();
    let mut starred = HashSet::new();
    for chunk in ids.chunks(500) {
        starred.extend(
            store
                .marked_among(user, STARRED, chunk)
                .map_err(|e| WebError::from_store(&e))?,
        );
    }
    Ok(starred)
}

/// The stars `user` put on `found` and their live comment counts, read
/// only for the cards listed (JD-88 REQ-06, JD-138 D-11).
fn stars_and_comments(
    store: &Store,
    user: Option<&str>,
    found: &[DocumentInfo],
) -> Result<(HashSet<String>, HashMap<String, u64>), WebError> {
    let stars = match user {
        Some(user) => starred_among(store, user, found)?,
        None => HashSet::new(),
    };
    Ok((stars, super::comment_counts(store, found)?))
}

fn grid(
    store: &Store,
    chosen: &Chosen<'_>,
    user: Option<&str>,
    view: &View,
    names: &KeyNames,
) -> Result<BoardGrid, WebError> {
    let Chosen {
        projects,
        types,
        statuses,
        closed,
    } = *chosen;
    // The marker first: a write while the cards are read leaves the page
    // behind its marker, so the stream announces it (an extra refresh at
    // worst). Read last, it could name a revision the cards do not show.
    let marker = store
        .change_marker()
        .map_err(|e| WebError::from_store(&e))?
        .unwrap_or_default();
    let lit = attention(store, projects, closed)?;
    let building = building(store, projects, statuses)?;
    let mut found = Vec::new();
    for project in projects {
        let listing = store
            .list(&ListRequest {
                project: project.clone(),
                doc_type: None,
                status: None,
                sort: Sort::UpdatedDesc,
                start: 1,
                limit: MAX_LIST_LIMIT,
            })
            .map_err(|e| WebError::from_store(&e))?;
        found.extend(
            listing
                .items
                .into_iter()
                .filter(|d| statuses.contains(&d.status) && types.contains(&d.doc_type)),
        );
    }
    let (stars, comments) = stars_and_comments(store, user, &found)?;
    let mut cards = Vec::new();
    for d in found {
        // A closed card is never lit: the work is over.
        let reason = (!closed.contains(&d.status))
            .then(|| lit.get(&d.id).cloned())
            .flatten();
        if view.attention_only && reason.is_none() {
            continue;
        }
        let starred = stars.contains(&d.id);
        if view.starred_only && !starred {
            continue;
        }
        let built = building
            .get(&d.id)
            .filter(|build| build.shows_on(&d.status))
            .cloned();
        let count = comments.get(&d.id).copied().unwrap_or(0);
        cards.push(card(d, reason, built, starred, count, view.group, names));
    }
    sort_cards(&mut cards, view);
    let lit = cards.iter().filter(|c| c.attention.is_some()).count();
    let columns = statuses
        .iter()
        .map(|s| Column {
            status: s.clone(),
            count: cards.iter().filter(|c| &c.status == s).count(),
        })
        .collect();
    let keys: Vec<(String, String)> = match view.group {
        "project" => projects.iter().map(|p| (p.clone(), p.clone())).collect(),
        "none" => vec![("all".to_owned(), String::new())],
        _ => types.iter().map(|t| (t.clone(), t.clone())).collect(),
    };
    let mut rows: Vec<Row> = keys
        .into_iter()
        .filter(|(key, _)| cards.iter().any(|c| &c.row == key))
        .map(|(key, label)| Row {
            // Only a titled row has a toggle, so only it can fold.
            folded: view.group != "none" && view.collapsed.contains(&key),
            key,
            label,
            cells: statuses
                .iter()
                .map(|status| Cell {
                    status: status.clone(),
                    cards: Vec::new(),
                })
                .collect(),
        })
        .collect();
    for card in cards {
        let cell = rows
            .iter_mut()
            .find(|r| r.key == card.row)
            .and_then(|r| r.cells.iter_mut().find(|c| c.status == card.status));
        if let Some(cell) = cell {
            cell.cards.push(card);
        }
    }
    Ok(BoardGrid {
        marker,
        columns,
        rows,
        titled: view.group != "none",
        lit,
        empty_set: false,
    })
}

fn sort_cards(cards: &mut [Card], view: &View) {
    match view.sort {
        "created" => cards.sort_by(|a, b| {
            a.created
                .cmp(&b.created)
                .then_with(|| id_order(&a.id).cmp(&id_order(&b.id)))
        }),
        "id" => cards.sort_by_key(|c| id_order(&c.id)),
        _ => cards.sort_by(|a, b| {
            a.updated
                .cmp(&b.updated)
                .then_with(|| id_order(&a.id).cmp(&id_order(&b.id)))
        }),
    }
    if view.dir == "desc" {
        cards.reverse();
    }
}

fn card(
    d: DocumentInfo,
    attention: Option<Reasons>,
    building: Option<Building>,
    starred: bool,
    comments: u64,
    group: &str,
    names: &KeyNames,
) -> Card {
    let updated_by = names.last_writer(&d.id, &d.updated_by);
    let row = match group {
        "project" => d.project.clone(),
        "none" => "all".to_owned(),
        _ => d.doc_type.clone(),
    };
    Card {
        id: d.id,
        title: d.title,
        status: d.status,
        doc_type: d.doc_type,
        revision: d.revision,
        created: d.created,
        updated: d.updated,
        updated_by,
        attention,
        building,
        row,
        comments,
        starred,
    }
}

/// Live documents in `projects` matching one front matter condition, main
/// files only, with their front matter key `key` when it is a string.
fn matching(
    store: &Store,
    projects: &[String],
    doc_type: Option<&str>,
    key: &str,
    condition: Value,
) -> Result<Vec<String>, WebError> {
    let mut filters = Map::new();
    filters.insert(key.to_owned(), condition);
    matching_all(store, projects, doc_type, &filters)
}

/// [`matching`] with every condition of `filters`.
fn matching_all(
    store: &Store,
    projects: &[String],
    doc_type: Option<&str>,
    filters: &Map<String, Value>,
) -> Result<Vec<String>, WebError> {
    let files = matching_files(store, projects, doc_type, filters)?;
    Ok(files
        .into_iter()
        .filter(|hit| hit.file.is_none())
        .map(|hit| hit.document.id)
        .collect())
}

/// Every file of the live documents in `projects` that matches `filters`,
/// main files and others.
fn matching_files(
    store: &Store,
    projects: &[String],
    doc_type: Option<&str>,
    filters: &Map<String, Value>,
) -> Result<Vec<SearchHit>, WebError> {
    let mut hits = Vec::new();
    let mut start = 1;
    loop {
        let found = store
            .search(&SearchRequest {
                visible: None,
                projects: projects.to_vec(),
                doc_type: doc_type.map(str::to_owned),
                doc_types: Vec::new(),
                query: String::new(),
                filters: filters.clone(),
                start,
                limit: MAX_SEARCH_LIMIT,
                document_id: None,
            })
            .map_err(|e| WebError::from_store(&e))?;
        hits.extend(found.items);
        match found.next_start {
            Some(next) => start = next,
            None => return Ok(hits),
        }
    }
}

/// The live documents of `projects` that need attention, as the Board
/// lights them ([`attention`]), with a status not in `closed`. Oldest last
/// update first: the longest waiting (JD-88 AMD01-REQ-04). The Overview's panel
/// reads it.
/// The Board address that shows every document counted as needing
/// attention in `project` (or in every project shown): Only needing
/// attention, with every status not in `closed`, so a parked document's
/// card is there too (JD-128 AMD01-REQ-12); the Board's own default is
/// the active statuses.
pub(crate) fn attention_href(store: &Store, closed: &[String], project: Option<&str>) -> String {
    // Each name encoded, the list joined with plain commas, as the Board's
    // own addresses write it.
    let counted: Vec<String> = store
        .settings()
        .statuses
        .iter()
        .filter(|s| !closed.contains(s))
        .map(|s| form_urlencoded::byte_serialize(s.as_bytes()).collect())
        .collect();
    let base = super::link("/admin/board", &[("project", project)]);
    let join = if base.contains('?') { '&' } else { '?' };
    format!("{base}{join}status={}&attention=1", counted.join(","))
}

pub(crate) fn needing_attention(
    store: &Store,
    projects: &[String],
    closed: &[String],
) -> Result<Vec<(DocumentInfo, Reasons)>, WebError> {
    let mut lit = Vec::new();
    for (id, reason) in attention(store, projects, closed)? {
        let Ok(info) = store.document_info(&id) else {
            continue;
        };
        if !closed.contains(&info.status) {
            lit.push((info, reason));
        }
    }
    lit.sort_by(|(a, _), (b, _)| a.updated.cmp(&b.updated).then_with(|| a.id.cmp(&b.id)));
    Ok(lit)
}

/// Documents whose main file has a non-empty `attention` text, or any file
/// of which asks for an approval (JD-173 REQ-01) or has questions that wait
/// (JD-179 D-15), with why. Questions wait only in a document whose status
/// is not in `closed`; the caller leaves the other reasons of those out.
fn attention(
    store: &Store,
    projects: &[String],
    closed: &[String],
) -> Result<HashMap<String, Reasons>, WebError> {
    // No projects is none, never every project (a search with no project
    // searches them all).
    if projects.is_empty() {
        return Ok(HashMap::new());
    }
    // Each document's flag, requests and questions that wait.
    let mut found: HashMap<String, (Option<String>, Vec<ApprovalRequested>, Waiting)> =
        HashMap::new();
    for id in matching(store, projects, None, "attention", json!({"exists": true}))? {
        let Ok(fetched) = store.get(&id, None) else {
            continue;
        };
        found.entry(id).or_default().0 = attention_reason(&fetched.markdown);
    }
    let mut asks = Map::new();
    asks.insert("approval_requested".to_owned(), json!({"exists": true}));
    // Once a document, however many of its files ask.
    let asking: HashSet<String> = matching_files(store, projects, None, &asks)?
        .into_iter()
        .map(|hit| hit.document.id)
        .collect();
    for id in asking {
        let Ok(requests) = store.approval_requests(&id) else {
            continue;
        };
        found.entry(id).or_default().1 = requests;
    }
    let waiting = store
        .documents_waiting(projects, closed)
        .map_err(|e| WebError::from_store(&e))?;
    for (id, waiting) in waiting {
        found.entry(id).or_default().2 = waiting;
    }
    Ok(found
        .into_iter()
        .filter_map(|(id, (flag, requests, waiting))| {
            Some((id, Reasons::of(flag, &requests, &waiting)?))
        })
        .collect())
}

/// A plan's build, as its builder records it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Building {
    /// `implementation_status`: one of [`BUILDING_STATES`] or
    /// [`BUILT_STATES`].
    state: String,
    /// `current_step` when it is a string, cut to [`STEP_CHARS`].
    step: Option<String>,
    /// The main file's `amendment`, the amendment being or last built
    /// (JD-128 D-20).
    amendment: Option<u64>,
}

/// The `implementation_status` values of a plan whose build has finished:
/// marked 🏗️ built while the plan is in `review` (JD-128 D-16).
const BUILT_STATES: [&str; 2] = ["completed", "in-review"];

/// The `implementation_status` values of a plan being built: building its
/// steps, stopped on a blocker, paused for the user, or building an
/// amendment's steps.
const BUILDING_STATES: [&str; 4] = ["in-progress", "blocked", "waiting-for-user", "fixing"];

impl Building {
    /// Whether the build is over: the built mark, not the building one.
    fn built(&self) -> bool {
        BUILT_STATES.contains(&self.state.as_str())
    }

    /// Whether a card in `status` shows the mark: see [`shows_on`].
    fn shows_on(&self, status: &str) -> bool {
        shows_on(&self.state, status)
    }

    /// The amendment as the marks write it, two digits: `01`.
    fn amendment_text(&self) -> Option<String> {
        self.amendment.map(|n| format!("{n:02}"))
    }

    /// How the building mark names a state other than plain building;
    /// fixing names its amendment, `fixing (02)`.
    fn phrase(&self) -> Option<String> {
        match self.state.as_str() {
            "blocked" => Some("blocked".to_owned()),
            "waiting-for-user" => Some("waiting for you".to_owned()),
            "fixing" => Some(match self.amendment_text() {
                Some(n) => format!("fixing ({n})"),
                None => "fixing".to_owned(),
            }),
            _ => None,
        }
    }

    /// The built mark's accessible name and title.
    fn built_label(&self) -> String {
        match self.amendment_text() {
            Some(n) => format!("Built, after amendment {n}"),
            None => "Built".to_owned(),
        }
    }

    /// The built mark's text beside 🏗️: `built`, or `built (01)`.
    fn built_text(&self) -> String {
        match self.amendment_text() {
            Some(n) => format!("built ({n})"),
            None => "built".to_owned(),
        }
    }
}

/// Whether a plan in `status` whose `implementation_status` is `state`
/// shows a mark: the built mark in `review`; the building mark while
/// `approved` or, as the 0.7.1 builder sets it, `in-progress`.
fn shows_on(state: &str, status: &str) -> bool {
    if BUILT_STATES.contains(&state) {
        status == "review"
    } else {
        matches!(status, "approved" | "in-progress")
    }
}

/// The searches [`building`] makes for a Board showing `statuses`: each
/// `implementation_status` value with the statuses among them whose cards
/// can show its mark. A state no shown status can mark is not searched, so
/// a finished plan (`done`, built) is never read (JD-128 AMD01-REQ-11).
fn building_searches(statuses: &[String]) -> Vec<(&'static str, Vec<String>)> {
    BUILDING_STATES
        .iter()
        .chain(&BUILT_STATES)
        .filter_map(|state| {
            let shown: Vec<String> = statuses
                .iter()
                .filter(|status| shows_on(state, status))
                .cloned()
                .collect();
            (!shown.is_empty()).then_some((*state, shown))
        })
        .collect()
}

/// The longest `current_step` a card shows, in characters.
const STEP_CHARS: usize = 24;

/// Plans whose builder has started, with their state, current step and
/// amendment: one search per state, of the plans in a shown status whose
/// card can carry its mark ([`building_searches`]).
fn building(
    store: &Store,
    projects: &[String],
    statuses: &[String],
) -> Result<HashMap<String, Building>, WebError> {
    if projects.is_empty() {
        return Ok(HashMap::new());
    }
    let mut found = HashMap::new();
    // Without a `plans` type there is nothing to mark, and the search
    // would refuse the unknown type.
    if !store.settings().types.iter().any(|t| t == "plans") {
        return Ok(found);
    }
    for (state, shown) in building_searches(statuses) {
        let mut filters = Map::new();
        filters.insert("implementation_status".to_owned(), json!(state));
        filters.insert("status".to_owned(), json!({ "in": shown }));
        for id in matching_all(store, projects, Some("plans"), &filters)? {
            let front = store
                .get(&id, None)
                .ok()
                .and_then(|fetched| split_front_matter(&fetched.markdown).0);
            let step = front.as_ref().and_then(|front| {
                let step = front.get("current_step")?.as_str()?.trim().to_owned();
                (!step.is_empty()).then(|| step.chars().take(STEP_CHARS).collect())
            });
            let amendment = front
                .as_ref()
                .and_then(|front| front.get("amendment")?.as_u64());
            found.insert(
                id,
                Building {
                    state: state.to_owned(),
                    step,
                    amendment,
                },
            );
        }
    }
    Ok(found)
}

/// The front matter of a file and its body.
fn split_front_matter(markdown: &str) -> (Option<Value>, &str) {
    let Some(rest) = markdown.strip_prefix("---\n") else {
        return (None, markdown);
    };
    let Some(end) = rest.find("\n---\n") else {
        return (None, markdown);
    };
    (serde_saphyr::from_str(&rest[..end]).ok(), &rest[end + 5..])
}

/// The `attention` value of a file when it is a non-empty string, cut to
/// the Board's length.
fn attention_reason(markdown: &str) -> Option<String> {
    let (front, _) = split_front_matter(markdown);
    let front = front?;
    let text = cut(front.get("attention")?.as_str()?);
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_sort_by_project_key_then_number() {
        let mut ids = vec!["JD-10", "AB-3", "JD-2", "JD-1"];
        ids.sort_by_key(|id| id_order(id));
        assert_eq!(ids, ["AB-3", "JD-1", "JD-2", "JD-10"]);
    }

    #[test]
    fn opening_text_keeps_prose_and_marks_code_and_diagrams() {
        let body = "# Title\n\nOne\ntwo.\n\n1. first\n2. second\n- [ ] task\n\n~~~puml\nx\n~~~\n";
        let (text, cut) = opening_text(body);
        assert_eq!(
            text,
            ["Title", "One two.", "first", "second", "task", "[diagram]"]
        );
        assert!(!cut);
        // HTML comments are hidden, as on the document's page.
        let body =
            "<!-- hidden -->\n# Title\n\n<!--\nhidden\n\nhidden\n-->\nOne <!-- hidden -->two.";
        assert_eq!(opening_text(body).0, ["Title", "One two."]);
        let body = "# Title\n\nOne <!-- hidden\n\n```\nhidden\n\n--> two.\n\nThree.";
        assert_eq!(opening_text(body).0, ["Title", "One  two.", "Three."]);
        let (text, cut) = opening_text(&"a".repeat(PREVIEW_CHARS + 5));
        assert_eq!(text[0].chars().count(), PREVIEW_CHARS);
        assert!(cut);
    }

    /// AMD01-REQ-11 (JD-129 MED-08): the build-mark searches name only
    /// the shown statuses a mark can show on, so the default Board never
    /// reads a `done` plan, built or not, and reads built plans only in
    /// `review`.
    #[test]
    fn the_build_mark_searches_only_the_statuses_that_can_show_it() {
        let list = |names: &[&str]| names.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let default = list(&["draft", "review", "approved", "in-progress"]);
        let searched = building_searches(&default);
        let building = list(&["approved", "in-progress"]);
        let review = list(&["review"]);
        assert_eq!(
            searched,
            [
                ("in-progress", building.clone()),
                ("blocked", building.clone()),
                ("waiting-for-user", building.clone()),
                ("fixing", building),
                ("completed", review.clone()),
                ("in-review", review),
            ]
        );
        assert!(
            searched
                .iter()
                .all(|(_, statuses)| !statuses.iter().any(|s| s == "done")),
            "{searched:?}"
        );
        // A Board of finished work makes no search at all.
        assert_eq!(
            building_searches(&list(&["done", "rejected", "parked"])),
            []
        );
        // Only `review` shown: only the built states are looked up.
        let only_review = building_searches(&list(&["review"]));
        assert_eq!(
            only_review
                .iter()
                .map(|(state, _)| *state)
                .collect::<Vec<_>>(),
            ["completed", "in-review"]
        );
    }

    #[test]
    fn only_a_non_empty_attention_string_lights_a_card() {
        let file = |front: &str| format!("---\nid: JD-1\n{front}\n---\n# Body\n");
        assert_eq!(
            attention_reason(&file("attention: Decide")),
            Some("Decide".to_owned())
        );
        assert_eq!(attention_reason(&file("attention: \"  \"")), None);
        assert_eq!(attention_reason(&file("attention: false")), None);
        assert_eq!(attention_reason(&file("other: 1")), None);
        let long = "x".repeat(100);
        assert_eq!(
            attention_reason(&file(&format!("attention: {long}"))).map(|r| r.chars().count()),
            Some(crate::web::reasons::REASON_CHARS)
        );
        assert_eq!(attention_reason("no front matter"), None);
    }
}
