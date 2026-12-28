//! Search over a fixture vault: two projects with documents of several
//! types, tags, statuses and custom keys, one archived, written through the
//! store against real git.

use std::path::Path;
use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::FixedClock;
use joedocs::document::front_matter::Fields;
use joedocs::history::GitCli;
use joedocs::store::{
    Actor, Error, LinkTarget, NewComment, NewDocument, NewFile, Paths, SearchRequest,
    SearchResults, Settings, Store, Update,
};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct Vault {
    _dir: TempDir,
    store: Store,
}

fn fields(value: &Value) -> Fields {
    value
        .as_object()
        .map(|map| map.clone().into_iter().collect())
        .unwrap_or_default()
}

fn open(root: &Path, clock: Arc<FixedClock>) -> Result<Store, Error> {
    open_with(root, clock, &Config::default())
}

fn open_with(root: &Path, clock: Arc<FixedClock>, config: &Config) -> Result<Store, Error> {
    let paths = Paths {
        home: root.join("vault"),
        state_dir: root.join("state"),
    };
    let git = GitCli::new(paths.git_dir(), &paths.home);
    Store::init(&paths, &git)?;
    Store::open(paths, Settings::from_config(config), Box::new(git), clock)
}

/// `joedocs` (JD-1 to JD-4, JD-4 archived) and `infra` (IN-1), created a
/// minute apart in that order.
fn vault() -> TestResult<Vault> {
    let dir = TempDir::new()?;
    let clock = Arc::new(FixedClock::at(1_793_000_000));
    let mut store = open(dir.path(), Arc::clone(&clock))?;
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.add_project("infra", "IN", Some("Infrastructure"))?;
    let actor = Actor::new("laptop", "test");
    let docs = [
        (
            "joedocs",
            "plans",
            "approved",
            "Rate limiting plan",
            "We retry with exponential backoff when the rate limit is hit.\n\
             Redis is not involved.\n",
            json!({"tags": ["security", "api"], "x_owner": "joel", "x_priority": 2}),
        ),
        (
            "joedocs",
            "ideas",
            "draft",
            "Search grammar",
            "Bare words, quoted phrases and prefix matching. Needs a review.\n",
            json!({"tags": ["search"], "x_priority": 5}),
        ),
        (
            "joedocs",
            "reviews",
            "review",
            "Auth review",
            "The authentication flow retries expired tokens. Sessions live in Redis.\n",
            json!({"tags": ["security"], "approved_by": "joel"}),
        ),
        (
            "joedocs",
            "notes",
            "draft",
            "Old note",
            "Rate limit leftovers.\n",
            json!({}),
        ),
        (
            "infra",
            "plans",
            "approved",
            "Cache rollout",
            "Valkey replaces Redis as the cache.\n",
            json!({"tags": ["cache"]}),
        ),
    ];
    for (project, doc_type, status, title, content, extra) in docs {
        store.create(
            &actor,
            NewDocument {
                project: project.into(),
                doc_type: Some(doc_type.into()),
                status: Some(status.into()),
                title: title.into(),
                content: content.into(),
                front_matter: fields(&extra),
                summary: None,
                multifile: false,
            },
        )?;
        clock.advance(60);
    }
    store.archive(&actor, "JD-4", "obsolete")?;
    Ok(Vault { _dir: dir, store })
}

fn request(projects: &[&str], query: &str, filters: &Value) -> SearchRequest {
    SearchRequest {
        visible: None,
        projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        doc_type: None,
        doc_types: Vec::new(),
        query: query.to_owned(),
        filters: filters.as_object().cloned().unwrap_or_else(Map::new),
        start: 1,
        limit: 20,
        document_id: None,
    }
}

fn ids(results: &SearchResults) -> Vec<&str> {
    results
        .items
        .iter()
        .map(|hit| hit.document.id.as_str())
        .collect()
}

const BOTH: &[&str] = &["joedocs", "infra"];
const NONE: [&str; 0] = [];

fn find(vault: &Vault, projects: &[&str], query: &str) -> TestResult<Vec<String>> {
    let results = vault
        .store
        .search(&request(projects, query, &Value::Null))?;
    Ok(ids(&results).into_iter().map(str::to_owned).collect())
}

fn filter(vault: &Vault, projects: &[&str], filters: &Value) -> TestResult<Vec<String>> {
    let results = vault.store.search(&request(projects, "", filters))?;
    Ok(ids(&results).into_iter().map(str::to_owned).collect())
}

#[test]
fn every_word_must_match_and_archived_documents_are_left_out() {
    let vault = vault().unwrap();
    let results = vault
        .store
        .search(&request(&["joedocs"], "rate limit", &Value::Null))
        .unwrap();
    assert_eq!(ids(&results), ["JD-1"]);
    assert_eq!(results.total, 1);
    let hit = &results.items[0];
    assert!(hit.score.unwrap() > 0.0);
    let snippet = hit.snippet.as_deref().unwrap();
    assert!(snippet.contains("«rate» «limit»"), "{snippet}");
    assert_eq!(hit.document.title, "Rate limiting plan");
    assert_eq!(hit.document.doc_type, "plans");
    assert_eq!(hit.document.status, "approved");
}

#[test]
fn the_grammar_supports_phrases_exclusions_or_and_prefixes() {
    let vault = vault().unwrap();
    assert_eq!(find(&vault, BOTH, "\"rate limit\"").unwrap(), ["JD-1"]);
    assert_eq!(find(&vault, BOTH, "\"limit rate\"").unwrap(), NONE);
    let mut redis = find(&vault, BOTH, "redis -valkey").unwrap();
    redis.sort();
    assert_eq!(redis, ["JD-1", "JD-3"]);
    let mut either = find(&vault, BOTH, "valkey OR grammar").unwrap();
    either.sort();
    assert_eq!(either, ["IN-1", "JD-2"]);
    assert_eq!(find(&vault, BOTH, "authent*").unwrap(), ["JD-3"]);
    // Unbalanced quotes and FTS5 syntax are just words.
    assert_eq!(find(&vault, BOTH, "\"valkey").unwrap(), ["IN-1"]);
    assert_eq!(find(&vault, BOTH, "NEAR(valkey)").unwrap(), NONE);
}

#[test]
fn title_and_body_prefixes_search_one_column() {
    let vault = vault().unwrap();
    // "review" is JD-3's title and in JD-2's body.
    let mut anywhere = find(&vault, BOTH, "review").unwrap();
    anywhere.sort();
    assert_eq!(anywhere, ["JD-2", "JD-3"]);
    assert_eq!(find(&vault, BOTH, "title:review").unwrap(), ["JD-3"]);
    assert_eq!(find(&vault, BOTH, "Body:REVIEWS").unwrap(), ["JD-2"]);
    assert_eq!(find(&vault, BOTH, "title:auth*").unwrap(), ["JD-3"]);
    assert_eq!(find(&vault, BOTH, "title:\"rate lim\"*").unwrap(), ["JD-1"]);
    assert_eq!(find(&vault, BOTH, "body:\"rate limit\"").unwrap(), ["JD-1"]);
    let mut either = find(&vault, BOTH, "title:grammar OR body:valkey").unwrap();
    either.sort();
    assert_eq!(either, ["IN-1", "JD-2"]);
    let mut redis = find(&vault, BOTH, "redis -title:cache").unwrap();
    redis.sort();
    assert_eq!(redis, ["JD-1", "JD-3"]);
    // A prefix with nothing after it is dropped.
    let mut dropped = find(&vault, BOTH, "title: review").unwrap();
    dropped.sort();
    assert_eq!(dropped, ["JD-2", "JD-3"]);
}

#[test]
fn word_endings_and_accents_are_ignored() {
    let vault = vault().unwrap();
    let mut retry = find(&vault, BOTH, "retrying").unwrap();
    retry.sort();
    assert_eq!(retry, ["JD-1", "JD-3"]);
    assert_eq!(find(&vault, BOTH, "vâlkey").unwrap(), ["IN-1"]);
    assert_eq!(find(&vault, BOTH, "PLANS").unwrap(), ["JD-1"]);
}

#[test]
fn title_matches_rank_above_body_matches() {
    let vault = vault().unwrap();
    // JD-3 has "review" in its title; JD-2 only in its body.
    assert_eq!(find(&vault, BOTH, "review").unwrap(), ["JD-3", "JD-2"]);
}

#[test]
fn searches_stay_within_the_given_projects_and_type() {
    let vault = vault().unwrap();
    assert_eq!(find(&vault, &["joedocs"], "valkey").unwrap(), NONE);
    assert_eq!(find(&vault, &[], "valkey").unwrap(), NONE);
    let mut typed = request(BOTH, "redis", &Value::Null);
    typed.doc_type = Some("reviews".into());
    assert_eq!(ids(&vault.store.search(&typed).unwrap()), ["JD-3"]);
    typed.doc_type = Some("all".into());
    assert_eq!(vault.store.search(&typed).unwrap().total, 3);
}

#[test]
fn filters_match_front_matter_keys() {
    let vault = vault().unwrap();
    // Without a query, the most recently updated come first.
    assert_eq!(
        filter(&vault, BOTH, &json!({"tags": {"contains": "security"}})).unwrap(),
        ["JD-3", "JD-1"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"status": "approved"})).unwrap(),
        ["IN-1", "JD-1"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"x_priority": {"gte": 3}})).unwrap(),
        ["JD-2"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"x_priority": {"lt": 10, "gt": 1}})).unwrap(),
        ["JD-2", "JD-1"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"approved_by": {"exists": true}})).unwrap(),
        ["JD-3"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"x_owner": "JOEL"})).unwrap(),
        ["JD-1"]
    );
    assert_eq!(
        filter(&vault, &["joedocs"], &json!({"tags": {"ne": "security"}})).unwrap(),
        ["JD-2"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"tags": {"in": ["cache", "search"]}})).unwrap(),
        ["IN-1", "JD-2"]
    );
    // Server keys are filters too, and dates compare as text.
    assert_eq!(
        filter(
            &vault,
            BOTH,
            &json!({"type": "plans", "created": {"gte": "2026-10-26T07:34"}})
        )
        .unwrap(),
        ["IN-1"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"project": "infra"})).unwrap(),
        ["IN-1"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"revision": 1})).unwrap().len(),
        4
    );
}

#[test]
fn queries_and_filters_combine() {
    let vault = vault().unwrap();
    let results = vault
        .store
        .search(&request(
            BOTH,
            "redis",
            &json!({"tags": {"contains": "security"}, "status": {"ne": "approved"}}),
        ))
        .unwrap();
    assert_eq!(ids(&results), ["JD-3"]);
}

#[test]
fn results_are_paged() {
    let vault = vault().unwrap();
    let mut page = request(BOTH, "", &Value::Null);
    page.limit = 3;
    let first = vault.store.search(&page).unwrap();
    assert_eq!(ids(&first), ["IN-1", "JD-3", "JD-2"]);
    assert_eq!((first.total, first.next_start), (4, Some(4)));
    page.start = 4;
    let second = vault.store.search(&page).unwrap();
    assert_eq!(ids(&second), ["JD-1"]);
    assert_eq!(second.next_start, None);
    assert!(second.items[0].score.is_none() && second.items[0].snippet.is_none());
}

#[test]
fn changes_are_searchable_at_once() {
    let mut vault = vault().unwrap();
    let actor = Actor::new("laptop", "test");
    vault
        .store
        .update(
            &actor,
            Update {
                id: "JD-1".into(),
                content: "Token buckets instead.\n".into(),
                expected_revision: 1,
                front_matter: fields(&json!({"tags": ["throttling"]})),
                summary: None,
            },
        )
        .unwrap();
    assert_eq!(find(&vault, BOTH, "backoff").unwrap(), NONE);
    assert_eq!(find(&vault, BOTH, "buckets").unwrap(), ["JD-1"]);
    assert_eq!(
        filter(&vault, BOTH, &json!({"tags": "throttling"})).unwrap(),
        ["JD-1"]
    );
    assert_eq!(
        filter(&vault, BOTH, &json!({"tags": {"contains": "security"}})).unwrap(),
        ["JD-3"]
    );

    vault
        .store
        .rename(&actor, "JD-1", "Throttling plan", None)
        .unwrap();
    // The old title is an alias, so it still finds the document.
    assert_eq!(find(&vault, BOTH, "limiting").unwrap(), ["JD-1"]);
    assert_eq!(find(&vault, BOTH, "throttling").unwrap(), ["JD-1"]);

    vault
        .store
        .change_front_matter(
            &actor,
            "JD-1",
            &fields(&json!({"status": "done"})),
            &[],
            None,
        )
        .unwrap();
    assert_eq!(
        filter(&vault, BOTH, &json!({"status": "done"})).unwrap(),
        ["JD-1"]
    );
    vault.store.archive(&actor, "JD-1", "done").unwrap();
    assert_eq!(find(&vault, BOTH, "throttling").unwrap(), NONE);
}

#[test]
fn bad_requests_name_the_field() {
    let vault = vault().unwrap();
    let field = |request: &SearchRequest| match vault.store.search(request) {
        Err(Error::Invalid { field, .. }) => field,
        other => panic!("expected an invalid argument, got {other:?}"),
    };
    assert_eq!(field(&request(BOTH, "-redis", &Value::Null)), "query");
    assert_eq!(
        field(&request(BOTH, "", &json!({"tags": {"like": "x"}}))),
        "filters"
    );
    let mut bad = request(BOTH, "", &Value::Null);
    bad.doc_type = Some("plan".into());
    assert_eq!(field(&bad), "type");
    bad.doc_type = None;
    bad.limit = 201;
    assert_eq!(field(&bad), "limit");
    bad.limit = 1;
    bad.start = 0;
    assert_eq!(field(&bad), "start");
    assert!(matches!(
        vault.store.search(&request(&["nope"], "x", &Value::Null)),
        Err(Error::ProjectNotFound(name)) if name == "nope"
    ));
}

/// A hit as (document, comment).
type Hit = (String, Option<String>);

/// Every hit of `request` with comments, page by page, and the total.
fn all_pages(store: &Store, request: &SearchRequest) -> TestResult<(Vec<Hit>, u64)> {
    let mut page = request.clone();
    let mut hits = Vec::new();
    loop {
        let results = store.search_with_comments(&page, true)?;
        hits.extend(
            results
                .items
                .iter()
                .map(|hit| (hit.document.id.clone(), hit.comment.clone())),
        );
        match results.next_start {
            Some(next) => page.start = next,
            None => return Ok((hits, results.total)),
        }
    }
}

/// The fixture vault converted to multi-file, with a comment on JD-1,
/// IN-1 and JD-2.
fn commented_vault() -> TestResult<Vault> {
    let mut vault = vault()?;
    vault.store.convert_all(&Actor::new("ops", "joedocs-cli"))?;
    let actor = Actor::new("laptop", "test").with_key("k1");
    for (document, content) in [
        ("JD-1", "Redis Redis Redis, said twice and more."),
        ("IN-1", "Is Redis really gone?"),
        ("JD-2", "Valkey is the new name."),
    ] {
        vault.store.add_comment(
            &actor,
            &joedocs::store::NewComment {
                document_id: document,
                content,
                reply_to: None,
            },
        )?;
    }
    Ok(vault)
}

/// JD-137 D-10: comments are searched only when asked, merged with the
/// files' hits by rank, and paged as one list.
#[test]
fn comments_are_searched_on_request_and_merged_by_rank() {
    let vault = commented_vault().unwrap();
    let redis = request(BOTH, "redis", &Value::Null);
    let without = vault.store.search(&redis).unwrap();
    assert_eq!(ids(&without), ["IN-1", "JD-3", "JD-1"]);
    assert_eq!(
        vault.store.search_with_comments(&redis, false).unwrap(),
        without
    );

    let merged = vault.store.search_with_comments(&redis, true).unwrap();
    assert_eq!(merged.total, 5);
    let scores: Vec<f64> = merged.items.iter().filter_map(|hit| hit.score).collect();
    assert_eq!(scores.len(), 5);
    assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?}");
    let comments: Vec<_> = merged
        .items
        .iter()
        .filter_map(|hit| hit.comment.as_deref())
        .collect();
    assert_eq!(comments.len(), 2);
    assert!(comments.contains(&"JD-1-1") && comments.contains(&"IN-1-1"));
    let hit = merged
        .items
        .iter()
        .find(|hit| hit.comment.as_deref() == Some("IN-1-1"))
        .unwrap();
    assert_eq!(hit.document.id, "IN-1");
    assert_eq!(hit.file, None);
    assert!(hit.snippet.as_deref().unwrap().contains("«Redis»"));

    let mut paged = redis.clone();
    paged.limit = 2;
    let (hits, total) = all_pages(&vault.store, &paged).unwrap();
    assert_eq!(total, 5);
    let whole: Vec<Hit> = merged
        .items
        .iter()
        .map(|hit| (hit.document.id.clone(), hit.comment.clone()))
        .collect();
    assert_eq!(hits, whole);

    // No text: no comment hits.
    let plain = request(BOTH, "", &Value::Null);
    assert_eq!(
        vault.store.search_with_comments(&plain, true).unwrap(),
        vault.store.search(&plain).unwrap()
    );
}

/// `type`, `filters`, `document_id` and the project apply to a comment's
/// document; an archived document's comments are never found.
#[test]
fn comment_hits_follow_their_documents_filters() {
    let mut vault = commented_vault().unwrap();
    for (projects, filters, doc_type, expected) in [
        (&["infra"][..], json!(null), None, 2),
        (BOTH, json!({"status": "approved"}), None, 4),
        (BOTH, json!(null), Some("reviews"), 1),
        (BOTH, json!({"tags": {"contains": "cache"}}), None, 2),
    ] {
        let mut narrowed = request(projects, "redis", &filters);
        narrowed.doc_type = doc_type.map(str::to_owned);
        let results = vault.store.search_with_comments(&narrowed, true).unwrap();
        assert_eq!(
            results.total, expected,
            "{projects:?} {filters} {doc_type:?}"
        );
    }
    let only = SearchRequest {
        document_id: Some("JD-1".into()),
        ..request(BOTH, "redis", &Value::Null)
    };
    let results = vault.store.search_with_comments(&only, true).unwrap();
    assert_eq!(
        results
            .items
            .iter()
            .map(|hit| hit.comment.as_deref())
            .collect::<Vec<_>>(),
        [Some("JD-1-1"), None]
    );

    let valkey = request(BOTH, "valkey", &Value::Null);
    assert_eq!(
        vault
            .store
            .search_with_comments(&valkey, true)
            .unwrap()
            .total,
        2
    );
    vault
        .store
        .archive(&Actor::new("laptop", "test"), "JD-2", "obsolete")
        .unwrap();
    let results = vault.store.search_with_comments(&valkey, true).unwrap();
    assert_eq!(ids(&results), ["IN-1"]);
    assert_eq!(results.items[0].comment, None);
}

// --- Quick links in a search (JD-164 D-14) ------------------------------------

/// The documents of [`linked_vault`], in the order written: the project,
/// type, title and text. "By field" also names JD-1 in its front matter.
const LINKED: [(&str, &str, &str, &str); 12] = [
    ("joedocs", "plans", "Rate plan", "The cache holds limits."),
    ("secret", "plans", "Secret plan", "Hidden."),
    ("joedocs", "notes", "By field", "Cache notes."),
    (
        "joedocs",
        "notes",
        "By wiki link",
        "A cache, as [[rate plan]] says.",
    ),
    ("joedocs", "notes", "By ID", "JD-1 comes first."),
    ("joedocs", "notes", "By file", "See ((JD-1/AMD01))."),
    (
        "infra",
        "notes",
        "By heading",
        "See ((JD-1#Limits)) and JD-3.",
    ),
    (
        "joedocs",
        "notes",
        "By no file",
        "The cache, and ((JD-1/AMD09)).",
    ),
    (
        "joedocs",
        "notes",
        "Names the hidden",
        "SE-1, ((SE-1/AMD01)), [[Secret plan]].",
    ),
    (
        "joedocs",
        "notes",
        "Names the missing",
        "SE-9, ((SE-9/AMD01)), [[Nothing]].",
    ),
    ("joedocs", "notes", "By title only", "Only [[Secret plan]]."),
    ("joedocs", "notes", "Archived", "Old cache for JD-1."),
];

/// Their files, written after them.
const LINKED_FILES: [(&str, &str, &str); 5] = [
    (
        "JD-1",
        "amendments/01-limits",
        "# Limits\n\nJD-1 has a cache.",
    ),
    ("JD-1", "amendments/02-cache", "See ((JD-1/AMD01))."),
    ("SE-1", "amendments/01-hidden", "# Hidden"),
    (
        "JD-5",
        "notes/a",
        "The cache of ((JD-1r2/amendments/01-limits)).",
    ),
    ("JD-6", "notes/b", "Nothing here."),
];

/// Their comments, written last.
const LINKED_COMMENTS: [(&str, &str); 3] = [
    ("JD-6", "The cache of ((JD-1/AMD02))."),
    ("JD-2", "Nothing to do with it."),
    ("JD-1", "JD-1 answers itself."),
];

/// Three projects, `secret` hidden from some, of documents written a minute
/// apart: JD-1, "Rate plan", and others that link to it in each way. JD-10
/// is archived.
fn linked_vault() -> TestResult<Vault> {
    let dir = TempDir::new()?;
    let clock = Arc::new(FixedClock::at(1_793_000_000));
    let mut store = open(dir.path(), Arc::clone(&clock))?;
    for (name, key) in [("joedocs", "JD"), ("infra", "IN"), ("secret", "SE")] {
        store.add_project(name, key, None)?;
    }
    let actor = Actor::new("laptop", "test").with_key("k1");
    for (project, doc_type, title, content) in LINKED {
        let extra = match (doc_type, title) {
            ("plans", _) => json!({"planner_model": "unknown"}),
            (_, "By field") => json!({"x_plan": "JD-1"}),
            _ => json!({}),
        };
        store.create(
            &actor,
            NewDocument {
                project: project.into(),
                doc_type: Some(doc_type.into()),
                title: title.into(),
                content: content.into(),
                front_matter: fields(&extra),
                multifile: true,
                ..NewDocument::default()
            },
        )?;
        clock.advance(60);
    }
    for (id, file, content) in LINKED_FILES {
        store.create_file(
            &actor,
            &NewFile {
                document_id: id.into(),
                file: file.into(),
                content: content.into(),
                front_matter: if file.starts_with("amendments/") {
                    fields(&json!({"planner_model": "unknown"}))
                } else {
                    Fields::default()
                },
                ..NewFile::default()
            },
        )?;
        clock.advance(60);
    }
    for (document_id, content) in LINKED_COMMENTS {
        store.add_comment(
            &actor,
            &NewComment {
                document_id,
                content,
                reply_to: None,
            },
        )?;
        clock.advance(60);
    }
    store.archive(&actor, "JD-10", "obsolete")?;
    Ok(Vault { _dir: dir, store })
}

/// The hits of `query` over every project, as `JD-1`, `JD-1/<file>` or
/// `JD-1-2` for a comment, in order, and what its quick link names.
fn linked(
    vault: &Vault,
    query: &str,
    comments: bool,
) -> TestResult<(Vec<String>, Option<LinkTarget>)> {
    let all = request(&["joedocs", "infra", "secret"], query, &Value::Null);
    let results = vault.store.search_with_comments(&all, comments)?;
    assert_eq!(results.total, results.items.len() as u64, "{query}");
    Ok((named(&results), results.target))
}

fn named(results: &SearchResults) -> Vec<String> {
    results
        .items
        .iter()
        .map(|hit| match (&hit.comment, &hit.file) {
            (Some(comment), _) => comment.clone(),
            (None, Some(file)) => format!("{}/{file}", hit.document.id),
            (None, None) => hit.document.id.clone(),
        })
        .collect()
}

#[test]
fn a_quick_link_finds_what_links_to_it() {
    let vault = linked_vault().unwrap();
    let find = |query: &str| {
        let (mut hits, _) = linked(&vault, query, false).unwrap();
        hits.sort();
        hits
    };
    // Every way the link map counts: a front matter value, a wiki link, an
    // ID, and a quick link to the document, a file or a heading.
    let (hits, _) = linked(&vault, "((JD-1))", false).unwrap();
    assert_eq!(
        hits,
        [
            "JD-6",
            "JD-5",
            "JD-5/notes/a",
            "IN-1",
            "JD-4",
            "JD-3",
            "JD-2"
        ]
    );
    // Which revision, comment or heading a link names is not recorded.
    for same in ["((jd-1))", "((JD-1r1))", "((JD-1-1))", "((JD-1#In scope))"] {
        assert_eq!(linked(&vault, same, false).unwrap().0, hits, "{same}");
    }
    // With words, the same file has both.
    for query in ["((JD-1)) cache", "cache ((JD-1))", "((JD-1))cache"] {
        assert_eq!(
            find(query),
            ["JD-2", "JD-3", "JD-5/notes/a", "JD-6"],
            "{query}"
        );
    }
    assert_eq!(find("((JD-1)) \"the cache of\""), ["JD-5/notes/a"]);
    // A file, by its path in any case, its short form, or at a revision.
    for query in [
        "((JD-1/AMD01))",
        "((JD-1/amendments/01-limits))",
        "((JD-1/Amendments/01-LIMITS#Limits))",
        "((JD-1r3/AMD01))",
    ] {
        assert_eq!(find(query), ["JD-5", "JD-5/notes/a"], "{query}");
    }
    // The main file's own name is the document.
    assert_eq!(find("((JD-1/Rate plan))").len(), hits.len());
    // Left out.
    assert_eq!(
        find("-((JD-1)) cache"),
        [
            "JD-1",
            "JD-1/amendments/01-limits",
            "JD-1/amendments/02-cache"
        ]
    );
    assert_eq!(find("((JD-1)) -cache"), ["IN-1", "JD-4", "JD-5"]);
    assert_eq!(
        find("((JD-1)) -((JD-1/AMD01)) -title:field"),
        ["IN-1", "JD-3", "JD-4", "JD-6"]
    );
    // Two links: files with both.
    assert_eq!(find("((JD-1)) ((JD-3))"), ["IN-1"]);
}

#[test]
fn a_quick_link_beside_or_or_in_quotes_is_words() {
    let vault = linked_vault().unwrap();
    for (query, words) in [
        ("((JD-1)) OR nothing", "\"((JD-1))\" OR nothing"),
        (
            "nothing OR ((JD-1#Limits and))",
            "nothing OR \"JD 1 Limits\" and",
        ),
        ("\"((JD-1))\"", "\"JD 1\""),
        ("title:((JD-1))", "title:\"JD 1\""),
    ] {
        let (hits, target) = linked(&vault, query, false).unwrap();
        assert_eq!(target, None, "{query}");
        assert_eq!(hits, linked(&vault, words, false).unwrap().0, "{query}");
        assert!(!hits.is_empty() || query.starts_with("title:"), "{query}");
    }
    let only = request(BOTH, "-((JD-1))", &Value::Null);
    assert!(matches!(
        vault.store.search(&only),
        Err(Error::Invalid { field: "query", .. })
    ));
}

#[test]
fn a_searchs_target_says_what_its_quick_link_names() {
    let vault = linked_vault().unwrap();
    let target = |query: &str| linked(&vault, query, false).unwrap().1.unwrap();
    let jd1 = LinkTarget {
        document_id: "JD-1".into(),
        title: Some("Rate plan".into()),
        ..LinkTarget::default()
    };
    for (query, expected) in [
        ("((JD-1))", jd1.clone()),
        ("cache -((JD-3)) ((jd-1#Nowhere))", jd1.clone()),
        ("((JD-1/Rate plan))", jd1.clone()),
        (
            "((JD-1r2))",
            LinkTarget {
                revision: Some(2),
                ..jd1.clone()
            },
        ),
        (
            "((JD-1-1))",
            LinkTarget {
                comment: Some("JD-1-1".into()),
                ..jd1.clone()
            },
        ),
        (
            "-((JD-1r2/AMD01)) cache",
            LinkTarget {
                file: Some("amendments/01-limits".into()),
                revision: Some(2),
                ..jd1.clone()
            },
        ),
    ] {
        assert_eq!(target(query), expected, "{query}");
    }
    for (query, missing) in [
        ("((JD-99))", "No document JD-99"),
        ("((JD-10))", "JD-10 is archived"),
        ("((JD-1r9))", "JD-1 has no revision 9"),
        ("((JD-1-7))", "JD-1 has no comment 7"),
        ("((JD-1/AMD09))", "JD-1 has no file AMD09"),
        ("((JD-1r1/AMD01))", "JD-1 had no file AMD01 at revision 1"),
    ] {
        let found = target(query);
        assert_eq!(found.missing.as_deref(), Some(missing), "{query}");
        assert_eq!(found.title, None, "{query}");
    }
    // A link to no file still finds the text that writes it.
    assert_eq!(linked(&vault, "((JD-1/amd09))", false).unwrap().0, ["JD-6"]);
    let plain = request(BOTH, "cache", &Value::Null);
    assert_eq!(vault.store.search(&plain).unwrap().target, None);
}

/// JD-173 AMD01-REQ-12: an approval's link finds what links to its
/// document, as a comment's does.
#[test]
fn a_quick_link_to_an_approval_finds_what_links_to_its_document() {
    let mut vault = linked_vault().unwrap();
    let actor = Actor::new("laptop", "test").with_key("k1");
    let approved = fields(&json!({"approved_by": "Joe Lee"}));
    vault
        .store
        .change_front_matter(&actor, "JD-1", &approved, &[], None)
        .unwrap();
    let (hits, _) = linked(&vault, "((JD-1))", true).unwrap();
    let expected = LinkTarget {
        document_id: "JD-1".into(),
        title: Some("Rate plan".into()),
        approval: Some("JD-1-A1".into()),
        ..LinkTarget::default()
    };
    for query in ["((JD-1-A1))", "((jd-1-a1))"] {
        let found = linked(&vault, query, true).unwrap();
        assert_eq!(found, (hits.clone(), Some(expected.clone())), "{query}");
    }
    for (query, missing) in [
        ("((JD-1-A7))", "JD-1 has no approval A7"),
        ("((JD-10-A1))", "JD-10 is archived"),
        ("((JD-99-A1))", "No document JD-99"),
    ] {
        let target = linked(&vault, query, false).unwrap().1.unwrap();
        assert_eq!(target.missing.as_deref(), Some(missing), "{query}");
        assert_eq!(target.title, None, "{query}");
    }
    // With a file or a heading after it, it is words.
    for query in ["cache ((JD-1-A1/x))", "cache ((JD-1-A1#x))"] {
        assert_eq!(linked(&vault, query, false).unwrap().1, None, "{query}");
    }
}

#[test]
fn a_quick_link_to_a_hidden_document_is_as_one_to_none() {
    let vault = linked_vault().unwrap();
    let search = |query: &str, visible: Option<&[&str]>| {
        let results = vault
            .store
            .search_with_comments(
                &SearchRequest {
                    visible: visible.map(|v| v.iter().map(|p| (*p).to_owned()).collect()),
                    ..request(&["joedocs"], query, &Value::Null)
                },
                true,
            )
            .unwrap();
        (named(&results), results.target.unwrap())
    };
    for (link, names, none) in [
        ("", "((SE-1))", "((SE-9))"),
        ("AMD01", "((SE-1/AMD01))", "((SE-9/AMD01))"),
        (
            "amendments/01-hidden",
            "((SE-1/amendments/01-hidden))",
            "((SE-9/amendments/01-hidden))",
        ),
        (
            "Secret plan",
            "((SE-1/Secret plan))",
            "((SE-9/Secret plan))",
        ),
        ("r1", "((SE-1r1))", "((SE-9r1))"),
        ("A1", "((SE-1-A1))", "((SE-9-A1))"),
    ] {
        let (hidden, target) = search(names, Some(BOTH));
        let (missing, no_target) = search(none, Some(BOTH));
        assert_eq!(
            target.missing.as_deref(),
            Some("No document SE-1"),
            "{link}"
        );
        // The same, but for the ID searched for: only the text that writes
        // the ID (and the file, for one) is found.
        assert_eq!(
            LinkTarget {
                document_id: "SE-9".into(),
                approval: target.approval.map(|id| id.replace("SE-1", "SE-9")),
                missing: Some("No document SE-9".into()),
                ..target
            },
            no_target,
            "{link}"
        );
        let found = !link.contains(['/', ' ']);
        assert_eq!(hidden, if found { vec!["JD-7"] } else { vec![] }, "{link}");
        assert_eq!(missing, if found { vec!["JD-8"] } else { vec![] }, "{link}");
    }
    // Someone who sees the project finds the wiki links too.
    let (hits, target) = search("((SE-1))", None);
    assert_eq!(hits, ["JD-9", "JD-7"]);
    assert_eq!(target.title.as_deref(), Some("Secret plan"));
}

#[test]
fn comments_that_link_are_found_with_and_without_words() {
    let vault = linked_vault().unwrap();
    let (hits, _) = linked(&vault, "((JD-1/AMD02))", true).unwrap();
    assert_eq!(hits, ["JD-6-1"]);
    assert_eq!(linked(&vault, "((JD-1/AMD02))", false).unwrap().0, NONE);
    let (hits, _) = linked(&vault, "((JD-1/AMD02)) cache", true).unwrap();
    assert_eq!(hits, ["JD-6-1"]);
    assert_eq!(
        linked(&vault, "((JD-1/AMD02)) -cache", true).unwrap().0,
        NONE
    );
    // Without words, newest first, the comments among the files; JD-1's own
    // comment names it, and does not count.
    let (hits, _) = linked(&vault, "((JD-1))", true).unwrap();
    assert_eq!(hits[..2], ["JD-6-1", "JD-6"]);
    assert_eq!(hits.len(), 8);
    // `-` leaves out the comments that link to it too.
    let (mut hits, _) = linked(&vault, "-((JD-1/AMD02)) cache of", true).unwrap();
    hits.sort();
    assert_eq!(hits, ["JD-5/notes/a"]);
    // No comment has a title to match.
    let (hits, _) = linked(&vault, "((JD-1)) title:no", true).unwrap();
    assert_eq!(hits, ["JD-6"]);
}

#[test]
fn a_quick_link_narrows_with_filters_documents_types_and_pages() {
    let vault = linked_vault().unwrap();
    let every = &["joedocs", "infra", "secret"][..];
    let by =
        |request: &SearchRequest| named(&vault.store.search_with_comments(request, true).unwrap());
    let link = |projects: &[&str], filters: &Value| request(projects, "((JD-1))", filters);
    assert_eq!(by(&link(&["infra"], &Value::Null)), ["IN-1"]);
    assert_eq!(by(&link(every, &json!({"x_plan": "JD-1"}))), ["JD-2"]);
    assert_eq!(
        by(&SearchRequest {
            document_id: Some("JD-5".into()),
            ..link(every, &Value::Null)
        }),
        ["JD-5", "JD-5/notes/a"]
    );
    assert_eq!(
        by(&SearchRequest {
            doc_type: Some("plans".into()),
            ..link(every, &Value::Null)
        }),
        NONE
    );
    // Page by page, each hit once, and the target on every page.
    let whole = by(&link(every, &Value::Null));
    let mut page = SearchRequest {
        limit: 3,
        ..link(every, &Value::Null)
    };
    let mut paged = Vec::new();
    loop {
        let results = vault.store.search_with_comments(&page, true).unwrap();
        assert_eq!(results.total, 8);
        assert!(results.target.is_some());
        paged.extend(named(&results));
        match results.next_start {
            Some(next) => page.start = next,
            None => break,
        }
    }
    assert_eq!(paged, whole);
}

// --- Filters in the text (JD-168 REQ-01 to REQ-04) ---------------------------

/// [`commented_vault`] with files of their own status and tags: JD-1 has
/// `amendments/01-limits` (draft, tagged `cache`) and `plain` (no status, no
/// tags).
fn filtered_vault() -> TestResult<Vault> {
    let mut vault = commented_vault()?;
    let actor = Actor::new("laptop", "test");
    for (file, content, extra) in [
        (
            "amendments/01-limits",
            "Redis limits.",
            json!({"status": "draft", "tags": ["cache"]}),
        ),
        ("plain", "Redis, plainly.", json!({})),
    ] {
        vault.store.create_file(
            &actor,
            &NewFile {
                document_id: "JD-1".into(),
                file: file.into(),
                content: content.into(),
                front_matter: fields(&extra),
                ..NewFile::default()
            },
        )?;
    }
    Ok(vault)
}

/// The hits of `query` over both projects, sorted, as [`named`] gives them.
fn filtered(vault: &Vault, query: &str) -> TestResult<Vec<String>> {
    let mut hits = named(&vault.store.search(&request(BOTH, query, &Value::Null))?);
    hits.sort();
    Ok(hits)
}

/// Why `query` is refused, for a caller who sees `visible`.
fn refused(vault: &Vault, query: &str, visible: Option<&[&str]>) -> TestResult<String> {
    let asked = SearchRequest {
        visible: visible.map(|v| v.iter().map(|p| (*p).to_owned()).collect()),
        ..request(&["joedocs"], query, &Value::Null)
    };
    match vault.store.search(&asked) {
        Err(Error::Invalid {
            field: "query",
            message,
        }) => Ok(message),
        other => Err(format!("{query}: expected an invalid query, got {other:?}").into()),
    }
}

#[test]
fn each_filter_narrows_a_search_from_its_text() {
    let vault = filtered_vault().unwrap();
    let jd1 = ["JD-1", "JD-1/amendments/01-limits", "JD-1/plain"];
    for (query, hits) in [
        ("type:reviews", &["JD-3"][..]),
        ("TYPE:Reviews", &["JD-3"]),
        ("type:reviews,ideas", &["JD-2", "JD-3"]),
        ("type:reviews type:ideas", &["JD-2", "JD-3"]),
        ("type:reviews OR type:ideas", &["JD-2", "JD-3"]),
        ("type:reviews, redis", &["JD-3"]),
        ("-type:plans,ideas", &["JD-3"]),
        ("project:infra", &["IN-1"]),
        ("-project:joedocs", &["IN-1"]),
        ("project:infra project:joedocs type:reviews", &["JD-3"]),
        // A file's own status and tags, never its document's.
        ("status:approved", &["IN-1", "JD-1"]),
        ("status:draft", &["JD-1/amendments/01-limits", "JD-2"]),
        ("-status:draft,approved", &["JD-1/plain", "JD-3"]),
        ("tag:cache", &["IN-1", "JD-1/amendments/01-limits"]),
        ("tags:Security", &["JD-1", "JD-3"]),
        ("tag:api tag:search", &["JD-1", "JD-2"]),
        ("-tag:security,cache", &["JD-1/plain", "JD-2"]),
        // An unknown tag finds nothing.
        ("tag:nothing", &[]),
        // Different filters must all hold.
        ("type:plans status:approved tag:api", &["JD-1"]),
        (
            "type:plans -status:approved",
            &["JD-1/amendments/01-limits", "JD-1/plain"],
        ),
        ("type:plans -type:plans", &[]),
        // With words, and words left out.
        ("redis type:plans", &["IN-1", jd1[0], jd1[1], jd1[2]]),
        ("type:plans redis project:joedocs", &jd1),
        ("type:plans -valkey", &jd1),
        ("type:plans \"rate limit\"", &["JD-1"]),
    ] {
        assert_eq!(filtered(&vault, query).unwrap(), hits, "{query}");
    }
}

#[test]
fn filters_alone_list_the_newest_first() {
    let vault = filtered_vault().unwrap();
    for (query, filters) in [
        ("-status:done", json!({"status": {"ne": "done"}})),
        ("status:draft", json!({"status": "draft"})),
        ("tag:cache,api", json!({"tags": {"in": ["cache", "api"]}})),
    ] {
        let text = vault.store.search(&request(BOTH, query, &Value::Null));
        let argument = vault.store.search(&request(BOTH, "", &filters));
        let text = text.unwrap();
        assert_eq!(text, argument.unwrap(), "{query}");
        assert!(text.total > 1, "{query}");
        assert!(text.items.iter().all(|hit| hit.score.is_none()), "{query}");
    }
    // Only words to leave out beside a filter are enough, as beside a link.
    assert_eq!(
        filtered(&vault, "type:plans -limits -plainly").unwrap(),
        ["IN-1"]
    );
    // With no filter they are still refused.
    assert!(
        refused(&vault, "-redis", None)
            .unwrap()
            .contains("at least one word")
    );
}

#[test]
fn text_filters_only_narrow_what_the_arguments_allow() {
    let vault = filtered_vault().unwrap();
    let find = |asked: &SearchRequest| named(&vault.store.search(asked).unwrap());
    let typed = |query: &str, doc_type: &str| SearchRequest {
        doc_type: Some(doc_type.into()),
        ..request(BOTH, query, &Value::Null)
    };
    // Nothing in common finds nothing: never every type or project.
    assert_eq!(find(&typed("type:plans", "ideas")), NONE);
    assert_eq!(find(&typed("type:plans redis", "ideas")), NONE);
    assert_eq!(find(&typed("-type:ideas", "ideas")), NONE);
    assert_eq!(
        find(&request(&["joedocs"], "project:infra", &Value::Null)),
        NONE
    );
    assert_eq!(find(&typed("type:reviews,ideas", "ideas")), ["JD-2"]);
    assert_eq!(
        find(&request(
            BOTH,
            "status:approved,draft",
            &json!({"tags": "cache", "status": "approved"})
        )),
        ["IN-1"]
    );
    let only = SearchRequest {
        document_id: Some("JD-1".into()),
        ..request(BOTH, "status:draft,approved", &Value::Null)
    };
    assert_eq!(find(&only), ["JD-1", "JD-1/amendments/01-limits"]);
    // Page by page, each hit once.
    let mut page = SearchRequest {
        limit: 2,
        ..request(BOTH, "type:plans redis", &Value::Null)
    };
    let mut paged = Vec::new();
    loop {
        let results = vault.store.search(&page).unwrap();
        assert_eq!(results.total, 4);
        paged.extend(named(&results));
        match results.next_start {
            Some(next) => page.start = next,
            None => break,
        }
    }
    paged.sort();
    assert_eq!(
        paged,
        ["IN-1", "JD-1", "JD-1/amendments/01-limits", "JD-1/plain"]
    );
}

#[test]
fn a_filter_and_a_quick_link_both_hold() {
    let vault = linked_vault().unwrap();
    let find = |query: &str, comments: bool| {
        let (mut hits, target) = linked(&vault, query, comments).unwrap();
        assert!(target.is_some(), "{query}");
        hits.sort();
        hits
    };
    assert_eq!(find("((JD-1)) project:infra", false), ["IN-1"]);
    assert_eq!(find("type:plans ((JD-1))", false), NONE);
    assert_eq!(
        find("-((JD-1)) type:plans", false),
        [
            "JD-1",
            "JD-1/amendments/01-limits",
            "JD-1/amendments/02-cache",
            "SE-1",
            "SE-1/amendments/01-hidden"
        ]
    );
    // JD-6-1 is a comment that links to JD-1, on a note.
    assert!(find("((JD-1)) type:notes", true).contains(&"JD-6-1".to_owned()));
    assert_eq!(find("((JD-1)) type:plans", true), NONE);
    // With only links to leave out there is nothing to find in comments.
    assert_eq!(
        find("-((JD-1)) type:plans", true),
        find("-((JD-1)) type:plans", false)
    );
}

#[test]
fn comments_follow_the_filters_through_their_document() {
    let vault = filtered_vault().unwrap();
    let found = |query: &str| {
        let asked = request(BOTH, query, &Value::Null);
        let mut hits = named(&vault.store.search_with_comments(&asked, true).unwrap());
        hits.sort();
        hits
    };
    // JD-1-1 and IN-1-1 say "Redis"; JD-1's main file is approved.
    assert_eq!(
        found("redis status:approved"),
        ["IN-1", "IN-1-1", "JD-1", "JD-1-1"]
    );
    assert_eq!(found("redis status:draft"), ["JD-1/amendments/01-limits"]);
    assert_eq!(found("redis project:infra"), ["IN-1", "IN-1-1"]);
    assert_eq!(found("redis type:reviews"), ["JD-3"]);
    // Filters alone search no comments.
    assert_eq!(found("project:infra"), ["IN-1"]);
    assert_eq!(found("project:infra -valkey"), NONE);
}

#[test]
fn a_type_left_out_keeps_documents_of_a_type_no_longer_configured() {
    let vault = vault().unwrap();
    let Vault { _dir: dir, store } = vault;
    drop(store);
    let mut config = Config::default();
    config.documents.types.retain(|t| t != "reviews");
    let clock = Arc::new(FixedClock::at(1_794_000_000));
    let store = open_with(dir.path(), clock, &config).unwrap();
    let vault = Vault { _dir: dir, store };
    assert_eq!(
        filtered(&vault, "-type:plans,ideas").unwrap(),
        ["JD-3"],
        "a review"
    );
    assert!(
        refused(&vault, "type:reviews", None)
            .unwrap()
            .starts_with("no type \"reviews\"")
    );
}

#[test]
fn an_unknown_value_says_what_is_allowed() {
    let vault = filtered_vault().unwrap();
    for (query, message) in [
        (
            "type:plan cache",
            "no type \"plan\"; did you mean plans? Types: home, plans, ideas, issues, reviews, \
             research, specs, notes, briefs. To search for the words, put \"type:plan\" in quotes",
        ),
        (
            "-status:reviw",
            "no status \"reviw\"; did you mean review? Statuses: draft, review, approved, \
             in-progress, done, parked, superseded, rejected. To search for the words, put \
             \"status:reviw\" in quotes",
        ),
        (
            "Type:plans,re",
            "no type \"re\". Types: home, plans, ideas, issues, reviews, research, specs, notes, \
             briefs. To search for the words, put \"Type:plans,re\" in quotes",
        ),
        (
            "project:in",
            "no project \"in\"; did you mean infra? Projects: infra, joedocs. To search for the \
             words, put \"project:in\" in quotes",
        ),
        (
            "tag:v0.7",
            "no tag can be \"v0.7\": tags must be letters, digits, '_', '-' or '/', and not only \
             digits. To search for the words, put \"tag:v0.7\" in quotes",
        ),
        (
            "cache OR type:plans",
            "OR cannot join type:plans with something else. Leave out the OR, or put type:plans in \
             quotes to search for the words",
        ),
    ] {
        assert_eq!(refused(&vault, query, None).unwrap(), message, "{query}");
    }
    // In quotes they are the words.
    assert_eq!(filtered(&vault, "\"type:plan\"").unwrap(), NONE);
}

#[test]
fn a_hidden_project_is_as_unknown_as_a_missing_one() {
    let vault = filtered_vault().unwrap();
    let seen = Some(&["joedocs"][..]);
    for (hidden, missing) in [
        ("project:infra", "project:infrx"),
        ("-project:infra", "-project:infrx"),
        ("project:inf redis", "project:inx redis"),
    ] {
        let (hidden, missing) = (
            refused(&vault, hidden, seen).unwrap(),
            refused(&vault, missing, seen).unwrap(),
        );
        let same = |text: &str| text.replace("infra", "?").replace("infrx", "?");
        assert_eq!(
            same(&hidden).replace("inf", "?"),
            same(&missing).replace("inx", "?")
        );
        assert!(hidden.contains("Projects: joedocs."), "{hidden}");
    }
}

#[test]
fn a_long_list_of_values_is_cut_short() {
    let mut vault = vault().unwrap();
    for n in 0..30_u8 {
        let key = format!("P{}{}", char::from(b'A' + n / 6), char::from(b'A' + n % 6));
        vault
            .store
            .add_project(&format!("project-{n:02}"), &key, None)
            .unwrap();
    }
    let message = refused(&vault, "project:nowhere", None).unwrap();
    assert!(
        message.contains(", project-17, and 12 more. To search"),
        "{message}"
    );
}
