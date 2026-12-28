//! The Search page: `Store::search` over every project or those chosen,
//! with the filter parts (JD-100 REQ-14): several projects, types and
//! statuses, in the comma form. The request is built as `joedocs search`
//! builds it (`browse::SearchSpec::from_args`), so each `key=value` filter
//! and the JSON filters merge and fail as on the command line; the
//! statuses join them as the `status` condition. An htmx request for part of the page gets only
//! the results region. A query that is exactly a live document's ID opens
//! that document (the top bar's search); typed into the live search, the
//! document is listed first instead. A query that is one quick link, such as
//! `((JD-137/AMD01))`, opens what it names from the top bar in the same way;
//! on the page it is listed first, then what links to it (JD-164 D-14).
//! Filters in the text, such as `type:plans`, narrow the search beside the
//! page's own, which do not move; the page says what they did. While one is
//! typed, a value that does not exist is a hint, not a refusal (JD-168 D-16).

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::super::assets::{self, Urls};
use super::super::markdown::{QuickDocument, Resolver as _};
use super::super::quick_links::{QuickLinks, id_at};
use super::super::{NothingAsked, Session, WebError, WebRequest, redirect, render};
use super::document::{StoreResolver, href};
use super::documents::number;
use super::filters::{self, Group};
use super::text_filters::{self, Controls};
use super::view::{self, SessionView, SetCheck};
use super::{Chrome, Section};
use crate::browse::{self, SearchSpec};
use crate::cli::{DEFAULT_SEARCH_LIMIT, SearchArgs};
use crate::document::DocumentId;
use crate::document::links::{QuickLink, QuickTarget, typed_quick_link_at};
use crate::search::Query;
use crate::store::{DocumentInfo, Error, SearchHit, Settings, Store, Suggestion, TextFilters};

/// One hit as the page shows it.
pub(crate) struct Hit {
    pub(crate) href: String,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) file: Option<String>,
    pub(crate) project: String,
    pub(crate) doc_type: String,
    pub(crate) status: String,
    pub(crate) updated: String,
    /// The snippet in pieces, each marked as a match or not; the template
    /// escapes every piece.
    pub(crate) snippet: Vec<(bool, String)>,
}

/// What a quick link that is the whole query names, listed first.
struct LinkRow {
    href: String,
    /// The document's title, with the heading named; outside the reader's
    /// project set the link as its writer typed it (JD-164 D-21).
    title: String,
    /// Why the heading cannot open: the link then opens the document or
    /// file.
    missing: Option<String>,
    /// What else to show, for a document in the reader's project set.
    inside: Option<LinkDetails>,
}

/// The rest of a [`LinkRow`].
struct LinkDetails {
    /// `JD-137`, `JD-137 r61` or `JD-137-4`.
    at: String,
    file: Option<String>,
    document: DocumentInfo,
}

/// The results region, also sent alone to htmx.
#[derive(Template)]
#[template(path = "search_results.html")]
struct Results {
    /// The live document whose ID the query is, listed first.
    id_match: Option<Hit>,
    /// The ID the query is, or that its quick link names, of an archived
    /// document.
    archived: Option<String>,
    /// Whether the query is one quick link, so the hits are what links to
    /// it.
    links_to: bool,
    /// What that quick link names.
    link: Option<Box<LinkRow>>,
    /// Why the query's first quick link names nothing.
    no_link: Option<String>,
    /// Whether anything was asked for.
    searched: bool,
    /// The active project set has no projects: nothing is found, and the
    /// results say why.
    empty_set: bool,
    /// What the filters in the text ask for, above the results.
    from_text: Option<String>,
    /// The values a filter at the end of the text may have, above the
    /// results, while it has none.
    values: Option<String>,
    /// In place of the results, while a filter in the text is typed: why it
    /// cannot be searched yet.
    hint: Option<String>,
    /// Why the filters leave nothing to find.
    reason: Option<String>,
    error: Option<String>,
    hits: Vec<Hit>,
    total: u64,
    start: u64,
    shown_to: u64,
    previous: Option<String>,
    next: Option<String>,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    query: &'a str,
    projects: Group,
    types: Group,
    statuses: Group,
    /// The `key=value` filters, one input each, then an empty one.
    filter_values: Vec<&'a str>,
    filters_json: &'a str,
    /// How many filters are in force, for the bar's count.
    active: usize,
    results: Results,
}

/// What the page asks for, from its query.
struct Asked<'a> {
    query: &'a str,
    /// The projects, types and statuses named (none, or all: every one).
    projects: Vec<String>,
    types: Vec<String>,
    statuses: Vec<String>,
    filter: Vec<&'a str>,
    filters: &'a str,
    /// The page's project set token, kept by every link the results build
    /// (JD-100 REQ-09); `None` for an admin token's session.
    set: Option<String>,
}

impl<'a> Asked<'a> {
    fn from(request: &'a WebRequest, projects: &[String], settings: &Settings) -> Self {
        let text = |key| request.query(key).unwrap_or("").trim();
        Self {
            query: text("q"),
            projects: filters::named(request, "project", projects),
            types: filters::named(request, "type", &settings.types),
            statuses: filters::named(request, "status", &settings.statuses),
            filter: request
                .query_all("filter")
                .into_iter()
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .collect(),
            filters: text("filters"),
            set: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.query.is_empty()
            && self.filters.is_empty()
            && self.filter.is_empty()
            && self.projects.is_empty()
            && self.types.is_empty()
            && self.statuses.is_empty()
    }

    /// How many filters are in force: each list, and each front matter
    /// filter (the chips).
    fn active(&self) -> usize {
        [&self.projects, &self.types, &self.statuses]
            .iter()
            .filter(|l| !l.is_empty())
            .count()
            + self.filter.len()
            + usize::from(!self.filters.is_empty())
    }

    /// This search from `start`, as a link. Several projects, types or
    /// statuses are one comma-separated key, each value encoded (the
    /// Board's address rule).
    fn url(&self, start: u64, limit: u64) -> String {
        let pair = |key: &str, value: &str| {
            form_urlencoded::Serializer::new(String::new())
                .append_pair(key, value)
                .finish()
        };
        let mut pairs = Vec::new();
        if !self.query.is_empty() {
            pairs.push(pair("q", self.query));
        }
        for (key, values) in [
            ("project", &self.projects),
            ("type", &self.types),
            ("status", &self.statuses),
        ] {
            if !values.is_empty() {
                let list: Vec<String> = values
                    .iter()
                    .map(|v| form_urlencoded::byte_serialize(v.as_bytes()).collect())
                    .collect();
                pairs.push(format!("{key}={}", list.join(",")));
            }
        }
        for filter in &self.filter {
            pairs.push(pair("filter", filter));
        }
        if !self.filters.is_empty() {
            pairs.push(pair("filters", self.filters));
        }
        // With the query alone, a quick link would open what it names.
        if start != 1 || whole_link(self.query).is_some() {
            pairs.push(format!("start={start}"));
        }
        if limit != DEFAULT_SEARCH_LIMIT {
            pairs.push(format!("limit={limit}"));
        }
        if let Some(set) = &self.set {
            pairs.push(pair("set", set));
        }
        format!("/admin/search?{}", pairs.join("&"))
    }

    /// The `joedocs search` arguments for this search, but its projects,
    /// types and statuses, which [`browse::search_results_in`] takes as
    /// lists.
    fn args(&self, start: u64, limit: u64) -> SearchArgs {
        let some = |v: &str| (!v.is_empty()).then(|| v.to_owned());
        SearchArgs {
            query: some(self.query).into_iter().collect(),
            project: None,
            doc_type: None,
            status: None,
            filter: self.filter.iter().map(|f| (*f).to_owned()).collect(),
            filters: some(self.filters),
            document: None,
            start,
            limit,
            json: false,
        }
    }
}

/// `GET /admin/search`.
pub(crate) fn page(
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
    let settings = store.settings();
    let projects = super::view::projects(store, session)?;
    // A project outside the set gets the neutral page (REQ-10).
    if let Some(page) = view::outside(request, session, &projects, Section::Search) {
        return Ok(if fragment { view::changed() } else { page });
    }
    let project_names: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
    check_address(
        request,
        &project_names,
        settings,
        session.admin.user().is_some(),
    )?;
    // From here the page searches only the session's projects (REQ-15);
    // the exact-ID path below does not look at them (JD-97 answer 23).
    let visible = project_names;
    let projects = session.view.scope(projects);
    let project_names: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
    let empty_set = session.view.active().is_some() && projects.is_empty();
    let mut asked = Asked::from(request, &project_names, settings);
    asked.set = view::page_token(session);
    let named = named_document(store, &session.view, asked.query);
    if let Named::Live(document) = &named
        && !fragment
    {
        return Ok(redirect(&format!("/admin/documents/{}", document.id)));
    }
    let link = whole_link(asked.query);
    // The top bar sends the query alone. The Search page's own addresses
    // hold more: they list what links to it, also when reloaded.
    if let Some((link, _)) = &link
        && !fragment
        && request.has_only("q")
        && let Ok(address) =
            QuickLinks::new(&StoreResolver::new(store, None, None, &session.view)).address(link)
    {
        return Ok(redirect(&address));
    }
    let text = store.text_filters(asked.query, &visible, &project_names);
    let hint = text.as_ref().err().and_then(|e| hint(asked.query, e));
    let found = text.map_err(|e| WebError::from_store(&e)).and_then(|text| {
        let start = number(request, "start", 1)?;
        let limit = number(request, "limit", DEFAULT_SEARCH_LIMIT)?;
        run(store, &asked, &text, &project_names, visible, start, limit)
    });
    let (status, mut results, refused) = match (found, &named) {
        (Ok(results), _) => (StatusCode::OK, results, None),
        // The document is the answer; words the index cannot take do not
        // spoil it.
        (Err(_), Named::Live(_)) => (StatusCode::OK, Results::idle(), None),
        // Typed, not yet a refusal; its address opened is one.
        (Err(_), _) if fragment && hint.is_some() => (
            StatusCode::OK,
            Results {
                searched: true,
                hint,
                ..Results::idle()
            },
            None,
        ),
        (Err(refused), _) => (
            refused.status,
            refusal(refused.message.clone()),
            Some(refused),
        ),
    };
    match named {
        Named::Live(document) => {
            results
                .hits
                .retain(|h| h.id != document.id || h.file.is_some());
            results.id_match = Some(listed(*document));
        }
        Named::Archived(id) => results.archived = Some(id),
        Named::Nothing => name_link(store, &session.view, asked.query, link, &mut results),
    }
    results.empty_set = empty_set;
    results.values = store.values_to_type(asked.query, &project_names);
    if results.hint.is_some() {
        let mut typed = render(status, &results);
        typed.extensions_mut().insert(NothingAsked);
        return Ok(typed);
    }
    if fragment {
        return answer(refused, render(status, &results));
    }
    let page = SearchPage {
        title: "Search",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, Section::Search, asked.query),
        query: asked.query,
        projects: filters::group(&projects, &project_names, &asked.projects, true),
        // Only projects have titles: a type or status named like a project
        // keeps its own name.
        types: filters::group(&[], &settings.types, &asked.types, false),
        statuses: filters::group(&[], &settings.statuses, &asked.statuses, false),
        filter_values: asked.filter.iter().copied().chain([""]).collect(),
        filters_json: asked.filters,
        active: asked.active(),
        results,
    };
    answer(refused, render(status, &page))
}

/// One suggested document, as the list shows it.
struct SuggestRow {
    /// The option's element ID, for `aria-activedescendant`.
    option: String,
    href: String,
    id: String,
    /// The ID in pieces, the part an ID query starts marked.
    id_marked: Vec<(bool, String)>,
    /// The title in pieces, the typed words' beginnings marked.
    title: Vec<(bool, String)>,
    /// The sub-file, for a file of a multi-file document, marked likewise.
    file: Option<Vec<(bool, String)>>,
    project: String,
    doc_type: String,
    close: bool,
    /// For a text row, the snippet in pieces, its matches marked.
    snippet: Vec<(bool, String)>,
}

/// The suggestion list (JD-112 REQ-06): a listbox of the title rows, the
/// text rows or, for filters alone, the newest documents, and the full
/// search.
#[derive(Template)]
#[template(path = "suggest.html")]
struct SuggestList<'a> {
    /// The query as shown, trimmed.
    query: &'a str,
    titles: Vec<SuggestRow>,
    texts: Vec<SuggestRow>,
    newest: Vec<SuggestRow>,
    /// A filter is still being typed: the list does not say that nothing
    /// matches (JD-168 D-17).
    unfinished: bool,
    /// The Search page for the query, the list's last option.
    search: String,
    /// Whether the query is one quick link: that page then lists what
    /// links to it.
    links_to: bool,
}

/// `GET /admin/search/suggest?q=&set=`: the top bar's suggestions for `q`,
/// from the projects the Search page searches for this session (JD-112
/// D-06): every project, or the active project set's. A page shown under
/// another set, or before its set changed, gets the reload notice instead
/// (JD-112 AMD01-D-05). A request that succeeds is not audited.
pub(crate) fn suggest(
    store: &Store,
    request: &WebRequest,
    session: &Session,
) -> Result<Response, WebError> {
    if view::check(request, session)? == SetCheck::Changed {
        return Ok(view::changed());
    }
    let query = request.query("q").unwrap_or_default();
    let typed_id = DocumentId::from_typed(query);
    let projects = super::view::projects(store, session)?;
    let visible: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
    let names: Vec<String> = session
        .view
        .scope(projects)
        .into_iter()
        .map(|p| p.name)
        .collect();
    let found = store
        .suggest(&names, Some(&visible), query)
        .map_err(|e| WebError::from_store(&e))?;
    let words = Query::parse(query)
        .ok()
        .flatten()
        .map(|q| q.wanted_words())
        .unwrap_or_default();
    let mut count = 0;
    let mut row = |found: Suggestion| {
        count += 1;
        let document = found.document;
        let text = found.snippet.is_some();
        let marks: &[String] = if text { &[] } else { &words };
        SuggestRow {
            option: format!("suggest-{count}"),
            href: href(&document.id, found.file.as_deref(), None, false),
            title: marked(&document.title, marks),
            file: found.file.as_deref().map(|f| marked(f, marks)),
            id_marked: marked_id(&document.id, typed_id.as_ref()),
            id: document.id,
            project: document.project,
            doc_type: document.doc_type,
            close: found.close,
            snippet: found.snippet.as_deref().map(pieces).unwrap_or_default(),
        }
    };
    let mut titles: Vec<SuggestRow> = found.titles.into_iter().map(&mut row).collect();
    let texts = found.texts.into_iter().map(&mut row).collect();
    let newest = found.newest.into_iter().map(&mut row).collect();
    let link = whole_link(query);
    let mut search = form_urlencoded::Serializer::new(String::new());
    search.append_pair("q", query);
    if link.is_some() {
        // With the query alone, the page would open what the link names.
        search.append_pair("start", "1");
    }
    let search = format!("/admin/search?{}", search.finish());
    let links_to = link.is_some();
    // Only documents in the project set are suggested, as for an ID.
    if let Some((link, written)) = link
        && let LinkTo::Row(row) = link_to(store, &session.view, &link, &written)
        && let Some(suggested) = suggested(*row)
    {
        titles.insert(0, suggested);
    }
    Ok(render(
        StatusCode::OK,
        &SuggestList {
            query: query.trim(),
            titles,
            texts,
            newest,
            unfinished: found.unfinished,
            search,
            links_to,
        },
    ))
}

/// What a quick link names, as the first suggestion; `None` outside the
/// reader's project set.
fn suggested(row: LinkRow) -> Option<SuggestRow> {
    let details = row.inside?;
    Some(SuggestRow {
        option: "suggest-link".to_owned(),
        href: row.href,
        id: details.document.id,
        id_marked: vec![(true, details.at)],
        title: vec![(false, row.title)],
        file: details.file.map(|file| vec![(false, file)]),
        project: details.document.project,
        doc_type: details.document.doc_type,
        close: false,
        snippet: Vec::new(),
    })
}

/// `text` in pieces, each word's beginning that is one of `words` (in
/// lower case) marked: `(true, text)`, the longest that fits.
fn marked(text: &str, words: &[String]) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut push = |marked: bool, piece: &str| {
        if piece.is_empty() {
            return;
        }
        match out.last_mut() {
            Some((m, last)) if *m == marked => last.push_str(piece),
            _ => out.push((marked, piece.to_owned())),
        }
    };
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest.find(char::is_alphanumeric).unwrap_or(rest.len());
        push(false, &rest[..start]);
        rest = &rest[start..];
        let end = rest
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(rest.len());
        let word = &rest[..end];
        let lower = word.to_lowercase();
        let length = words
            .iter()
            .filter(|w| lower.starts_with(w.as_str()))
            .map(|w| w.chars().count())
            .max()
            .unwrap_or(0);
        // A word whose lower case changes its length is marked whole.
        let cut = if lower.chars().count() == word.chars().count() {
            word.char_indices()
                .nth(length)
                .map_or(word.len(), |(i, _)| i)
        } else if length > 0 {
            word.len()
        } else {
            0
        };
        push(true, &word[..cut]);
        push(false, &word[cut..]);
        rest = &rest[end..];
    }
    out
}

/// `id` in pieces, the part `typed` starts marked (JD-112 AMD01-REQ-09):
/// all of `JD-12` for `jd-12`, and `JD-1` of `JD-12` for `JD-1`.
fn marked_id(id: &str, typed: Option<&DocumentId>) -> Vec<(bool, String)> {
    let prefix = typed.map(ToString::to_string).unwrap_or_default();
    match id.strip_prefix(prefix.as_str()) {
        Some(rest) if !prefix.is_empty() => [(true, prefix), (false, rest.to_owned())]
            .into_iter()
            .filter(|(_, piece)| !piece.is_empty())
            .collect(),
        _ => vec![(false, id.to_owned())],
    }
}

/// `response`, or for a refused search the refusal with `response` as its
/// page, so the request is audited with the refusal's code.
fn answer(refused: Option<WebError>, response: Response) -> Result<Response, WebError> {
    match refused {
        Some(refused) => Err(refused.with_page(response)),
        None => Ok(response),
    }
}

/// Refuses an address naming a project, type or status that does not
/// exist, as Documents does (JD-100 REQ-14), or for an admin token's
/// session, which has no project set, any `set`.
fn check_address(
    request: &WebRequest,
    names: &[String],
    settings: &Settings,
    signed_in: bool,
) -> Result<(), WebError> {
    let mut unknown = filters::unknown_values(
        request,
        &[
            ("project", names),
            ("type", &settings.types),
            ("status", &settings.statuses),
        ],
        &[],
    );
    if !signed_in && let Some(set) = request.query("set") {
        unknown.push(format!("set: {set}"));
    }
    if unknown.is_empty() {
        return Ok(());
    }
    Err(filters::unknown_refusal(
        &filters::Refusing {
            address: "The Search page's address",
            path: "/admin/search",
            reset: "Start a new search",
            view: "search",
        },
        &unknown,
    ))
}

/// What to show while `query`, refused with `error`, is typed: the refusal
/// when it is for a filter, `None` for any other.
fn hint(query: &str, error: &Error) -> Option<String> {
    let Error::Invalid { message, .. } = error else {
        return None;
    };
    // A query that can be read was refused for a filter's value.
    if Query::parse(query).is_err() && !Query::is_unfinished(query) {
        return None;
    }
    let mut letters = message.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// Runs the search over the projects named, or every one of `names`, or
/// says why it cannot. `text` is what the filters in the text ask for.
fn run(
    store: &Store,
    asked: &Asked<'_>,
    text: &TextFilters,
    names: &[String],
    visible: Vec<String>,
    start: u64,
    limit: u64,
) -> Result<Results, WebError> {
    if asked.is_empty() {
        return Ok(Results::idle());
    }
    let controls = Controls {
        projects: &asked.projects,
        types: &asked.types,
        statuses: &asked.statuses,
    };
    let reason = text_filters::reason(text, &controls, names);
    let in_view = if asked.projects.is_empty() {
        names.to_vec()
    } else {
        asked.projects.clone()
    };
    // No projects in view finds nothing, never every project.
    if in_view.is_empty() {
        return Ok(Results {
            searched: true,
            ..Results::idle()
        });
    }
    let found = SearchSpec::from_args(&asked.args(start, limit)).and_then(|spec| {
        browse::search_results_in(
            store,
            &spec,
            in_view,
            asked.types.clone(),
            &asked.statuses,
            visible,
        )
    });
    let results = match found {
        Ok(results) => results,
        Err(error) => return Err(WebError::from_crate(&error)),
    };
    let shown = results.items.len() as u64;
    Ok(Results {
        searched: true,
        error: None,
        total: results.total,
        start,
        shown_to: start + shown - u64::from(shown > 0),
        previous: (start > 1).then(|| asked.url(start.saturating_sub(limit).max(1), limit)),
        next: results.next_start.map(|next| asked.url(next, limit)),
        from_text: text_filters::line(text),
        reason: reason.filter(|_| shown == 0),
        hits: results.items.into_iter().map(hit).collect(),
        ..Results::idle()
    })
}

impl Results {
    /// Before anything is asked: the region invites a search.
    fn idle() -> Self {
        Self {
            id_match: None,
            archived: None,
            links_to: false,
            link: None,
            no_link: None,
            searched: false,
            empty_set: false,
            from_text: None,
            values: None,
            hint: None,
            reason: None,
            error: None,
            hits: Vec::new(),
            total: 0,
            start: 1,
            shown_to: 0,
            previous: None,
            next: None,
        }
    }
}

/// Results that show `message` instead of hits.
fn refusal(message: String) -> Results {
    Results {
        searched: true,
        error: Some(message),
        ..Results::idle()
    }
}

/// What a query that may be a document ID names.
enum Named {
    Live(Box<DocumentInfo>),
    Archived(String),
    Nothing,
}

/// The document `query` is the ID of, if it is one the person may see:
/// one in a hidden project is nothing (JD-148 REQ-03), so the query is
/// searched as text.
fn named_document(store: &Store, view: &SessionView, query: &str) -> Named {
    let Some(id) = DocumentId::from_typed(query) else {
        return Named::Nothing;
    };
    let id = id.to_string();
    match store.document_project(&id) {
        Ok(Some(project)) if view.sees(&project) => {}
        _ => return Named::Nothing,
    }
    match store.get(&id, None) {
        Ok(fetched) => Named::Live(Box::new(fetched.document)),
        Err(Error::Archived(id)) => Named::Archived(id),
        Err(_) => Named::Nothing,
    }
}

/// The quick link that is all of `query`, with the text a document would
/// hold for it: the key, and an approval's `A`, in upper case.
fn whole_link(query: &str) -> Option<(QuickLink, String)> {
    let query = query.trim();
    let (link, len) = typed_quick_link_at(query)?;
    (len == query.len()).then(|| {
        let written = match link.target {
            QuickTarget::Approval(_) => format!("(({}))", id_at(&link)),
            _ => format!("(({}{}", link.id, &query[2 + link.id.len()..]),
        };
        (link, written)
    })
}

/// What a quick link in the query names.
enum LinkTo {
    Row(Box<LinkRow>),
    /// A document that is archived.
    Archived(String),
    /// Nothing, and why.
    Nothing(String),
}

/// What `link`, written as `written`, names for a reader of `view`: a
/// document hidden from them is no document, and of one outside their
/// project set only what was written is shown.
fn link_to(store: &Store, view: &SessionView, link: &QuickLink, written: &str) -> LinkTo {
    let resolver = StoreResolver::new(store, None, None, view);
    let shown = match QuickLinks::new(&resolver).show(link, written) {
        Ok(shown) => shown,
        Err(_) if matches!(resolver.quick_document(&link.id), QuickDocument::Archived) => {
            return LinkTo::Archived(link.id.clone());
        }
        Err(reason) => return LinkTo::Nothing(reason),
    };
    let document = shown
        .inside
        .then(|| store.document_info(&link.id).ok())
        .flatten();
    LinkTo::Row(Box::new(match document {
        Some(document) => LinkRow {
            href: shown.href,
            title: match &shown.heading {
                Some(heading) => format!("{} › {heading}", document.title),
                None => document.title.clone(),
            },
            missing: shown.missing,
            inside: Some(LinkDetails {
                at: id_at(link),
                file: shown.file,
                document,
            }),
        },
        None => LinkRow {
            href: shown.href,
            title: shown.label,
            missing: shown.missing,
            inside: None,
        },
    }))
}

/// Adds to `results` what `link`, the whole of `query`, names; for a query
/// of a quick link and more, only why its first link names nothing.
fn name_link(
    store: &Store,
    view: &SessionView,
    query: &str,
    link: Option<(QuickLink, String)>,
    results: &mut Results,
) {
    results.links_to = link.is_some();
    let Some((link, written)) = link.or_else(|| {
        let query = Query::parse(query).ok().flatten()?;
        let mut links = query.links().iter().chain(query.excluded_links());
        links.next().map(|link| (link.clone(), String::new()))
    }) else {
        return;
    };
    match link_to(store, view, &link, &written) {
        LinkTo::Row(row) if results.links_to => results.link = Some(row),
        LinkTo::Row(_) => {}
        LinkTo::Archived(id) => results.archived = Some(id),
        LinkTo::Nothing(reason) => results.no_link = Some(reason),
    }
}

/// `document` as a hit with no snippet.
fn listed(document: DocumentInfo) -> Hit {
    Hit {
        href: href(&document.id, None, None, false),
        snippet: Vec::new(),
        id: document.id,
        title: document.title,
        file: None,
        project: document.project,
        doc_type: document.doc_type,
        status: document.status,
        updated: document.updated,
    }
}

fn hit(found: SearchHit) -> Hit {
    let document = found.document;
    Hit {
        href: href(&document.id, found.file.as_deref(), None, false),
        snippet: found.snippet.as_deref().map(pieces).unwrap_or_default(),
        id: document.id,
        title: document.title,
        file: found.file,
        project: document.project,
        doc_type: document.doc_type,
        status: document.status,
        updated: document.updated,
    }
}

/// A snippet split at its `«` and `»` markers: `(true, text)` for a match.
fn pieces(snippet: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut rest = snippet;
    while let Some(open) = rest.find('«') {
        if open > 0 {
            out.push((false, rest[..open].to_owned()));
        }
        let after = &rest[open + '«'.len_utf8()..];
        let (marked, next) = after.split_once('»').unwrap_or((after, ""));
        out.push((true, marked.to_owned()));
        rest = next;
    }
    if !rest.is_empty() {
        out.push((false, rest.to_owned()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{marked, marked_id, pieces};
    use crate::document::DocumentId;

    #[test]
    fn titles_mark_the_beginnings_of_the_typed_words() {
        let words = ["deliv".to_owned(), "rate".to_owned()];
        assert_eq!(
            marked("Delivery plan - Rate limits", &words),
            [
                (true, "Deliv".to_owned()),
                (false, "ery plan - ".to_owned()),
                (true, "Rate".to_owned()),
                (false, " limits".to_owned()),
            ]
        );
        assert_eq!(
            marked("items/aurora", &["aur".to_owned()]),
            [
                (false, "items/".to_owned()),
                (true, "aur".to_owned()),
                (false, "ora".to_owned()),
            ]
        );
        assert_eq!(
            marked("Nothing here", &words),
            [(false, "Nothing here".to_owned())]
        );
        assert_eq!(
            marked("Été", &["ét".to_owned()]),
            [(true, "Ét".to_owned()), (false, "é".to_owned()),]
        );
        assert_eq!(marked("", &words), []);
    }

    #[test]
    fn an_id_query_marks_the_part_of_the_id_it_starts() {
        let typed = |id: &str| id.parse::<DocumentId>().ok();
        assert_eq!(
            marked_id("JD-12", typed("jd-12").as_ref()),
            [(true, "JD-12".to_owned())]
        );
        assert_eq!(
            marked_id("JD-12", typed("JD-1").as_ref()),
            [(true, "JD-1".to_owned()), (false, "2".to_owned())]
        );
        assert_eq!(
            marked_id("JD-21", typed("JD-1").as_ref()),
            [(false, "JD-21".to_owned())]
        );
        assert_eq!(
            marked_id("OT-12", typed("JD-1").as_ref()),
            [(false, "OT-12".to_owned())]
        );
        assert_eq!(marked_id("JD-12", None), [(false, "JD-12".to_owned())]);
        // A title is still marked as before.
        assert_eq!(
            marked("Release notes", &["rel".to_owned()]),
            [(true, "Rel".to_owned()), (false, "ease notes".to_owned())]
        );
    }

    #[test]
    fn snippets_split_at_their_markers() {
        assert_eq!(
            pieces("a «b» c «d»"),
            [
                (false, "a ".to_owned()),
                (true, "b".to_owned()),
                (false, " c ".to_owned()),
                (true, "d".to_owned()),
            ]
        );
        assert_eq!(pieces("plain"), [(false, "plain".to_owned())]);
        assert_eq!(pieces("«open"), [(true, "open".to_owned())]);
        assert_eq!(pieces(""), Vec::<(bool, String)>::new());
    }
}
