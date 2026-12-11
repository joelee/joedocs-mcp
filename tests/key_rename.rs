//! `Store::rename_front_matter_key` (JD-124 REQ-08): a key renamed in
//! every live document and file of a project that has it, in one commit,
//! or refused with nothing changed.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::FixedClock;
use joedocs::config::FrontMatterKeys;
use joedocs::document::front_matter::Fields;
use joedocs::history::{GitCli, History as _, Logged};
use joedocs::store::{Actor, Error, NewDocument, NewFile, Paths, Settings, Store};
use serde_json::{Value, json};
use tempfile::TempDir;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn paths(root: &Path) -> Paths {
    Paths {
        home: root.join("vault"),
        state_dir: root.join("state"),
    }
}

fn git(root: &Path) -> GitCli {
    let paths = paths(root);
    GitCli::new(paths.git_dir(), &paths.home)
}

fn open_in(root: &Path, mode: FrontMatterKeys) -> Result<Store, Error> {
    let paths = paths(root);
    Store::init(&paths, &git(root))?;
    let mut config = Config::default();
    config.documents.front_matter_keys = mode;
    let mut store = Store::open(
        paths,
        Settings::from_config(&config),
        Box::new(git(root)),
        Arc::new(FixedClock::at(1_793_000_000)),
    )?;
    if store.projects()?.is_empty() {
        store.add_project("joedocs", "JD", None)?;
        store.add_project("infra", "IN", None)?;
    }
    Ok(store)
}

fn actor() -> Actor {
    Actor::new("admin", "cli")
}

fn fields(value: Value) -> Fields {
    serde_json::from_value(value).unwrap_or_default()
}

fn create(
    store: &mut Store,
    project: &str,
    title: &str,
    front_matter: Value,
    multifile: bool,
) -> Result<String, Error> {
    Ok(store
        .create(
            &actor(),
            NewDocument {
                project: project.into(),
                doc_type: Some("plans".into()),
                title: title.into(),
                content: format!("{title} body\n"),
                front_matter: fields(front_matter),
                multifile,
                ..NewDocument::default()
            },
        )?
        .id)
}

fn add_file(store: &mut Store, id: &str, file: &str, front_matter: Value) -> Result<(), Error> {
    store.create_file(
        &actor(),
        &NewFile {
            document_id: id.into(),
            file: file.into(),
            content: "File body\n".into(),
            front_matter: fields(front_matter),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

fn last_commit(root: &Path) -> TestResult<Logged> {
    Ok(git(root).log()?.pop().ok_or("no commits")?)
}

fn trailers(commit: &Logged, key: &str) -> Vec<String> {
    commit
        .trailers
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .collect()
}

/// The vault's files and the revision of each of `ids`, to show that a
/// refusal changed nothing.
fn state(root: &Path, store: &Store, ids: &[&str]) -> TestResult<Vec<String>> {
    let mut lines = Vec::new();
    let mut stack = vec![paths(root).home];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                lines.push(format!("{} {}", path.display(), fs::read_to_string(&path)?));
            }
        }
    }
    lines.sort();
    for id in ids {
        lines.push(format!(
            "{id} r{}",
            store.history(id, 1, 1)?.document.revision
        ));
    }
    lines.push(format!("commits {}", git(root).log()?.len()));
    Ok(lines)
}

fn invalid(result: Result<impl std::fmt::Debug, Error>) -> TestResult<(String, String)> {
    match result {
        Err(Error::Invalid { field, message }) => Ok((field.to_owned(), message)),
        other => Err(format!("expected invalid_argument, got {other:?}").into()),
    }
}

#[test]
fn a_key_is_renamed_in_every_file_of_the_project_in_one_commit() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let one = create(
        &mut store,
        "joedocs",
        "One",
        json!({"x_plans": ["JD-9"]}),
        false,
    )
    .unwrap();
    let folder = create(
        &mut store,
        "joedocs",
        "Folder",
        json!({"x_plans": []}),
        true,
    )
    .unwrap();
    add_file(
        &mut store,
        &folder,
        "items/one",
        json!({"x_plans": ["JD-1"]}),
    )
    .unwrap();
    add_file(&mut store, &folder, "items/two", json!({"x_other": 1})).unwrap();
    let only_file = create(&mut store, "joedocs", "Only file", json!({}), true).unwrap();
    add_file(
        &mut store,
        &only_file,
        "notes/a",
        json!({"x_plans": ["JD-2"]}),
    )
    .unwrap();
    let untouched = create(&mut store, "joedocs", "Untouched", json!({}), false).unwrap();
    let elsewhere = create(
        &mut store,
        "infra",
        "Elsewhere",
        json!({"x_plans": []}),
        false,
    )
    .unwrap();
    let archived = create(&mut store, "joedocs", "Gone", json!({"x_plans": []}), false).unwrap();
    store.archive(&actor(), &archived, "old").unwrap();
    let commits = git(dir.path()).log().unwrap().len();
    let revisions: Vec<u64> = [&one, &folder, &only_file]
        .iter()
        .map(|id| store.history(id, 1, 1).unwrap().document.revision)
        .collect();

    let renamed = store
        .rename_front_matter_key(&actor(), "joedocs", "x_plans", "related_plans")
        .unwrap();

    let got: Vec<(String, u64)> = renamed
        .documents
        .iter()
        .map(|d| (d.document_id.clone(), d.revision))
        .collect();
    assert_eq!(
        got,
        [
            (one.clone(), revisions[0] + 1),
            (folder.clone(), revisions[1] + 1),
            (only_file.clone(), revisions[2] + 1),
        ]
    );
    assert_eq!(git(dir.path()).log().unwrap().len(), commits + 1);
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(
        commit.subject,
        "Rename front matter key x_plans to related_plans in project joedocs"
    );
    assert_eq!(
        trailers(&commit, "JoeDocs-Key-Renamed"),
        got.iter()
            .map(|(id, revision)| format!("{id} {revision}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(trailers(&commit, "JoeDocs-Document"), Vec::<String>::new());

    let main = store.get(&one, None).unwrap().markdown;
    assert!(main.contains("related_plans:\n- JD-9"), "{main}");
    assert!(!main.contains("x_plans"), "{main}");
    let file = store.get_file(&folder, "items/one", None).unwrap().markdown;
    assert!(file.contains("related_plans:\n- JD-1"), "{file}");
    let two = store.get_file(&folder, "items/two", None).unwrap().markdown;
    assert!(two.contains("x_other: 1"), "{two}");
    for id in [&untouched, &elsewhere] {
        assert_eq!(store.history(id, 1, 1).unwrap().document.revision, 1);
    }
    let history = store.history(&folder, 1, 1).unwrap();
    let latest = &history.revisions[0];
    assert_eq!(latest.action, "front_matter");
    assert_eq!(latest.summary, commit.subject);
    assert_eq!(latest.author, "admin");
}

#[test]
fn an_old_name_written_before_enforcement_moves_to_the_official_key() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    let id = create(
        &mut store,
        "joedocs",
        "Old",
        json!({"related_plan": ["JD-3"]}),
        false,
    )
    .unwrap();
    drop(store);
    let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let renamed = store
        .rename_front_matter_key(&actor(), "joedocs", "related_plan", "related_plans")
        .unwrap();
    assert_eq!(renamed.documents.len(), 1);
    let main = store.get(&id, None).unwrap().markdown;
    assert!(main.contains("related_plans:\n- JD-3"), "{main}");
}

#[test]
fn a_single_value_moves_to_a_list_key_as_a_one_item_list() {
    // The 0.6.9 review skill wrote one plan ID, `related_plan: JD-31`
    // (JD-124 AMD01-REQ-03).
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    let review = create(
        &mut store,
        "joedocs",
        "Review",
        json!({"related_plan": "JD-31", "x_sources": "https://example.com/a", "x_repo": "o/r", "x_list": ["a"]}),
        false,
    )
    .unwrap();
    drop(store);
    let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let commits = git(dir.path()).log().unwrap().len();
    for (old, new) in [
        ("related_plan", "related_plans"),
        ("x_sources", "sources"),
        ("x_repo", "repository"),
        ("x_list", "x_items"),
    ] {
        store
            .rename_front_matter_key(&actor(), "joedocs", old, new)
            .unwrap();
    }
    assert_eq!(git(dir.path()).log().unwrap().len(), commits + 4);
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-Key-Renamed").len(), 1);
    let main = store.get(&review, None).unwrap().markdown;
    assert!(main.contains("related_plans:\n- JD-31\n"), "{main}");
    assert!(
        main.contains("sources:\n- https://example.com/a\n"),
        "{main}"
    );
    // A string key keeps a string; a list stays the list it was.
    assert!(main.contains("repository: o/r\n"), "{main}");
    assert!(main.contains("x_items:\n- a\n"), "{main}");
}

#[test]
fn a_single_value_that_is_not_an_id_still_refuses_the_rename() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    let good = create(
        &mut store,
        "joedocs",
        "Good",
        json!({"related_plan": "JD-31"}),
        false,
    )
    .unwrap();
    let bad = create(
        &mut store,
        "joedocs",
        "Bad",
        json!({"related_plan": "the big plan"}),
        false,
    )
    .unwrap();
    drop(store);
    let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let ids = [good.as_str(), bad.as_str()];
    let before = state(dir.path(), &store, &ids).unwrap();
    let (field, message) = invalid(store.rename_front_matter_key(
        &actor(),
        "joedocs",
        "related_plan",
        "related_plans",
    ))
    .unwrap();
    assert_eq!(field, "new");
    assert!(message.contains(&bad), "{message}");
    assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);
}

#[test]
fn refusals_change_nothing() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let plain = create(
        &mut store,
        "joedocs",
        "Plain",
        json!({"x_owner": "jo"}),
        false,
    )
    .unwrap();
    let both = create(
        &mut store,
        "joedocs",
        "Both",
        json!({"x_plans": ["JD-1"], "related_plans": ["JD-2"]}),
        false,
    )
    .unwrap();
    let words = create(
        &mut store,
        "joedocs",
        "Words",
        json!({"x_list": "not ids"}),
        false,
    )
    .unwrap();
    let ids = [plain.as_str(), both.as_str(), words.as_str()];
    let before = state(dir.path(), &store, &ids).unwrap();

    let cases: [(&str, &str, &str, &str); 8] = [
        ("x_owner", "colour", "new", "not a front matter key"),
        ("x_plans", "related_plans", "new", "has both"),
        ("x_list", "related_plans", "new", "related_plans"),
        ("x_owner", "status", "new", "JoeDocs writes or validates"),
        ("status", "x_status", "old", "JoeDocs writes or validates"),
        ("x_owner", "x_owner", "new", "the same"),
        ("x_none", "x_some", "old", "no live document"),
        ("x_owner", "", "new", "must not be empty"),
    ];
    for (old, new, field, words) in cases {
        let (got_field, message) =
            invalid(store.rename_front_matter_key(&actor(), "joedocs", old, new)).unwrap();
        assert_eq!(got_field, field, "{old} -> {new}: {message}");
        assert!(message.contains(words), "{old} -> {new}: {message}");
        assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);
    }
    assert!(matches!(
        store.rename_front_matter_key(&actor(), "nope", "x_owner", "x_who"),
        Err(Error::ProjectNotFound(_))
    ));
    assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);
}

#[test]
fn a_rename_to_another_custom_key_needs_no_listing() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let id = create(
        &mut store,
        "joedocs",
        "Plain",
        json!({"x_owner": "jo"}),
        false,
    )
    .unwrap();
    store
        .rename_front_matter_key(&actor(), "joedocs", "x_owner", "x_lead")
        .unwrap();
    let main = store.get(&id, None).unwrap().markdown;
    assert!(main.contains("x_lead: jo"), "{main}");
}
