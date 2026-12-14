//! `Store::check_front_matter_keys` and `Store::fix_front_matter_keys`
//! (JD-128 REQ-08, D-06, D-11): every key the list refuses where it is
//! written is renamed `x_<key>` with its value, in one commit per project;
//! an existing `x_<key>` is skipped and reported; a missing required key
//! is reported, never invented; a file changed by hand refuses the fix.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::FixedClock;
use joedocs::config::FrontMatterKeys;
use joedocs::document::front_matter::Fields;
use joedocs::history::{GitCli, History as _, Logged};
use joedocs::store::{
    Actor, Error, KeyChange, KeyScope, NewDocument, NewFile, Paths, ProjectKeyFix, Settings, Store,
};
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

/// The store, with the key check set to `mode` for its own writes.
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
        store.add_project("tidy", "TD", None)?;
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
    (project, doc_type): (&str, &str),
    title: &str,
    front_matter: Value,
) -> Result<String, Error> {
    Ok(store
        .create(
            &actor(),
            NewDocument {
                project: project.into(),
                doc_type: Some(doc_type.into()),
                title: title.into(),
                content: format!("{title} body\n"),
                front_matter: fields(front_matter),
                multifile: true,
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

/// The fixture, written with the key check off: JD-1 has an unknown key,
/// an old name and a refused value, around keys that are fine, and a file
/// with an unknown key; JD-2 has a refused key whose `x_` name is taken;
/// JD-3 is an issue without its required keys; IN-1 has an unknown key in
/// another project; TD-1 has nothing wrong.
fn fixture(store: &mut Store) -> TestResult<()> {
    let one = create(
        store,
        ("joedocs", "plans"),
        "One",
        json!({"tags": ["a"], "legacy": "kept", "steps_count": 3,
               "related_plan": "JD-9", "build_ready": "maybe", "x_mine": 1}),
    )?;
    add_file(store, &one, "notes/a", json!({"stray": ["one", "two"]}))?;
    create(
        store,
        ("joedocs", "plans"),
        "Two",
        json!({"legacy": "new", "x_legacy": "old"}),
    )?;
    create(store, ("joedocs", "issues"), "Three", json!({}))?;
    create(
        store,
        ("infra", "notes"),
        "Elsewhere",
        json!({"owner_team": "ops"}),
    )?;
    create(store, ("tidy", "notes"), "Fine", json!({"x_ok": true}))?;
    Ok(())
}

/// Each fix as one line: `<ID>[ file <path>] <key>: <change>`.
fn lines(projects: &[ProjectKeyFix]) -> Vec<String> {
    projects
        .iter()
        .flat_map(|project| &project.fixes)
        .map(|fix| {
            let place = match &fix.file {
                Some(file) => format!("{} file {file}", fix.document_id),
                None => fix.document_id.clone(),
            };
            let change = match &fix.change {
                KeyChange::Rename(to) => format!("rename to {to}"),
                KeyChange::Skip(taken) => format!("skip, {taken} is taken"),
                KeyChange::Missing => "missing".to_owned(),
            };
            format!("{place} {}: {change}", fix.key)
        })
        .collect()
}

/// The vault's files and the commit count, to show nothing changed.
fn state(root: &Path) -> TestResult<Vec<String>> {
    let mut found = Vec::new();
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
                found.push(format!("{} {}", path.display(), fs::read_to_string(&path)?));
            }
        }
    }
    found.sort();
    found.push(format!("commits {}", git(root).log()?.len()));
    Ok(found)
}

fn trailers(commit: &Logged, key: &str) -> Vec<String> {
    commit
        .trailers
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .collect()
}

/// The top-level front matter keys of `text`, in order.
fn keys_of(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .take_while(|line| *line != "---")
        .filter(|line| !line.starts_with(['-', ' ']))
        .filter_map(|line| line.split_once(':').map(|(key, _)| key.to_owned()))
        .collect()
}

/// The main file's text of document `id`.
fn main_text(store: &Store, id: &str) -> TestResult<String> {
    Ok(store.get(id, None)?.markdown)
}

const EXPECTED: [&str; 7] = [
    "JD-1 legacy: rename to x_legacy",
    "JD-1 related_plan: rename to x_related_plan",
    "JD-1 build_ready: rename to x_build_ready",
    "JD-1 file notes/a stray: rename to x_stray",
    "JD-2 legacy: skip, x_legacy is taken",
    "IN-1 owner_team: rename to x_owner_team",
    "",
];

#[test]
fn the_dry_run_lists_each_problem_and_its_change_and_writes_nothing() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    fixture(&mut store).unwrap();
    let before = state(dir.path()).unwrap();

    let all = store.check_front_matter_keys(None).unwrap();
    let found = lines(&all);
    for want in EXPECTED.iter().filter(|line| !line.is_empty()) {
        assert!(found.contains(&(*want).to_owned()), "{want}: {found:#?}");
    }
    for key in ["kind", "severity", "repository", "found_in", "reported_by"] {
        assert!(
            found.contains(&format!("JD-3 {key}: missing")),
            "{key}: {found:#?}"
        );
    }
    assert_eq!(found.len(), 6 + 5, "{found:#?}");
    // Each problem carries the key list's message; projects without a
    // problem are left out; nothing was written.
    let jd1 = &all[0].fixes[0];
    assert!(jd1.problem.contains("not a front matter key"), "{jd1:?}");
    let names: Vec<&str> = all.iter().map(|p| p.project.as_str()).collect();
    assert_eq!(names, ["infra", "joedocs"]);
    assert!(all.iter().all(|p| p.documents.is_empty()));
    assert_eq!(state(dir.path()).unwrap(), before);

    let one = store.check_front_matter_keys(Some("infra")).unwrap();
    assert_eq!(lines(&one), ["IN-1 owner_team: rename to x_owner_team"]);
    assert_eq!(store.check_front_matter_keys(Some("tidy")).unwrap(), []);
    assert!(matches!(
        store.check_front_matter_keys(Some("nope")),
        Err(Error::ProjectNotFound(_))
    ));
}

#[test]
fn the_fix_renames_refused_keys_in_place_in_one_commit_per_project() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    fixture(&mut store).unwrap();
    let commits = git(dir.path()).log().unwrap().len();
    let jd2 = main_text(&store, "JD-2").unwrap();
    let jd1 = main_text(&store, "JD-1").unwrap();

    let fixed = store.fix_front_matter_keys(&actor(), None).unwrap();
    assert_eq!(
        lines(&fixed),
        lines(&store_dry_run_of_fixture().unwrap()),
        "the fix does what the dry run said"
    );
    let log = git(dir.path()).log().unwrap();
    assert_eq!(log.len(), commits + 2, "one commit per project with a fix");
    let subjects: Vec<&str> = log[commits..].iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(
        subjects,
        [
            "Fix front matter keys in project infra",
            "Fix front matter keys in project joedocs"
        ]
    );
    assert_eq!(trailers(&log[commits], "JoeDocs-Keys-Fixed"), ["IN-1 2"]);
    assert_eq!(
        trailers(&log[commits + 1], "JoeDocs-Keys-Fixed"),
        ["JD-1 3"]
    );
    assert_eq!(trailers(&log[commits + 1], "JoeDocs-Client"), ["cli"]);
    let documents: Vec<(String, u64)> = fixed
        .iter()
        .flat_map(|p| &p.documents)
        .map(|d| (d.document_id.clone(), d.revision))
        .collect();
    assert_eq!(documents, [("IN-1".into(), 2), ("JD-1".into(), 3)]);

    // The values and the order are kept; keys that were fine, and the
    // server's, are untouched.
    let one = main_text(&store, "JD-1").unwrap();
    let renamed: Vec<String> = keys_of(&jd1)
        .into_iter()
        .map(|key| match key.as_str() {
            "legacy" | "related_plan" | "build_ready" => format!("x_{key}"),
            _ => key,
        })
        .collect();
    assert_eq!(keys_of(&one), renamed, "{one}");
    for line in [
        "x_legacy: kept",
        "x_related_plan: JD-9",
        "x_build_ready: maybe",
        "status: draft",
        "title: One",
    ] {
        assert!(one.contains(line), "{line}: {one}");
    }
    let file = store.get_file("JD-1", "notes/a", None).unwrap().markdown;
    assert!(file.contains("x_stray:\n- one\n- two\n"), "{file}");
    // A skipped document is not written.
    assert_eq!(main_text(&store, "JD-2").unwrap(), jd2);
    let history = store.history("JD-1", 1, 1).unwrap();
    assert_eq!(history.revisions[0].action, "front_matter");
    assert_eq!(
        history.revisions[0].summary,
        "Fix front matter keys in project joedocs"
    );

    // Afterwards only what was skipped or is missing is left.
    let left = lines(&store.check_front_matter_keys(None).unwrap());
    assert_eq!(left.len(), 1 + 5, "{left:#?}");
    assert!(left.contains(&"JD-2 legacy: skip, x_legacy is taken".to_owned()));
    drop(store);
    let store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
    let report = store.check().unwrap();
    assert_eq!(report.key_problems.len(), 6, "{:#?}", report.key_problems);
    assert!(report.drifted.is_empty(), "{report:?}");
}

/// The dry run of the fixture, on a store of its own.
fn store_dry_run_of_fixture() -> TestResult<Vec<ProjectKeyFix>> {
    let dir = TempDir::new()?;
    let mut store = open_in(dir.path(), FrontMatterKeys::Off)?;
    fixture(&mut store)?;
    Ok(store.check_front_matter_keys(None)?)
}

#[test]
fn the_fix_of_one_project_leaves_the_others() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    fixture(&mut store).unwrap();
    let infra = main_text(&store, "IN-1").unwrap();
    let commits = git(dir.path()).log().unwrap().len();
    let fixed = store
        .fix_front_matter_keys(&actor(), Some("joedocs"))
        .unwrap();
    assert_eq!(fixed.len(), 1);
    assert_eq!(git(dir.path()).log().unwrap().len(), commits + 1);
    assert_eq!(main_text(&store, "IN-1").unwrap(), infra);
    // Nothing to fix: no commit.
    let none = store.fix_front_matter_keys(&actor(), Some("tidy")).unwrap();
    assert_eq!(none, []);
    assert_eq!(git(dir.path()).log().unwrap().len(), commits + 1);
}

#[test]
fn a_file_changed_by_hand_refuses_the_fix_and_nothing_is_written() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    fixture(&mut store).unwrap();
    // A file of the last project fixed, so an earlier project's commit
    // would show if the fix wrote anything before checking every file.
    let path = paths(dir.path()).home.join("tidy/notes/Fine/Fine.md");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace("Fine body", "Edited by hand")).unwrap();
    let before = state(dir.path()).unwrap();
    let result = store.fix_front_matter_keys(&actor(), None);
    assert!(matches!(result, Err(Error::Integrity { .. })), "{result:?}");
    assert_eq!(state(dir.path()).unwrap(), before);
}

// --- JD-128 amendment 01: the fix plan checks the keys as they will be ----------

/// An issue that is valid but for its `severity`, written with the check off.
fn huge_issue(store: &mut Store) -> Result<String, Error> {
    create(
        store,
        ("joedocs", "issues"),
        "Huge",
        json!({"kind": "bug", "severity": "huge", "repository": "o/r",
               "found_in": "0.7.0", "reported_by": "user"}),
    )
}

/// AMD01-REQ-07 (JD-129 MED-04): a required key the fix renames away is
/// reported missing, in the dry run and in the fix's result, and the next
/// check agrees.
#[test]
fn a_required_key_the_fix_renames_away_is_reported_missing() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    huge_issue(&mut store).unwrap();
    let want = [
        "JD-1 severity: rename to x_severity",
        "JD-1 severity: missing",
    ];
    let planned = store.check_front_matter_keys(None).unwrap();
    assert_eq!(lines(&planned), want);
    assert!(
        planned[0].fixes[1].problem.contains("is required"),
        "{:?}",
        planned[0].fixes[1]
    );
    let fixed = store.fix_front_matter_keys(&actor(), None).unwrap();
    assert_eq!(lines(&fixed), want);
    assert_eq!(fixed[0].documents.len(), 1);
    let after = store.check_front_matter_keys(None).unwrap();
    assert_eq!(lines(&after), ["JD-1 severity: missing"]);
    assert!(
        main_text(&store, "JD-1")
            .unwrap()
            .contains("x_severity: huge")
    );
}

/// AMD01-REQ-08 (JD-129 MED-05): an `x_` key that would be too long, or
/// that is an old name in the key list, is not used: the key is skipped
/// with the reason and keeps its value. A 62-character key still fits.
#[test]
fn an_unusable_x_name_is_skipped_with_the_reason() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    let file = "version = 1\n[keys.colour]\ndescription = \"A colour\"\naliases = [\"x_shade\"]\n";
    store
        .write_key_file(&actor(), joedocs::store::KeyScope::Server, file, 0, None)
        .unwrap();
    let [k62, k63, k64] = [62, 63, 64].map(|n| "k".repeat(n));
    let mut front_matter = serde_json::Map::new();
    for key in [&k62, &k63, &k64] {
        front_matter.insert(key.clone(), json!(key.len()));
    }
    front_matter.insert("shade".into(), json!("dark"));
    create(
        &mut store,
        ("joedocs", "notes"),
        "Long",
        Value::Object(front_matter),
    )
    .unwrap();
    let planned = store.check_front_matter_keys(None).unwrap();
    let change = |key: &str| {
        planned[0]
            .fixes
            .iter()
            .find(|fix| fix.key == key)
            .map(|fix| (fix.change.clone(), fix.unusable.clone()))
    };
    assert_eq!(
        change(&k62),
        Some((KeyChange::Rename(format!("x_{k62}")), None))
    );
    for key in [&k63, &k64] {
        let (skip, why) = change(key).unwrap();
        assert_eq!(skip, KeyChange::Skip(format!("x_{key}")));
        assert!(why.unwrap().contains("would not be a key name"), "{key}");
    }
    let (skip, why) = change("shade").unwrap();
    assert_eq!(skip, KeyChange::Skip("x_shade".into()));
    assert_eq!(
        why.as_deref(),
        Some("x_shade is an old name for colour here; rename it by hand")
    );
    store.fix_front_matter_keys(&actor(), None).unwrap();
    let text = main_text(&store, "JD-1").unwrap();
    assert!(text.contains(&format!("x_{k62}: 62")), "{text}");
    assert!(text.contains(&format!("\n{k63}: 63")), "{text}");
    assert!(text.contains(&format!("\n{k64}: 64")), "{text}");
    assert!(text.contains("\nshade: dark"), "{text}");
}

// --- JD-128 amendment 01: left-out key files block the fix ----------------------

/// Commits a server key file as an older release could have written it
/// (one the current rules refuse: it lists the server key
/// `status_changed`), beside the valid key `owner_team`, then reindexes.
fn left_out_server_file(root: &Path, store: &mut Store) -> TestResult<()> {
    let text = "version = 1\n[keys.owner_team]\ndescription = \"The team\"\n\
                [keys.status_changed]\ndescription = \"When\"\n";
    fs::write(paths(root).home.join(".joedocs.toml"), text)?;
    git(root).commit(&joedocs::history::Commit {
        paths: vec![".joedocs.toml".into()],
        author: "admin".into(),
        at: jiff::Timestamp::from_second(1_793_000_100)?,
        message: "Update .joedocs.toml\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n".into(),
    })?;
    store.reindex()?;
    Ok(())
}

/// AMD01-REQ-10 (JD-129 MED-07): while a committed key file is left out of
/// the key list, the check reports it, offers no rename of the keys it
/// lists, and the fix writes nothing for the projects it covers.
#[test]
fn a_left_out_key_file_is_reported_and_blocks_the_fix() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    create(
        &mut store,
        ("infra", "notes"),
        "Team",
        json!({"owner_team": "ops", "stray": 1}),
    )
    .unwrap();
    left_out_server_file(dir.path(), &mut store).unwrap();
    let planned = store.check_front_matter_keys(Some("infra")).unwrap();
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].fixes, [], "nothing offered: {planned:?}");
    assert_eq!(planned[0].left_out.len(), 1, "{planned:?}");
    assert!(
        planned[0].left_out[0].starts_with(".joedocs.toml: left out of the key list: "),
        "{planned:?}"
    );
    let before = state(dir.path()).unwrap();
    let fixed = store.fix_front_matter_keys(&actor(), None).unwrap();
    assert!(
        fixed
            .iter()
            .all(|p| p.documents.is_empty() && !p.left_out.is_empty())
    );
    assert_eq!(state(dir.path()).unwrap(), before, "nothing was written");
    assert!(
        main_text(&store, "IN-1")
            .unwrap()
            .contains("\nowner_team: ops")
    );
}

/// Commits JD-1 in project `joedocs` as release 0.7.0 wrote it (no
/// `JoeDocs-Status-Changed` trailer), its main file holding `main_keys`
/// and its sub-file `notes` the custom `status_changed` and
/// `status_changed_by`, then reindexes.
fn legacy_plan(root: &Path, store: &mut Store, main_keys: &str) -> TestResult<()> {
    let folder = "joedocs/plans/Legacy";
    let home = paths(root).home;
    fs::create_dir_all(home.join(folder))?;
    let main = format!("{folder}/Legacy.md");
    let notes = format!("{folder}/notes.md");
    fs::write(
        home.join(&main),
        format!(
            "---\nid: JD-1\ntitle: Legacy\nproject: joedocs\ntype: plans\nstatus: draft\n\
             revision: 1\ncreated: \"2026-11-01T00:00:00Z\"\ncreated_by: laptop\n\
             updated: \"2026-11-01T00:00:00Z\"\nupdated_by: laptop\nclient: claude-code\n\
             {main_keys}---\nBody\n"
        ),
    )?;
    fs::write(
        home.join(&notes),
        "---\ndocument: JD-1\nrevision: 1\nupdated: \"2026-11-01T00:00:00Z\"\n\
         status_changed: \"2026-10-02\"\nstatus_changed_by: another\nx_kept: 1\n---\nNotes\n",
    )?;
    git(root).commit(&joedocs::history::Commit {
        paths: vec![main, notes],
        author: "laptop".into(),
        at: "2026-11-01T00:00:00Z".parse()?,
        message: "Create JD-1: Legacy\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\n\
                  JoeDocs-Action: create\nJoeDocs-Client: claude-code\n\
                  JoeDocs-File: Legacy.md\nJoeDocs-File: notes.md\n"
            .into(),
    })?;
    store.reindex()?;
    Ok(())
}

/// What the fix does about each key, as `file key change`.
fn changes(planned: &[ProjectKeyFix]) -> Vec<String> {
    planned
        .iter()
        .flat_map(|p| &p.fixes)
        .map(|f| {
            format!(
                "{} {} {:?}",
                f.file.as_deref().unwrap_or("main"),
                f.key,
                f.change
            )
        })
        .collect()
}

/// JD-128 AMD01-D-02 (JD-129 MAJ-02): the check reports the legacy
/// `status_changed` and `status_changed_by` of a main file and of a
/// sub-file, and the fix keeps their values as `x_` keys in place.
#[test]
fn legacy_approval_keys_are_reported_and_kept_as_x_keys() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    legacy_plan(
        dir.path(),
        &mut store,
        "status_changed: \"2026-10-01\"\nstatus_changed_by: someone\n",
    )
    .unwrap();
    let planned = store.check_front_matter_keys(Some("joedocs")).unwrap();
    let renamed = |file: &str, key: &str| format!("{file} {key} Rename(\"x_{key}\")");
    let wanted = [
        renamed("main", "status_changed"),
        renamed("main", "status_changed_by"),
        renamed("notes", "status_changed"),
        renamed("notes", "status_changed_by"),
    ];
    assert_eq!(changes(&planned)[..4], wanted, "{planned:?}");
    assert!(
        planned[0].fixes[0]
            .problem
            .contains("from before JoeDocs 0.7.1"),
        "{planned:?}"
    );

    let fixed = store
        .fix_front_matter_keys(&actor(), Some("joedocs"))
        .unwrap();
    assert_eq!(fixed[0].documents.len(), 1, "{fixed:?}");
    let main = store.get("JD-1", None).unwrap().markdown;
    assert!(!main.contains("\nstatus_changed"), "{main}");
    assert!(
        main.contains("x_status_changed: \"2026-10-01\"\nx_status_changed_by: someone\n"),
        "{main}"
    );
    let notes = store.get_file("JD-1", "notes", None).unwrap().markdown;
    assert!(
        notes.contains(
            "x_status_changed: \"2026-10-02\"\nx_status_changed_by: another\nx_kept: 1\n"
        ),
        "in place: {notes}"
    );
    let again = store.check_front_matter_keys(Some("joedocs")).unwrap();
    assert!(
        !changes(&again)
            .iter()
            .any(|c| c.contains(" status_changed")),
        "{again:?}"
    );
}

/// JD-128 AMD02-REQ-04 (JD-129 round 2 R2-MED-02), was AMD01-D-02's skip:
/// a main file whose legacy key's `x_` name is taken moves it to the next
/// free name (AMD02-D-01), `x_status_changed_2`, shown in the dry run.
/// Both values survive, and the next ordinary edit succeeds.
#[test]
fn a_legacy_key_whose_x_name_is_taken_moves_to_the_next_free_name() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    legacy_plan(
        dir.path(),
        &mut store,
        "status_changed: \"2026-10-01\"\nstatus_changed_by: someone\n\
         x_status_changed: taken\n",
    )
    .unwrap();
    let planned = store.check_front_matter_keys(Some("joedocs")).unwrap();
    let main: Vec<_> = planned[0]
        .fixes
        .iter()
        .filter(|f| f.file.is_none())
        .collect();
    assert_eq!(main.len(), 2, "{planned:?}");
    assert_eq!(
        main[0].change,
        KeyChange::Rename("x_status_changed_2".into()),
        "{planned:?}"
    );
    assert_eq!(
        main[1].change,
        KeyChange::Rename("x_status_changed_by".into())
    );
    assert!(main.iter().all(|f| f.unusable.is_none()), "{planned:?}");
    store
        .fix_front_matter_keys(&actor(), Some("joedocs"))
        .unwrap();
    let fixed = store.get("JD-1", None).unwrap().markdown;
    assert!(
        fixed.contains(
            "x_status_changed_2: \"2026-10-01\"\nx_status_changed_by: someone\n\
             x_status_changed: taken\n"
        ),
        "both kept, in place: {fixed}"
    );
    let notes = store.get_file("JD-1", "notes", None).unwrap().markdown;
    assert!(notes.contains("x_status_changed_by: another\n"), "{notes}");
    let set = fields(json!({"x_next": 1}));
    store
        .change_front_matter(&actor(), "JD-1", &set, &[], None)
        .unwrap();
    let next = store.get("JD-1", None).unwrap().markdown;
    assert!(
        next.contains("x_status_changed_2: \"2026-10-01\"\n"),
        "{next}"
    );
    assert!(next.contains("x_status_changed: taken\n"), "{next}");
}

/// JD-128 AMD02-REQ-02 (JD-129 round 2 MAJ-02): an unstamped main file's
/// `status_changed` or `status_changed_by` that is a number, a boolean or a
/// list is a legacy key too. A write is refused; the fix keeps it, type and
/// value, as an `x_` key; then the next edit succeeds.
#[test]
fn a_legacy_value_of_any_type_is_refused_and_kept() {
    for (keys, kept) in [
        ("status_changed: 3\n", "x_status_changed: 3\n"),
        ("status_changed_by: true\n", "x_status_changed_by: true\n"),
        (
            "status_changed:\n- a\n- 2\n",
            "x_status_changed:\n- a\n- 2\n",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
        legacy_plan(dir.path(), &mut store, keys).unwrap();
        let set = fields(json!({"x_next": 1}));
        let refused = store
            .change_front_matter(&actor(), "JD-1", &set, &[], None)
            .unwrap_err();
        assert!(
            matches!(
                refused,
                Error::Invalid {
                    field: "front_matter",
                    ..
                }
            ),
            "{keys}: {refused}"
        );
        store
            .fix_front_matter_keys(&actor(), Some("joedocs"))
            .unwrap();
        let fixed = store.get("JD-1", None).unwrap().markdown;
        assert!(fixed.contains(kept), "{keys}: {fixed}");
        store
            .change_front_matter(&actor(), "JD-1", &set, &[], None)
            .unwrap();
        let next = store.get("JD-1", None).unwrap().markdown;
        assert!(next.contains(kept), "{keys}: {next}");
    }
}

/// JD-128 AMD02-REQ-03 (JD-129 round 2 R2-LOW-01): a legacy key between two
/// custom keys keeps its place when the fix renames it.
#[test]
fn a_renamed_legacy_key_keeps_its_place() {
    let dir = TempDir::new().unwrap();
    let mut store = open_in(dir.path(), FrontMatterKeys::Off).unwrap();
    legacy_plan(
        dir.path(),
        &mut store,
        "x_first: 1\nstatus_changed: \"2026-10-01\"\nx_last: 2\n",
    )
    .unwrap();
    store
        .fix_front_matter_keys(&actor(), Some("joedocs"))
        .unwrap();
    let fixed = store.get("JD-1", None).unwrap().markdown;
    assert!(
        fixed.contains("x_first: 1\nx_status_changed: \"2026-10-01\"\nx_last: 2\n"),
        "{fixed}"
    );
}

// --- JD-137 amendment 01: a reserved file pattern in a committed key file ------

/// A key file as 0.7.1 could have committed it: a required key for specs,
/// a file pattern starting with `~` (reserved from 0.7.2) and another
/// pattern.
const RESERVED_PATTERN: &str = "version = 1\n\
    [types.specs.keys.owner_team]\nrequired = true\n\
    [types.specs.files.\"~drafts/*\".keys.draft_of]\ndescription = \"A draft\"\n\
    [types.specs.files.\"later/*\".keys.later_of]\ndescription = \"Kept\"\n";

/// Commits `text` as the key file at `path` through the history, as an
/// older release wrote it, then reindexes.
fn committed_key_file(root: &Path, store: &mut Store, path: &str) -> TestResult<()> {
    let full = paths(root).home.join(path);
    if let Some(dir) = full.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(full, RESERVED_PATTERN)?;
    git(root).commit(&joedocs::history::Commit {
        paths: vec![path.into()],
        author: "admin".into(),
        at: jiff::Timestamp::from_second(1_793_000_100)?,
        message: format!("Update {path}\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n"),
    })?;
    store.reindex()?;
    Ok(())
}

/// AMD01-REQ-06 (JD-139 MED-05): a committed key file with a `~` pattern
/// stays in force but for that pattern, which the check reports; writing
/// such a key file is still refused. For the server's file and a project's.
#[test]
fn a_reserved_pattern_leaves_the_rest_of_its_key_file_in_force() {
    for (path, scope) in [
        ("infra/.joedocs.toml", KeyScope::Project("infra")),
        (".joedocs.toml", KeyScope::Server),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = open_in(dir.path(), FrontMatterKeys::Reject).unwrap();
        committed_key_file(dir.path(), &mut store, path).unwrap();
        // The layer is in force: its required key is required.
        let refused = create(&mut store, ("infra", "specs"), "Team", json!({}));
        assert!(
            matches!(&refused, Err(Error::FrontMatterKey { key, .. }) if key == "owner_team"),
            "{path}: {refused:?}"
        );
        let list = store.key_list(Some("infra")).unwrap();
        assert!(
            list.rules_for("specs", Some("later/a"))
                .keys
                .contains_key("later_of"),
            "{path}"
        );
        assert!(
            !list
                .rules_for("specs", Some("~drafts/a"))
                .keys
                .contains_key("draft_of"),
            "{path}"
        );
        create(
            &mut store,
            ("infra", "specs"),
            "Team",
            json!({"owner_team": "ops"}),
        )
        .unwrap();
        // The check reports the pattern, and checks the project's keys.
        let planned = store.check_front_matter_keys(Some("infra")).unwrap();
        assert_eq!(planned.len(), 1, "{path}: {planned:?}");
        assert_eq!(planned[0].left_out, Vec::<String>::new(), "{path}");
        assert_eq!(
            planned[0].reserved_patterns,
            [format!(
                "{path}: file pattern types.specs.files.\"~drafts/*\" left out of the key list: \
                 names starting with `~` are reserved for JoeDocs; remove it from the key file"
            )],
            "{path}"
        );
        // Writing such a key file is still refused.
        let (revision, _) = store.key_file(scope).unwrap();
        let written = store.write_key_file(&actor(), scope, RESERVED_PATTERN, revision, None);
        assert!(
            matches!(&written, Err(Error::Invalid { field: "content", message }) if message.contains('~')),
            "{path}: {written:?}"
        );
    }
}
