//! Drives the store through a document's whole life against a temporary
//! vault and real git, then checks the vault, the history and the index
//! agree, including when a file is edited behind the store's back.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::FixedClock;
use joedocs::document::front_matter::{Fields, parse};
use joedocs::history::{Commit, GitCli, History as _};
use joedocs::store::{
    Actor, Error, KeyScope, ListRequest, NewDocument, Paths, Replacement, Settings, Sort, Store,
    Update,
};
use serde_json::json;
use tempfile::TempDir;

fn open(root: &Path) -> Result<Store, Error> {
    let paths = Paths {
        home: root.join("vault"),
        state_dir: root.join("state"),
    };
    let git = GitCli::new(paths.git_dir(), &paths.home);
    Store::init(&paths, &git)?;
    Store::open(
        paths,
        Settings::from_config(&Config::default()),
        Box::new(git),
        Arc::new(FixedClock::at(1_793_000_000)),
    )
}

/// `git log` of the history, newest first, as `subject|action|revision`.
fn log(root: &Path) -> std::io::Result<Vec<String>> {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(root.join("state/history.git"))
        .args([
            "log",
            "--format=%s|%(trailers:key=JoeDocs-Action,valueonly,separator=)|%(trailers:key=JoeDocs-Revision,valueonly,separator=)",
        ])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Every file under `dir`, relative to it and sorted.
fn vault_files(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_owned(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                pending.push((entry.path(), format!("{name}/")));
            } else {
                files.push(name);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn fields(value: &serde_json::Value) -> Fields {
    value
        .as_object()
        .map(|map| map.clone().into_iter().collect())
        .unwrap_or_default()
}

#[test]
fn a_document_lifecycle_is_recorded_in_files_history_and_index() {
    let root = TempDir::new().unwrap();
    let mut store = open(root.path()).unwrap();
    store.add_project("joedocs", "JD", Some("JoeDocs")).unwrap();
    let laptop = Actor::new("laptop", "claude-code");
    let desktop = Actor::new("desktop", "codex");

    let created = store
        .create(
            &laptop,
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("specs".into()),
                title: "Search query language".into(),
                content: "# Grammar\n\n```mermaid\nflowchart LR\n  a --> b\n```\n".into(),
                front_matter: fields(&json!({"tags": ["search"]})),
                ..NewDocument::default()
            },
        )
        .unwrap();
    store
        .update(
            &desktop,
            Update {
                id: created.id.clone(),
                content: "# Grammar v2\n".into(),
                expected_revision: 1,
                summary: Some("rewrite".into()),
                ..Update::default()
            },
        )
        .unwrap();
    store
        .rename(&laptop, &created.id, "Search syntax", Some(2))
        .unwrap();
    let changed = store
        .change_front_matter(
            &laptop,
            &created.id,
            &fields(&json!({"status": "approved", "approved_by": "joel"})),
            &[],
            Some(3),
        )
        .unwrap();
    assert_eq!(changed.path, "joedocs/specs/Search syntax.md");

    let file = std::fs::read_to_string(root.path().join("vault").join(&changed.path)).unwrap();
    let parsed = parse(&file).unwrap();
    assert_eq!(parsed.body, "# Grammar v2\n");
    let fm = &parsed.fields;
    assert_eq!(fm["id"], json!("JD-1"));
    assert_eq!(fm["revision"], json!(4));
    assert_eq!(fm["status"], json!("approved"));
    assert_eq!(fm["created_by"], json!("laptop"));
    assert_eq!(fm["aliases"], json!(["Search query language"]));
    assert_eq!(fm["approved_by"], json!("joel"));

    for version in 1..=4 {
        let fetched = store.get(&created.id, Some(version)).unwrap();
        assert_eq!(fetched.revision.revision, version);
        let at_version = parse(&fetched.markdown).unwrap();
        assert_eq!(at_version.fields["revision"], json!(version));
    }
    assert!(
        store
            .get(&created.id, Some(1))
            .unwrap()
            .markdown
            .contains("```mermaid\nflowchart LR\n  a --> b\n```\n"),
        "fenced blocks are kept as written"
    );

    store
        .archive(&desktop, &created.id, "replaced by the plan")
        .unwrap();
    assert_eq!(
        log(root.path()).unwrap(),
        [
            "Archive JD-1: replaced by the plan|archive|5",
            "Change front matter of JD-1|front_matter|4",
            "Rename JD-1: Search query language → Search syntax|rename|3",
            "Update JD-1: rewrite|update|2",
            "Create JD-1: Search query language|create|1",
        ]
    );
    let listing = store
        .list(&ListRequest {
            project: "joedocs".into(),
            doc_type: None,
            status: None,
            sort: Sort::default(),
            start: 1,
            limit: 10,
        })
        .unwrap();
    assert_eq!(listing.total, 0);
    assert_eq!(
        vault_files(&root.path().join("vault")).unwrap(),
        Vec::<String>::new(),
        "the vault holds only live documents"
    );
}

#[test]
fn a_file_edited_behind_the_stores_back_blocks_writes_but_not_reads() {
    let root = TempDir::new().unwrap();
    let mut store = open(root.path()).unwrap();
    store.add_project("joedocs", "JD", None).unwrap();
    let actor = Actor::new("laptop", "claude-code");
    let created = store
        .create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Plan".into(),
                content: "v1\n".into(),
                ..NewDocument::default()
            },
        )
        .unwrap();
    let path = root.path().join("vault").join(&created.path);
    std::fs::write(&path, "rewritten in Obsidian\n").unwrap();

    let err = store
        .update(
            &actor,
            Update {
                id: created.id.clone(),
                content: "v2\n".into(),
                expected_revision: 1,
                ..Update::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, Error::Integrity { .. }), "{err}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "rewritten in Obsidian\n"
    );
    assert_eq!(log(root.path()).unwrap().len(), 1);
    assert!(
        store
            .get(&created.id, None)
            .unwrap()
            .markdown
            .ends_with("---\nv1\n")
    );
}

/// JD-1, a multi-file plan with the sub-files `notes` and `clean`,
/// committed as release 0.7.0 wrote it: no `JoeDocs-Status-Changed`
/// trailer, and custom `status_changed` and `status_changed_by` keys in its
/// main file and `notes`. Then the index is rebuilt from it.
fn legacy_store(root: &Path) -> Result<Store, Box<dyn std::error::Error>> {
    legacy_store_with(
        root,
        "status_changed: \"2026-10-01\"\nstatus_changed_by: someone\n",
    )
}

/// [`legacy_store`], with `main_keys` as the main file's last keys.
fn legacy_store_with(root: &Path, main_keys: &str) -> Result<Store, Box<dyn std::error::Error>> {
    legacy_store_files(root, main_keys, "status_changed_by: another\n")
}

/// [`legacy_store_with`], with `notes_keys` as the `notes` sub-file's keys.
fn legacy_store_files(
    root: &Path,
    main_keys: &str,
    notes_keys: &str,
) -> Result<Store, Box<dyn std::error::Error>> {
    let mut store = open(root)?;
    let home = root.join("vault");
    let folder = "joedocs/plans/Legacy";
    std::fs::create_dir_all(home.join(folder))?;
    let header = "---\ndocument: JD-1\nrevision: 1\nupdated: \"2026-11-01T00:00:00Z\"\n";
    let files = [
        (
            "Legacy.md",
            format!(
                "---\nid: JD-1\ntitle: Legacy\nproject: joedocs\ntype: plans\nstatus: draft\n\
                 revision: 1\ncreated: \"2026-11-01T00:00:00Z\"\ncreated_by: laptop\n\
                 updated: \"2026-11-01T00:00:00Z\"\nupdated_by: laptop\nclient: claude-code\n\
                 {main_keys}---\nBody\n"
            ),
        ),
        ("notes.md", format!("{header}{notes_keys}---\nNotes\n")),
        ("clean.md", format!("{header}---\nClean\n")),
    ];
    let mut paths = Vec::new();
    for (name, text) in files {
        let path = format!("{folder}/{name}");
        std::fs::write(home.join(&path), text)?;
        paths.push(path);
    }
    let git = GitCli::new(root.join("state/history.git"), &home);
    git.commit(&Commit {
        paths,
        author: "laptop".into(),
        at: "2026-11-01T00:00:00Z".parse()?,
        message: "Create JD-1: Legacy\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\n\
                  JoeDocs-Action: create\nJoeDocs-Client: claude-code\n\
                  JoeDocs-File: Legacy.md\nJoeDocs-File: notes.md\nJoeDocs-File: clean.md\n"
            .into(),
    })?;
    store.reindex()?;
    Ok(store)
}

/// JD-128 AMD01-D-02 (JD-129 MAJ-02): a write to a file that holds a
/// legacy `status_changed` or `status_changed_by` is refused on
/// `front_matter`, naming the key and the fix, and writes nothing; a file
/// without one can still be written.
#[test]
fn a_write_to_a_file_with_a_legacy_key_is_refused() {
    let dir = TempDir::new().unwrap();
    let mut store = legacy_store(dir.path()).unwrap();
    let before = (
        log(dir.path()).unwrap(),
        vault_files(&dir.path().join("vault")).unwrap(),
    );
    let refused = |error: Error, place: &str, key: &str| match error {
        Error::Invalid { field, message } => {
            assert_eq!(field, "front_matter");
            assert!(
                message.contains(&format!("{place} holds \"{key}\"")),
                "{message}"
            );
            assert!(
                message.contains("`joedocs front-matter check --fix`"),
                "{message}"
            );
            assert!(message.contains(&format!("\"x_{key}\"")), "{message}");
        }
        other => panic!("{other}"),
    };
    let actor = Actor::new("laptop", "claude-code");
    let main = Update {
        id: "JD-1".into(),
        content: "New body\n".into(),
        expected_revision: 1,
        ..Update::default()
    };
    refused(
        store.update(&actor, main).unwrap_err(),
        "JD-1",
        "status_changed",
    );
    let status = fields(&json!({"status": "review"}));
    refused(
        store
            .change_front_matter(&actor, "JD-1", &status, &[], Some(1))
            .unwrap_err(),
        "JD-1",
        "status_changed",
    );
    refused(
        store.archive(&actor, "JD-1", "done").unwrap_err(),
        "JD-1",
        "status_changed",
    );
    let edit = [Replacement {
        old: "Notes".into(),
        new: "More notes".into(),
    }];
    refused(
        store
            .edit_file(&actor, "JD-1", "notes", &edit, Some(1), None)
            .unwrap_err(),
        "JD-1 file notes",
        "status_changed_by",
    );
    assert_eq!(
        (
            log(dir.path()).unwrap(),
            vault_files(&dir.path().join("vault")).unwrap()
        ),
        before,
        "nothing was written"
    );
    let edit = [Replacement {
        old: "Clean".into(),
        new: "Still clean".into(),
    }];
    store
        .edit_file(&actor, "JD-1", "clean", &edit, Some(1), None)
        .unwrap();
}

/// Archives JD-1 of [`legacy_store`] as release 0.7.0 did (its files
/// removed in one commit, with no refusal for its legacy keys), then
/// rebuilds the index.
fn archive_as_0_7_0(root: &Path, store: &mut Store) -> Result<(), Box<dyn std::error::Error>> {
    let folder = "joedocs/plans/Legacy";
    let mut paths = Vec::new();
    for name in ["Legacy.md", "notes.md", "clean.md"] {
        let path = format!("{folder}/{name}");
        std::fs::remove_file(root.join("vault").join(&path))?;
        paths.push(path);
    }
    std::fs::remove_dir(root.join("vault").join(folder))?;
    let git = GitCli::new(root.join("state/history.git"), root.join("vault"));
    git.commit(&Commit {
        paths,
        author: "laptop".into(),
        at: "2026-11-02T00:00:00Z".parse()?,
        message: "Archive JD-1: done\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 2\n\
                  JoeDocs-Action: archive\nJoeDocs-Client: claude-code\n\
                  JoeDocs-File: Legacy.md\nJoeDocs-File: notes.md\nJoeDocs-File: clean.md\n"
            .into(),
    })?;
    store.reindex()?;
    Ok(())
}

/// JD-128 AMD02-REQ-05 (JD-129 round 2 R2-MED-01): unarchiving a document
/// archived by release 0.7.0 keeps its legacy keys under their `x_` names
/// (AMD02-D-02): the main file's, since that revision holds no stamp, and
/// the sub-file's. It can then be written.
#[test]
fn unarchiving_a_legacy_document_keeps_its_old_keys() {
    let dir = TempDir::new().unwrap();
    let mut store = legacy_store(dir.path()).unwrap();
    archive_as_0_7_0(dir.path(), &mut store).unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store.unarchive(&actor, "JD-1").unwrap();
    let main = store.get("JD-1", None).unwrap().markdown;
    assert!(
        main.contains("x_status_changed: \"2026-10-01\"\nx_status_changed_by: someone\n"),
        "{main}"
    );
    assert!(!main.contains("\nstatus_changed"), "no stamp: {main}");
    let notes = store.get_file("JD-1", "notes", None).unwrap().markdown;
    assert!(
        notes.contains("\nx_status_changed_by: another\n"),
        "{notes}"
    );
    assert!(!notes.contains("\nstatus_changed_by"), "{notes}");
    let set = fields(&json!({"x_next": 1}));
    store
        .change_front_matter(&actor, "JD-1", &set, &[], None)
        .unwrap();
}

/// JD-128 AMD02-REQ-05: restoring a multi-file document's revision from
/// release 0.7.0, after `--fix`, keeps its legacy keys under their `x_`
/// names, in the main file and in a sub-file.
#[test]
fn restoring_a_legacy_revision_of_a_multi_file_document_keeps_its_old_keys() {
    let dir = TempDir::new().unwrap();
    let mut store = legacy_store(dir.path()).unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store
        .fix_front_matter_keys(&actor, Some("joedocs"))
        .unwrap();
    let set = fields(&json!({"x_next": 1}));
    store
        .change_front_matter(&actor, "JD-1", &set, &[], None)
        .unwrap();
    store
        .restore_version(&actor, "JD-1", 1, None, None)
        .unwrap();
    let main = store.get("JD-1", None).unwrap().markdown;
    assert!(
        main.contains("x_status_changed: \"2026-10-01\"\nx_status_changed_by: someone\n"),
        "{main}"
    );
    assert!(!main.contains("x_next"), "{main}");
    let notes = store.get_file("JD-1", "notes", None).unwrap().markdown;
    assert!(
        notes.contains("\nx_status_changed_by: another\n"),
        "{notes}"
    );
}

/// JD-128 AMD02-REQ-05: restoring a single-file document's revision from
/// release 0.7.0 keeps its legacy key under its free name (AMD02-D-01):
/// the revision held `x_status_changed` too, so both values come back.
#[test]
fn restoring_a_legacy_revision_of_a_single_file_document_keeps_both_values() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let home = dir.path().join("vault");
    std::fs::create_dir_all(home.join("joedocs/plans")).unwrap();
    let path = "joedocs/plans/Single.md";
    std::fs::write(
        home.join(path),
        "---\nid: JD-1\ntitle: Single\nproject: joedocs\ntype: plans\nstatus: draft\n\
         revision: 1\ncreated: \"2026-11-01T00:00:00Z\"\ncreated_by: laptop\n\
         updated: \"2026-11-01T00:00:00Z\"\nupdated_by: laptop\nclient: claude-code\n\
         status_changed: \"2026-10-01\"\nx_status_changed: taken\n---\nBody\n",
    )
    .unwrap();
    let git = GitCli::new(dir.path().join("state/history.git"), &home);
    git.commit(&Commit {
        paths: vec![path.into()],
        author: "laptop".into(),
        at: "2026-11-01T00:00:00Z".parse().unwrap(),
        message: "Create JD-1: Single\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\n\
                  JoeDocs-Action: create\nJoeDocs-Client: claude-code\n"
            .into(),
    })
    .unwrap();
    store.reindex().unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store
        .fix_front_matter_keys(&actor, Some("joedocs"))
        .unwrap();
    let set = fields(&json!({"x_next": 1}));
    store
        .change_front_matter(&actor, "JD-1", &set, &[], None)
        .unwrap();
    store
        .restore_version(&actor, "JD-1", 1, None, None)
        .unwrap();
    let restored = store.get("JD-1", None).unwrap().markdown;
    assert!(
        restored.contains("x_status_changed_2: \"2026-10-01\"\nx_status_changed: taken\n"),
        "{restored}"
    );
    assert!(!restored.contains("x_next"), "{restored}");
}

/// JD-128 AMD02-REQ-02 (JD-129 round 2 MAJ-02): a main file's
/// `status_changed` or `status_changed_by` from release 0.7.0 that is a
/// number, a boolean or a list is a legacy key too: the server never stamps
/// one, so a write is refused rather than dropping it, and writes nothing.
#[test]
fn a_legacy_key_that_is_not_a_string_refuses_a_write() {
    for (keys, key) in [
        ("status_changed: 3\n", "status_changed"),
        ("status_changed_by: false\n", "status_changed_by"),
        ("status_changed:\n- a\n", "status_changed"),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = legacy_store_with(dir.path(), keys).unwrap();
        let before = log(dir.path()).unwrap();
        let actor = Actor::new("laptop", "claude-code");
        let main = Update {
            id: "JD-1".into(),
            content: "New body\n".into(),
            expected_revision: 1,
            ..Update::default()
        };
        match store.update(&actor, main).unwrap_err() {
            Error::Invalid { field, message } => {
                assert_eq!(field, "front_matter", "{keys}");
                assert!(
                    message.contains(&format!("JD-1 holds \"{key}\"")),
                    "{message}"
                );
            }
            other => panic!("{keys}: {other}"),
        }
        assert_eq!(log(dir.path()).unwrap(), before, "{keys}: nothing written");
    }
}

/// JD-131: a second handle on the store commits a project key file that
/// makes `alias` an old name, after `store` has read (and cached) its key
/// list.
fn alias_from_another_handle(
    root: &Path,
    store: &Store,
    alias: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    store.key_list(Some("joedocs"))?;
    let mut other = open(root)?;
    let file = format!("version = 1\n[keys.moved]\ndescription = \"m\"\naliases = [\"{alias}\"]\n");
    other.write_key_file(
        &Actor::new("cli", "cli"),
        KeyScope::Project("joedocs"),
        &file,
        0,
        None,
    )?;
    Ok(())
}

/// JD-131: restoring a single-file revision chooses the legacy key's name
/// from the key rules in force when it writes, a key file committed by
/// another handle included.
#[test]
fn a_single_file_restore_names_legacy_keys_by_the_rules_in_force() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let home = dir.path().join("vault");
    std::fs::create_dir_all(home.join("joedocs/plans")).unwrap();
    let path = "joedocs/plans/Single.md";
    std::fs::write(
        home.join(path),
        "---\nid: JD-1\ntitle: Single\nproject: joedocs\ntype: plans\nstatus: draft\n\
         revision: 1\ncreated: \"2026-11-01T00:00:00Z\"\ncreated_by: laptop\n\
         updated: \"2026-11-01T00:00:00Z\"\nupdated_by: laptop\nclient: claude-code\n\
         status_changed: \"2026-10-01\"\nx_status_changed: taken\n---\nBody\n",
    )
    .unwrap();
    let git = GitCli::new(dir.path().join("state/history.git"), &home);
    git.commit(&Commit {
        paths: vec![path.into()],
        author: "laptop".into(),
        at: "2026-11-01T00:00:00Z".parse().unwrap(),
        message: "Create JD-1: Single\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\n\
                  JoeDocs-Action: create\nJoeDocs-Client: claude-code\n"
            .into(),
    })
    .unwrap();
    store.reindex().unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store
        .fix_front_matter_keys(&actor, Some("joedocs"))
        .unwrap();
    let set = fields(&json!({"x_next": 1}));
    store
        .change_front_matter(&actor, "JD-1", &set, &[], None)
        .unwrap();
    alias_from_another_handle(dir.path(), &store, "x_status_changed_2").unwrap();
    store
        .restore_version(&actor, "JD-1", 1, None, None)
        .unwrap();
    let restored = store.get("JD-1", None).unwrap().markdown;
    assert!(
        restored.contains("x_status_changed_3: \"2026-10-01\"\nx_status_changed: taken\n"),
        "{restored}"
    );
}

/// JD-131: restoring a folder's revision names its legacy keys by the
/// rules in force when it writes.
#[test]
fn a_folder_restore_names_legacy_keys_by_the_rules_in_force() {
    let dir = TempDir::new().unwrap();
    let mut store = legacy_store(dir.path()).unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store
        .fix_front_matter_keys(&actor, Some("joedocs"))
        .unwrap();
    let set = fields(&json!({"x_next": 1}));
    store
        .change_front_matter(&actor, "JD-1", &set, &[], None)
        .unwrap();
    alias_from_another_handle(dir.path(), &store, "x_status_changed").unwrap();
    store
        .restore_version(&actor, "JD-1", 1, None, None)
        .unwrap();
    let main = store.get("JD-1", None).unwrap().markdown;
    assert!(
        main.contains("x_status_changed_2: \"2026-10-01\"\nx_status_changed_by: someone\n"),
        "{main}"
    );
}

/// JD-131: unarchiving names the legacy keys by the rules in force when it
/// writes.
#[test]
fn unarchiving_names_legacy_keys_by_the_rules_in_force() {
    let dir = TempDir::new().unwrap();
    let mut store = legacy_store(dir.path()).unwrap();
    archive_as_0_7_0(dir.path(), &mut store).unwrap();
    alias_from_another_handle(dir.path(), &store, "x_status_changed").unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store.unarchive(&actor, "JD-1").unwrap();
    let main = store.get("JD-1", None).unwrap().markdown;
    assert!(
        main.contains("x_status_changed_2: \"2026-10-01\"\nx_status_changed_by: someone\n"),
        "{main}"
    );
}

/// JD-130: restoring one sub-file to a revision that holds a legacy key
/// brings it back under its free name, as a folder restore does, keeping
/// both values when its `x_` name is taken; the file can then be written.
#[test]
fn restoring_one_sub_file_converts_its_legacy_keys() {
    let dir = TempDir::new().unwrap();
    let mut store = legacy_store_files(
        dir.path(),
        "",
        "status_changed_by: another\nx_status_changed_by: taken\n",
    )
    .unwrap();
    let actor = Actor::new("laptop", "claude-code");
    store
        .fix_front_matter_keys(&actor, Some("joedocs"))
        .unwrap();
    let edit = [Replacement {
        old: "Notes".into(),
        new: "Newer notes".into(),
    }];
    store
        .edit_file(&actor, "JD-1", "notes", &edit, None, None)
        .unwrap();
    store.restore_file(&actor, "JD-1", "notes", 1).unwrap();
    let notes = store.get_file("JD-1", "notes", None).unwrap().markdown;
    assert!(
        notes.contains("\nx_status_changed_by_2: another\nx_status_changed_by: taken\n"),
        "{notes}"
    );
    assert!(!notes.contains("\nstatus_changed_by"), "{notes}");
    assert!(notes.contains("\nNotes\n"), "{notes}");
    let edit = [Replacement {
        old: "Notes".into(),
        new: "Notes again".into(),
    }];
    store
        .edit_file(&actor, "JD-1", "notes", &edit, None, None)
        .unwrap();
}

/// The links table's rows, as `source | file | comment | kind | target |
/// target document | target file`, and each sub-file's heading.
fn link_rows(root: &Path) -> Result<(Vec<String>, Vec<String>), Box<dyn std::error::Error>> {
    let conn = joedocs::db::open(&root.join("state/joedocs.db"))?;
    let mut stmt = conn.prepare(
        "SELECT l.document_id, coalesce(f.path, '-'), coalesce(c.number, '-'), l.kind, l.target,
                coalesce(l.target_document, '-'), coalesce(l.target_file, '-')
         FROM doc_links l
         LEFT JOIN document_files f ON f.id = l.file_id
         LEFT JOIN comments c ON c.id = l.comment_id
         ORDER BY l.document_id, l.file_id, l.comment_id, l.id",
    )?;
    let links = stmt
        .query_map([], |r| {
            let mut parts = Vec::new();
            for i in 0..7 {
                parts.push(match r.get_ref(i)? {
                    rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                    other => other.as_str().unwrap_or_default().to_owned(),
                });
            }
            Ok(parts.join(" | "))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut stmt = conn.prepare(
        "SELECT path || ': ' || coalesce(heading, '-') FROM document_files
         WHERE archived_at IS NULL ORDER BY path",
    )?;
    let headings = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok((links, headings))
}

/// JD-138 STEP-02: every write that changes a live file's body or a
/// comment writes its links in the same transaction, and every sub-file
/// write its first heading.
#[test]
fn every_write_keeps_the_links_table_and_headings_current() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    store.add_project("joedocs", "JD", Some("JoeDocs")).unwrap();
    let new = |title: &str, content: &str| NewDocument {
        project: "joedocs".into(),
        doc_type: Some("plans".into()),
        title: title.into(),
        content: content.into(),
        ..NewDocument::default()
    };
    store.create(&actor(), new("Target", "Target\n")).unwrap();
    store
        .create(
            &actor(),
            new(
                "Source",
                "See [[Target]], JD-1 and ((JD-1r1)).\n\n`JD-1` and\n\n```\n((JD-1))\n```\n",
            ),
        )
        .unwrap();
    let (links, _) = link_rows(dir.path()).unwrap();
    assert_eq!(
        links,
        [
            "JD-2 | - | - | wiki | Target | - | -",
            "JD-2 | - | - | id | JD-1 | JD-1 | -",
            "JD-2 | - | - | quick | JD-1 | JD-1 | -",
        ]
    );

    // Editing replaces them.
    store
        .update(
            &actor(),
            Update {
                id: "JD-2".into(),
                // Hidden text and a tag link nothing (JD-138 AMD01-REQ-03),
                // nor does a sub-file reference formatting splits (AMD01-REQ-06).
                content: "Only ((JD-1-1)) now. %%((JD-1))%% #JD-1 ((JD-1/notes/_x_))\n".into(),
                expected_revision: 1,
                ..Update::default()
            },
        )
        .unwrap();
    assert_eq!(
        link_rows(dir.path()).unwrap().0,
        ["JD-2 | - | - | quick | JD-1 | JD-1 | -"]
    );

    // A sub-file: its links, with the target file as written, and its
    // heading, set on create, change and rename.
    store
        .create_file(
            &actor(),
            &joedocs::store::NewFile {
                document_id: "JD-1".into(),
                file: "amendments/01-fixes".into(),
                content: "Intro\n\n# Amendment 01 - *Fixes*\n\nOn ((JD-2/AMD01)).\n".into(),
                ..joedocs::store::NewFile::default()
            },
        )
        .unwrap();
    let (links, headings) = link_rows(dir.path()).unwrap();
    assert!(
        links.contains(&"JD-1 | amendments/01-fixes | - | quick | JD-2 | JD-2 | AMD01".to_owned()),
        "{links:?}"
    );
    assert_eq!(headings, ["amendments/01-fixes: Amendment 01 - Fixes"]);
    store
        .update_file(
            &actor(),
            "JD-1",
            "amendments/01-fixes",
            "# Fixed\n\nJD-2\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    store
        .rename_file(
            &actor(),
            "JD-1",
            "amendments/01-fixes",
            "amendments/01-done",
            None,
        )
        .unwrap();
    let (links, headings) = link_rows(dir.path()).unwrap();
    assert!(
        links.contains(&"JD-1 | amendments/01-done | - | id | JD-2 | JD-2 | -".to_owned()),
        "{links:?}"
    );
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(headings, ["amendments/01-done: Fixed"]);
}

/// JD-138 STEP-02: a comment's links follow it through an edit, a removal
/// and a restore, and archiving a file or a document drops its rows.
#[test]
fn comments_and_archives_keep_the_links_table_current() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    store.add_project("joedocs", "JD", Some("JoeDocs")).unwrap();
    for (title, content) in [("Target", "Target\n"), ("Source", "Only ((JD-1-1)) now.\n")] {
        store
            .create(
                &actor(),
                NewDocument {
                    project: "joedocs".into(),
                    doc_type: Some("plans".into()),
                    title: title.into(),
                    content: content.into(),
                    ..NewDocument::default()
                },
            )
            .unwrap();
    }
    store
        .create_file(
            &actor(),
            &joedocs::store::NewFile {
                document_id: "JD-1".into(),
                file: "amendments/01-done".into(),
                content: "# Fixed\n\nJD-2\n".into(),
                ..joedocs::store::NewFile::default()
            },
        )
        .unwrap();

    // A comment: added, edited, removed and restored, with its number.
    let author = actor().with_key("k1");

    store
        .add_comment(
            &author,
            &joedocs::store::NewComment {
                document_id: "JD-1",
                content: "See ((JD-2/notes)).",
                reply_to: None,
            },
        )
        .unwrap();
    let in_comment = "JD-1 | - | 1 | quick | JD-2 | JD-2 | notes".to_owned();
    assert!(link_rows(dir.path()).unwrap().0.contains(&in_comment));
    store
        .edit_comment(&author, "JD-1-1", "Now [[Source]].")
        .unwrap();
    let edited = "JD-1 | - | 1 | wiki | Source | - | -".to_owned();
    let (links, _) = link_rows(dir.path()).unwrap();
    assert!(
        links.contains(&edited) && !links.contains(&in_comment),
        "{links:?}"
    );
    let admin = Actor::new("ops", "joedocs-cli");
    store.remove_comment(&admin, "JD-1-1", "off topic").unwrap();
    assert!(!link_rows(dir.path()).unwrap().0.contains(&edited));
    store.restore_comment(&admin, "JD-1-1").unwrap();
    assert!(link_rows(dir.path()).unwrap().0.contains(&edited));

    // Archiving a file or a document drops its rows; unarchiving brings
    // them back.
    store
        .archive_file(&actor(), "JD-1", "amendments/01-done", None, Some("done"))
        .unwrap();
    let (links, headings) = link_rows(dir.path()).unwrap();
    assert_eq!(links.iter().filter(|l| l.contains("01-done")).count(), 0);
    assert_eq!(headings, Vec::<String>::new());
    store.archive(&actor(), "JD-1", "done").unwrap();
    assert_eq!(
        link_rows(dir.path()).unwrap().0,
        ["JD-2 | - | - | quick | JD-1 | JD-1 | -"]
    );
    store.unarchive(&actor(), "JD-1").unwrap();
    assert!(link_rows(dir.path()).unwrap().0.contains(&edited));
}

fn actor() -> Actor {
    Actor::new("laptop", "claude-code")
}
