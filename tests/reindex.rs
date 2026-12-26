//! `reindex` rebuilds the index from the history: identically after normal
//! use, after a write whose database step was lost, and after losing the
//! database altogether.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::FixedClock;
use joedocs::document::front_matter::Fields;
use joedocs::history::{Commit, GitCli, History as _};
use joedocs::store::{
    Actor, Error, MoveOptions, NewComment, NewDocument, NewFile, Paths, RenameOptions, Settings,
    Store, Update,
};
use rusqlite::types::ValueRef;
use serde_json::json;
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

fn open(root: &Path) -> Result<Store, Error> {
    let paths = paths(root);
    Store::init(&paths, &git(root))?;
    Store::open(
        paths,
        Settings::from_config(&Config::default()),
        Box::new(git(root)),
        Arc::new(FixedClock::at(1_793_000_000)),
    )
}

fn actor() -> Actor {
    Actor::new("laptop", "claude-code")
}

fn update(id: &str, content: &str, expected: u64) -> Update {
    Update {
        id: id.into(),
        content: content.into(),
        expected_revision: expected,
        ..Update::default()
    }
}

/// Two projects and four documents with every kind of change, one archived.
fn populate(store: &mut Store) -> TestResult<()> {
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.add_project("infra", "IN", None)?;
    for (project, title) in [
        ("joedocs", "Plan"),
        ("joedocs", "Idea"),
        ("infra", "Cache"),
        ("joedocs", "Note"),
    ] {
        store.create(
            &actor(),
            NewDocument {
                project: project.into(),
                doc_type: Some("plans".into()),
                title: title.into(),
                content: format!("{title} body\n"),
                front_matter: [("tags".to_owned(), json!(["a", "b"]))]
                    .into_iter()
                    .collect::<Fields>(),
                summary: Some(format!("first {title}")),
                ..NewDocument::default()
            },
        )?;
    }
    store.update(&actor(), update("JD-1", "Plan v2\n", 1))?;
    store.rename(&actor(), "JD-1", "Plan renamed", Some(2))?;
    let set: Fields = [("x_owner".to_owned(), json!("joel"))]
        .into_iter()
        .collect();
    store.change_front_matter(&actor(), "JD-2", &set, &[], None)?;
    store.archive(&actor(), "JD-3", "superseded by IN-1")?;
    Ok(())
}

fn db_files(root: &Path) -> [PathBuf; 3] {
    let db = paths(root).db();
    let with = |suffix: &str| PathBuf::from(format!("{}{suffix}", db.display()));
    [db.clone(), with("-wal"), with("-shm")]
}

/// Every index table, as text, for comparing two states.
fn snapshot(root: &Path) -> TestResult<Vec<String>> {
    let conn = joedocs::db::open(&paths(root).db())?;
    let mut lines = Vec::new();
    for (table, sql) in [
        ("projects", "SELECT * FROM projects ORDER BY id"),
        ("documents", "SELECT * FROM documents ORDER BY id"),
        (
            "revisions",
            "SELECT * FROM revisions ORDER BY document_id, revision",
        ),
        (
            "doc_fields",
            "SELECT * FROM doc_fields ORDER BY document_id, key, value, file_id",
        ),
        (
            "doc_fts",
            "SELECT rowid, title, body FROM doc_fts ORDER BY rowid",
        ),
        ("document_files", "SELECT * FROM document_files ORDER BY id"),
        (
            "revision_files",
            "SELECT * FROM revision_files ORDER BY document_id, revision, path",
        ),
        ("meta", "SELECT * FROM meta ORDER BY key"),
        ("comments", "SELECT * FROM comments ORDER BY id"),
        (
            "comment_fts",
            "SELECT rowid, body FROM comment_fts ORDER BY rowid",
        ),
        (
            "doc_links",
            "SELECT document_id, file_id, comment_id, kind, target, target_document, target_file
             FROM doc_links ORDER BY document_id, file_id, comment_id, id",
        ),
    ] {
        let mut stmt = conn.prepare(sql)?;
        let columns = stmt.column_count();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let mut line = table.to_owned();
            for i in 0..columns {
                let value = match row.get_ref(i)? {
                    ValueRef::Text(text) => String::from_utf8_lossy(text).into_owned(),
                    other => format!("{other:?}"),
                };
                line.push_str(" | ");
                line.push_str(&value);
            }
            lines.push(line);
        }
    }
    Ok(lines)
}

#[test]
fn a_rebuilt_index_is_identical() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    assert!(!store.needs_reindex().unwrap());
    let before = snapshot(dir.path()).unwrap();
    assert!(
        before.iter().any(|l| l.starts_with("doc_fts")),
        "{before:?}"
    );

    let report = store.reindex().unwrap();
    assert_eq!(
        (report.documents, report.archived, report.revisions),
        (3, 1, 8)
    );
    assert_eq!(report.skipped_commits, 0);
    assert!(report.projects_created.is_empty() && report.drifted.is_empty());
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert!(!store.needs_reindex().unwrap());
}

#[test]
fn an_index_left_behind_by_an_interrupted_write_catches_up() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    drop(store);
    // The database as it was before the next write reached it.
    let saved: Vec<Option<Vec<u8>>> = db_files(dir.path())
        .iter()
        .map(|f| fs::read(f).ok())
        .collect();
    let mut store = open(dir.path()).unwrap();
    store
        .update(&actor(), update("JD-2", "Idea v2\n", 2))
        .unwrap();
    drop(store);
    for (file, bytes) in db_files(dir.path()).iter().zip(saved) {
        match bytes {
            Some(bytes) => fs::write(file, bytes).unwrap(),
            None => fs::remove_file(file).unwrap_or_default(),
        }
    }

    let mut store = open(dir.path()).unwrap();
    assert!(store.needs_reindex().unwrap());
    let refused = store
        .update(&actor(), update("JD-2", "x\n", 3))
        .unwrap_err();
    assert!(matches!(refused, Error::OutOfSync { .. }), "{refused}");
    assert!(refused.to_string().contains("joedocs reindex"), "{refused}");

    store.reindex().unwrap();
    assert!(!store.needs_reindex().unwrap());
    let fetched = store.get("JD-2", None).unwrap();
    assert_eq!(fetched.document.revision, 3);
    assert!(fetched.markdown.ends_with("---\nIdea v2\n"));
    store
        .update(&actor(), update("JD-2", "Idea v3\n", 3))
        .unwrap();
}

#[test]
fn a_lost_database_is_rebuilt_with_its_projects() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    drop(store);
    for file in db_files(dir.path()) {
        fs::remove_file(file).unwrap_or_default();
    }

    let mut store = open(dir.path()).unwrap();
    assert_eq!(store.projects().unwrap(), Vec::new());
    assert!(store.needs_reindex().unwrap());
    let report = store.reindex().unwrap();
    assert_eq!(
        report.projects_created,
        [
            ("joedocs".to_owned(), "JD".to_owned()),
            ("infra".to_owned(), "IN".to_owned())
        ]
    );
    assert_eq!(report.documents + report.archived, 4);
    let fetched = store.get("JD-1", Some(1)).unwrap();
    assert_eq!(fetched.revision.summary, "Create JD-1: first Plan");
    assert_eq!(
        store.get("JD-1", None).unwrap().document.title,
        "Plan renamed"
    );
    assert!(matches!(store.get("JD-3", None), Err(Error::Archived(_))));

    // Numbering carries on after the highest recovered ID.
    let created = store
        .create(
            &actor(),
            NewDocument {
                project: "joedocs".into(),
                title: "After".into(),
                content: "x".into(),
                ..NewDocument::default()
            },
        )
        .unwrap();
    assert_eq!(created.id, "JD-4");
}

#[test]
fn foreign_commits_are_skipped_and_drifted_files_reported() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let home = paths(dir.path()).home;
    fs::write(home.join("stray.md"), "x").unwrap();
    git(dir.path())
        .commit(&Commit {
            paths: vec!["stray.md".into()],
            author: "someone".into(),
            at: jiff::Timestamp::UNIX_EPOCH,
            message: "by hand".into(),
        })
        .unwrap();
    fs::write(home.join("joedocs/plans/Idea.md"), "edited by hand").unwrap();

    assert!(store.needs_reindex().unwrap());
    let report = store.reindex().unwrap();
    assert_eq!(report.skipped_commits, 1);
    assert_eq!(
        report.drifted,
        [("JD-2".to_owned(), "joedocs/plans/Idea.md".to_owned())]
    );
    assert!(!store.needs_reindex().unwrap());
    let refused = store.update(&actor(), update("JD-2", "y", 2)).unwrap_err();
    assert!(matches!(refused, Error::Integrity { .. }), "{refused}");
}

fn commit_raw(root: &Path, message: &str) -> TestResult<()> {
    let home = paths(root).home;
    fs::write(home.join("raw.md"), message)?;
    git(root).commit(&Commit {
        paths: vec!["raw.md".into()],
        author: "someone".into(),
        at: jiff::Timestamp::UNIX_EPOCH,
        message: message.into(),
    })?;
    Ok(())
}

#[test]
fn a_history_that_cannot_be_replayed_leaves_the_index_alone() {
    let cases = [
        (
            "x\n\nJoeDocs-Document: JD-9\nJoeDocs-Revision: 2\nJoeDocs-Action: update\n",
            "JD-9 revision 2 found where revision 1 was expected",
        ),
        (
            "x\n\nJoeDocs-Document: nonsense\nJoeDocs-Revision: 1\nJoeDocs-Action: create\n",
            "nonsense",
        ),
        (
            "x\n\nJoeDocs-Document: JD-9\nJoeDocs-Revision: one\nJoeDocs-Action: create\n",
            "not a number",
        ),
        (
            "x\n\nJoeDocs-Document: JD-9\nJoeDocs-Revision: 1\n",
            "no JoeDocs-Action trailer",
        ),
        (
            "x\n\nJoeDocs-Document: JD-9\nJoeDocs-Revision: 1\nJoeDocs-Action: archive\n",
            "no file for JD-9",
        ),
        (
            "x\n\nJoeDocs-Document: JD-9\nJoeDocs-Revision: 1\nJoeDocs-Action: create\n",
            "front matter",
        ),
        (
            "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 4\nJoeDocs-Action: rename\nJoeDocs-Relinked: JD-2 3\n",
            "does not change joedocs/plans/Idea.md for JD-2",
        ),
        (
            "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 4\nJoeDocs-Action: rename\nJoeDocs-Relinked: JD-2 two\n",
            "JoeDocs-Relinked JD-2 two",
        ),
        (
            "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 4\nJoeDocs-Action: rename\nJoeDocs-Relinked: JD-2 5\n",
            "JD-2 revision 5 found where revision 3 was expected",
        ),
        (
            "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 4\nJoeDocs-Action: rename\nJoeDocs-Relinked-File: JD-2 Idea.md\n",
            "JoeDocs-Relinked-File JD-2 Idea.md names no JoeDocs-Relinked document",
        ),
    ];
    for (message, expected) in cases {
        let dir = TempDir::new().unwrap();
        let mut store = open(dir.path()).unwrap();
        populate(&mut store).unwrap();
        let before = snapshot(dir.path()).unwrap();
        commit_raw(dir.path(), message).unwrap();
        let err = store.reindex().unwrap_err();
        assert!(matches!(err, Error::Rebuild { .. }), "{err}");
        assert!(err.to_string().contains(expected), "{expected}: {err}");
        assert_eq!(snapshot(dir.path()).unwrap(), before, "{expected}");
    }
}

/// JD-84 REQ-02: a history written by a newer release, with a trailer or
/// an action this version does not know, is refused, never rebuilt without
/// what it skipped; `check` reports the same commits.
#[test]
fn a_history_from_a_newer_joedocs_is_refused() {
    let cases = [
        (
            "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 4\nJoeDocs-Action: update\nJoeDocs-Future: x\n",
            "the trailer JoeDocs-Future",
        ),
        (
            "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 4\nJoeDocs-Action: teleport\n",
            "the action teleport",
        ),
        // A commit naming no document is no longer skipped when it carries
        // a JoeDocs trailer: a later release may write such commits.
        (
            "x\n\nJoeDocs-Project: joedocs\n",
            "the trailer JoeDocs-Project",
        ),
    ];
    for (message, expected) in cases {
        let dir = TempDir::new().unwrap();
        let mut store = open(dir.path()).unwrap();
        populate(&mut store).unwrap();
        let before = snapshot(dir.path()).unwrap();
        commit_raw(dir.path(), message).unwrap();
        let err = store.reindex().unwrap_err();
        assert!(matches!(err, Error::Rebuild { .. }), "{err}");
        let text = err.to_string();
        assert!(text.contains(expected), "{expected}: {text}");
        assert!(
            text.contains("use a newer JoeDocs, or restore a backup"),
            "{text}"
        );
        assert_eq!(snapshot(dir.path()).unwrap(), before, "{expected}");

        let report = store.check().unwrap();
        assert_eq!(report.unknown_history.len(), 1, "{report:?}");
        assert!(report.unknown_history[0].contains(expected), "{report:?}");
        assert!(report.problems() >= 1);
    }
}

#[test]
fn trailers_of_other_tools_are_not_refused() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    commit_raw(
        dir.path(),
        "by hand\n\nCo-Authored-By: someone <a@example.com>\n",
    )
    .unwrap();
    let report = store.reindex().unwrap();
    assert_eq!(report.skipped_commits, 1);
    assert_eq!(store.check().unwrap().unknown_history, Vec::<String>::new());
}

fn create(store: &mut Store, title: &str, content: &str, multifile: bool) -> TestResult<String> {
    Ok(store
        .create(
            &actor(),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("notes".into()),
                title: title.into(),
                content: content.into(),
                multifile,
                ..NewDocument::default()
            },
        )?
        .id)
}

fn add_file(store: &mut Store, id: &str, file: &str, content: &str) -> TestResult<()> {
    store.create_file(
        &actor(),
        &NewFile {
            document_id: id.into(),
            file: file.into(),
            content: content.into(),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

#[test]
fn renames_that_rewrote_links_are_replayed() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let relink = RenameOptions {
        rewrite_links: true,
    };
    let linker = create(
        &mut store,
        "Linker",
        "[[Idea]], [[Folder|f]] and [[Note]]\n",
        false,
    )
    .unwrap();
    let folder = create(&mut store, "Folder", "Main [[Idea]]\n", true).unwrap();
    add_file(&mut store, &folder, "items/one", "![[Idea#h]]\n").unwrap();
    add_file(&mut store, &folder, "items/two", "No links\n").unwrap();

    // A single-file document renamed: a single-file and a multi-file
    // document relinked, the latter in its main file and one other file.
    let renamed = store
        .rename_with(&actor(), "JD-2", "Big idea", None, relink)
        .unwrap();
    assert_eq!(renamed.relinked.len(), 2);
    // A multi-file document renamed (its folder moves): a single-file
    // document relinked.
    let renamed = store
        .rename_with(&actor(), &folder, "Folder two", None, relink)
        .unwrap();
    assert_eq!(renamed.relinked.len(), 1);
    // Later changes replay on top.
    store
        .update(&actor(), update(&linker, "Later\n", 3))
        .unwrap();
    store
        .rename_with(
            &actor(),
            "JD-1",
            "Plan again",
            None,
            RenameOptions::default(),
        )
        .unwrap();

    let before = snapshot(dir.path()).unwrap();
    assert!(
        before
            .iter()
            .any(|l| l.starts_with("revisions") && l.contains("| relink |")),
        "{before:?}"
    );
    let report = store.reindex().unwrap();
    assert!(report.drifted.is_empty(), "{report:?}");
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
    let history = store.history(&folder, 1, 10).unwrap();
    let actions: Vec<&str> = history
        .revisions
        .iter()
        .map(|r| r.action.as_str())
        .collect();
    assert_eq!(
        actions,
        ["rename", "relink", "create_file", "create_file", "create"]
    );
}

/// JD-164 STEP-10: a file rename that rewrote quick links names the
/// renamed document's other files in its own `JoeDocs-File` trailers, and
/// each other document as a title rename does.
#[test]
fn file_renames_that_rewrote_links_are_replayed() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let folder = create(&mut store, "Folder", "Main\n", true).unwrap();
    let link = format!("(({folder}/items/one#h))\n");
    add_file(&mut store, &folder, "items/one", &link).unwrap();
    add_file(&mut store, &folder, "items/two", &link).unwrap();
    add_file(&mut store, &folder, "items/three", "No links\n").unwrap();
    store.update(&actor(), update(&folder, &link, 4)).unwrap();
    let linker = create(&mut store, "Linker", &link, true).unwrap();
    add_file(&mut store, &linker, "deep/x", &link).unwrap();
    let relink = RenameOptions {
        rewrite_links: true,
    };
    let renamed = store
        .rename_file_with(&actor(), &folder, "items/one", "items/1", None, relink)
        .unwrap();
    assert_eq!(renamed.relinked.len(), 1);
    // Later changes replay on top.
    store
        .rename_file_with(&actor(), &folder, "items/two", "items/2", None, relink)
        .unwrap();
    store
        .update(&actor(), update(&linker, "Later\n", 3))
        .unwrap();

    let before = snapshot(dir.path()).unwrap();
    let report = store.reindex().unwrap();
    assert!(report.drifted.is_empty(), "{report:?}");
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
    let actions = |id: &str| -> Vec<String> {
        let history = store.history(id, 1, 3).unwrap();
        history.revisions.into_iter().map(|r| r.action).collect()
    };
    assert_eq!(actions(&folder), ["rename", "rename", "update"]);
    assert_eq!(actions(&linker), ["update", "relink", "create_file"]);
}

/// A move with `rewrite_links`: the source and the target name the files
/// rewritten at the move's own revision, the others at a `relink` one.
#[test]
fn file_moves_that_rewrote_links_are_replayed() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let source = create(&mut store, "Folder", "Main\n", true).unwrap();
    let link = format!("(({source}/items/one#h)) (({source}/items/two))\n");
    add_file(&mut store, &source, "items/one", &link).unwrap();
    add_file(&mut store, &source, "items/two", "Two\n").unwrap();
    add_file(&mut store, &source, "items/three", &link).unwrap();
    let target = create(&mut store, "Target", &link, true).unwrap();
    add_file(&mut store, &target, "log", &link).unwrap();
    let linker = create(&mut store, "Linker", &link, true).unwrap();
    let relink = MoveOptions {
        rewrite_links: true,
        ..MoveOptions::default()
    };
    let moved = store
        .move_file_with(&actor(), &source, "items/one", &target, Some("1"), relink)
        .unwrap();
    assert_eq!(moved.relinked.len(), 3);
    // Only the target's links are left to rewrite: the source's are gone.
    store
        .archive_file(&actor(), &source, "items/three", None, None)
        .unwrap();
    store
        .move_file_with(&actor(), &source, "items/two", &target, Some("2"), relink)
        .unwrap();
    store
        .update(&actor(), update(&linker, "Later\n", 3))
        .unwrap();

    let before = snapshot(dir.path()).unwrap();
    let report = store.reindex().unwrap();
    assert!(report.drifted.is_empty(), "{report:?}");
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
    let actions = |id: &str| -> Vec<String> {
        let history = store.history(id, 1, 3).unwrap();
        history.revisions.into_iter().map(|r| r.action).collect()
    };
    assert_eq!(actions(&source), ["move_file", "archive_file", "move_file"]);
    assert_eq!(actions(&target), ["move_file", "move_file", "create_file"]);
    assert_eq!(actions(&linker), ["update", "relink", "relink"]);
}

/// The files a move names as rewritten are part of its two revisions, and
/// are files the commit changes.
#[test]
fn a_move_that_misnames_the_links_it_rewrote_is_refused() {
    for (relinked, expected) in [
        (
            "JoeDocs-Relinked: JD-4 5\n",
            "JoeDocs-Relinked names JD-4 revision 5, not the move's 3",
        ),
        (
            "JoeDocs-Relinked: JD-5 1\n",
            "JoeDocs-Relinked names JD-5 revision 1, not the move's 2",
        ),
        (
            "JoeDocs-Relinked: JD-4 3\n",
            "the commit names none of its files",
        ),
        (
            "JoeDocs-Relinked: JD-4 3\nJoeDocs-Relinked-File: JD-4 Folder.md\n",
            "the commit does not change joedocs/notes/Folder/Folder.md for JD-4",
        ),
        ("", "a move must delete"),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = open(dir.path()).unwrap();
        populate(&mut store).unwrap();
        let source = create(&mut store, "Folder", "Main\n", true).unwrap();
        add_file(&mut store, &source, "one", "One\n").unwrap();
        let target = create(&mut store, "Target", "Main\n", true).unwrap();
        assert_eq!((source.as_str(), target.as_str()), ("JD-4", "JD-5"));
        let before = snapshot(dir.path()).unwrap();
        let message = format!(
            "x\n\nJoeDocs-Document: JD-4\nJoeDocs-Revision: 3\nJoeDocs-Action: move_file\n\
             JoeDocs-File: one.md\nJoeDocs-Target-Document: JD-5\nJoeDocs-Target-Revision: 2\n\
             JoeDocs-Target-File: one.md\n{relinked}"
        );
        commit_raw(dir.path(), &message).unwrap();
        let err = store.reindex().unwrap_err();
        assert!(matches!(err, Error::Rebuild { .. }), "{err}");
        assert!(err.to_string().contains(expected), "{expected}: {err}");
        assert_eq!(snapshot(dir.path()).unwrap(), before, "{expected}");
    }
}

#[test]
fn an_index_from_an_older_build_needs_a_rebuild() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    assert!(!store.needs_reindex().unwrap());
    let conn = joedocs::db::open(&paths(dir.path()).db()).unwrap();
    conn.execute("DELETE FROM meta WHERE key = 'index_format'", [])
        .unwrap();
    assert!(store.needs_reindex().unwrap());
    let report = store.reindex().unwrap();
    assert_eq!(report, joedocs::store::Reindexed::default());
    assert!(!store.needs_reindex().unwrap());
}

/// A note with front matter `front_matter`, single-file or multi-file.
fn create_with(
    store: &mut Store,
    title: &str,
    front_matter: serde_json::Value,
    multifile: bool,
) -> TestResult<String> {
    Ok(store
        .create(
            &actor(),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("notes".into()),
                title: title.into(),
                content: format!("{title}\n"),
                front_matter: serde_json::from_value(front_matter)?,
                multifile,
                ..NewDocument::default()
            },
        )?
        .id)
}

/// JD-124 D-06: a key rename is one commit with a `JoeDocs-Key-Renamed`
/// trailer per document; `reindex` gives each its `front_matter`
/// revision again, with the multi-file document's files.
#[test]
fn key_renames_are_replayed() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let single = create_with(&mut store, "Single", json!({"x_old": "a"}), false).unwrap();
    let folder = create_with(&mut store, "Folder", json!({"x_old": "b"}), true).unwrap();
    store
        .create_file(
            &actor(),
            &NewFile {
                document_id: folder.clone(),
                file: "items/one".into(),
                content: "One\n".into(),
                front_matter: serde_json::from_value(json!({"x_old": "c"})).unwrap(),
                ..NewFile::default()
            },
        )
        .unwrap();
    add_file(&mut store, &folder, "items/two", "Two\n").unwrap();
    let only_file = create(&mut store, "Only file", "Main\n", true).unwrap();
    store
        .create_file(
            &actor(),
            &NewFile {
                document_id: only_file.clone(),
                file: "notes/a".into(),
                content: "A\n".into(),
                front_matter: serde_json::from_value(json!({"x_old": "d"})).unwrap(),
                ..NewFile::default()
            },
        )
        .unwrap();
    let renamed = store
        .rename_front_matter_key(&actor(), "joedocs", "x_old", "x_new")
        .unwrap();
    assert_eq!(renamed.documents.len(), 3);
    // Later changes replay on top.
    store
        .update(&actor(), update(&single, "Later\n", 2))
        .unwrap();

    let before = snapshot(dir.path()).unwrap();
    assert!(
        before
            .iter()
            .any(|l| l.starts_with("revisions") && l.contains("Rename front matter key x_old")),
        "{before:?}"
    );
    let report = store.reindex().unwrap();
    assert!(report.drifted.is_empty(), "{report:?}");
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

/// A `JoeDocs-Key-Renamed` trailer that does not fit the history is
/// refused by `reindex`, naming the commit.
#[test]
fn bad_key_renamed_trailers_are_refused() {
    for (message, words) in [
        (
            "x\n\nJoeDocs-Key-Renamed: JD-1 two\n",
            "JoeDocs-Key-Renamed JD-1 two is not a document ID and a revision",
        ),
        (
            "x\n\nJoeDocs-Key-Renamed: JD-1 9\n",
            "JD-1 revision 9 found",
        ),
        (
            "x\n\nJoeDocs-Key-Renamed: JD-2 3\n",
            "the commit changes no file of JD-2",
        ),
        (
            "x\n\nJoeDocs-Key-Renamed: JD-3 3\n",
            "JD-3 is not a live document",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = open(dir.path()).unwrap();
        populate(&mut store).unwrap();
        let other = paths(dir.path()).home.join("joedocs/plans/Stray.md");
        fs::write(&other, "stray\n").unwrap();
        git(dir.path())
            .commit(&Commit {
                paths: vec!["joedocs/plans/Stray.md".into()],
                author: "admin".into(),
                at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
                message: message.into(),
            })
            .unwrap();
        let error = store.reindex().unwrap_err().to_string();
        assert!(error.contains(words), "{message}: {error}");
    }
}

/// JD-124 D-06: the 0.7.0 conversion is one commit with a
/// `JoeDocs-Converted` trailer (and its `JoeDocs-Converted-Path`) per
/// document; `reindex` gives each its `convert` revision again, and later
/// changes replay on top.
#[test]
fn the_conversion_to_multi_file_is_replayed() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let single = create(&mut store, "Single", "One\n", false).unwrap();
    // A folder named like a single-file document: it converts to
    // `Clash (ID)`.
    create(&mut store, "Clash", "Folder\n", true).unwrap();
    let clash = create(&mut store, "Clash", "File\n", false).unwrap();
    let converted = store.convert_all(&actor()).unwrap();
    let paths: Vec<&str> = converted
        .documents
        .iter()
        .map(|d| d.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "joedocs/plans/Plan renamed/Plan renamed.md".to_owned(),
            "joedocs/plans/Idea/Idea.md".to_owned(),
            "joedocs/notes/Single/Single.md".to_owned(),
            format!("joedocs/notes/Clash ({clash})/Clash ({clash}).md"),
            "infra/plans/Cache/Cache.md".to_owned(),
        ]
    );
    store
        .update(&actor(), update(&single, "Later\n", 2))
        .unwrap();
    add_file(&mut store, &single, "notes/a", "A\n").unwrap();

    let before = snapshot(dir.path()).unwrap();
    assert!(
        before
            .iter()
            .any(|l| l.starts_with("revisions") && l.contains("to multi-file")),
        "{before:?}"
    );
    let report = store.reindex().unwrap();
    assert!(report.drifted.is_empty(), "{report:?}");
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

/// A `JoeDocs-Converted` trailer that does not fit the history is refused
/// by `reindex`, naming the commit.
#[test]
fn bad_converted_trailers_are_refused() {
    for (message, words) in [
        (
            "x\n\nJoeDocs-Converted: JD-1 two\n",
            "JoeDocs-Converted JD-1 two is not a document ID and a revision",
        ),
        (
            "x\n\nJoeDocs-Converted-Path: joedocs/plans/Stray.md\n",
            "JoeDocs-Converted-Path without a JoeDocs-Converted before it",
        ),
        (
            "x\n\nJoeDocs-Converted: JD-1 9\nJoeDocs-Converted-Path: a/b/c/c.md\n",
            "JD-1 revision 9 found",
        ),
        (
            "x\n\nJoeDocs-Converted: JD-1 4\n",
            "no JoeDocs-Converted-Path for JD-1",
        ),
        (
            "x\n\nJoeDocs-Converted: JD-1 4\nJoeDocs-Converted-Path: joedocs/plans/Stray.md\n",
            "a folder's main file, for JD-1",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = open(dir.path()).unwrap();
        populate(&mut store).unwrap();
        let other = paths(dir.path()).home.join("joedocs/plans/Stray.md");
        fs::write(&other, "stray\n").unwrap();
        git(dir.path())
            .commit(&Commit {
                paths: vec!["joedocs/plans/Stray.md".into()],
                author: "admin".into(),
                at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
                message: message.into(),
            })
            .unwrap();
        let error = store.reindex().unwrap_err().to_string();
        assert!(error.contains(words), "{message}: {error}");
    }
}

/// The problems `check` finds besides the single-file documents this
/// test's store has, as a store from before 0.7.0 does: the upgrade
/// converts them (JD-124 REQ-12), and `check` names any left.
fn legacy_problems(report: &joedocs::store::CheckReport) -> usize {
    report.problems() - report.single_file.len()
}

/// The store with the key check off, so a test can write keys the list
/// refuses.
fn open_unchecked(root: &Path) -> Result<Store, Error> {
    let paths = paths(root);
    Store::init(&paths, &git(root))?;
    let mut config = Config::default();
    config.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off;
    Store::open(
        paths,
        Settings::from_config(&config),
        Box::new(git(root)),
        Arc::new(FixedClock::at(1_793_000_000)),
    )
}

/// JD-128 D-11: a key fix is one commit per project with a
/// `JoeDocs-Keys-Fixed` trailer per document; `reindex` gives each its
/// `front_matter` revision again, with the multi-file document's files,
/// and later changes replay on top.
#[test]
fn key_fixes_are_replayed() {
    let dir = TempDir::new().unwrap();
    let mut store = open_unchecked(dir.path()).unwrap();
    populate(&mut store).unwrap();
    let single = create_with(&mut store, "Single", json!({"legacy": "a"}), false).unwrap();
    let folder = create_with(&mut store, "Folder", json!({}), true).unwrap();
    store
        .create_file(
            &actor(),
            &NewFile {
                document_id: folder.clone(),
                file: "items/one".into(),
                content: "One\n".into(),
                front_matter: serde_json::from_value(json!({"stray": "c"})).unwrap(),
                ..NewFile::default()
            },
        )
        .unwrap();
    add_file(&mut store, &folder, "items/two", "Two\n").unwrap();
    let fixed = store.fix_front_matter_keys(&actor(), None).unwrap();
    assert_eq!(fixed.iter().map(|p| p.documents.len()).sum::<usize>(), 2);
    let revision = store.history(&single, 1, 1).unwrap().document.revision;
    store
        .update(&actor(), update(&single, "Later\n", revision))
        .unwrap();

    let before = snapshot(dir.path()).unwrap();
    assert!(
        before
            .iter()
            .any(|l| l.starts_with("revisions") && l.contains("Fix front matter keys in project")),
        "{before:?}"
    );
    let report = store.reindex().unwrap();
    assert!(report.drifted.is_empty(), "{report:?}");
    assert_eq!(snapshot(dir.path()).unwrap(), before);
}

/// A `JoeDocs-Keys-Fixed` trailer that does not fit the history is
/// refused by `reindex`, naming the commit.
#[test]
fn bad_keys_fixed_trailers_are_refused() {
    for (message, words) in [
        (
            "x\n\nJoeDocs-Keys-Fixed: JD-1 two\n",
            "JoeDocs-Keys-Fixed JD-1 two is not a document ID and a revision",
        ),
        (
            "x\n\nJoeDocs-Keys-Fixed: JD-3 3\n",
            "JD-3 is not a live document",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let mut store = open(dir.path()).unwrap();
        populate(&mut store).unwrap();
        let other = paths(dir.path()).home.join("joedocs/plans/Stray.md");
        fs::write(&other, "stray\n").unwrap();
        git(dir.path())
            .commit(&Commit {
                paths: vec!["joedocs/plans/Stray.md".into()],
                author: "admin".into(),
                at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
                message: message.into(),
            })
            .unwrap();
        let error = store.reindex().unwrap_err().to_string();
        assert!(error.contains(words), "{message}: {error}");
    }
}

/// JD-1, a multi-file plan with the sub-file `notes`, committed as release
/// 0.7.0 wrote it: no `JoeDocs-Status-Changed` trailer, and custom
/// `status_changed` and `status_changed_by` keys in both files.
fn legacy_history(root: &Path) -> TestResult<()> {
    let folder = "joedocs/plans/Legacy";
    let home = paths(root).home;
    fs::create_dir_all(home.join(folder))?;
    let main = format!("{folder}/Legacy.md");
    let notes = format!("{folder}/notes.md");
    fs::write(
        home.join(&main),
        "---\nid: JD-1\ntitle: Legacy\nproject: joedocs\ntype: plans\nstatus: draft\n\
         revision: 1\ncreated: \"2026-11-01T00:00:00Z\"\ncreated_by: laptop\n\
         updated: \"2026-11-01T00:00:00Z\"\nupdated_by: laptop\nclient: claude-code\n\
         status_changed: \"2026-10-01\"\nstatus_changed_by: someone\n---\nBody\n",
    )?;
    fs::write(
        home.join(&notes),
        "---\ndocument: JD-1\nrevision: 1\nupdated: \"2026-11-01T00:00:00Z\"\n\
         status_changed: \"2026-10-02\"\nstatus_changed_by: another\n---\nNotes\n",
    )?;
    git(root).commit(&Commit {
        paths: vec![main, notes],
        author: "laptop".into(),
        at: "2026-11-01T00:00:00Z".parse()?,
        message: "Create JD-1: Legacy\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\n\
                  JoeDocs-Action: create\nJoeDocs-Client: claude-code\n\
                  JoeDocs-File: Legacy.md\nJoeDocs-File: notes.md\n"
            .into(),
    })?;
    Ok(())
}

/// The document's approval provenance columns.
fn stamp_columns(root: &Path, id: &str) -> TestResult<(Option<String>, Option<String>)> {
    let conn = joedocs::db::open(&paths(root).db())?;
    Ok(conn.query_row(
        "SELECT status_changed_at, status_changed_by FROM documents WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// The `JoeDocs-Status-Changed` trailers of each commit, oldest first.
fn stamp_trailers(root: &Path) -> TestResult<Vec<Vec<String>>> {
    Ok(git(root)
        .log()?
        .into_iter()
        .map(|commit| {
            commit
                .trailers
                .into_iter()
                .filter(|(key, _)| key == "JoeDocs-Status-Changed")
                .map(|(_, value)| value)
                .collect()
        })
        .collect())
}

/// JD-128 AMD01-REQ-02 (JD-129 MAJ-02): a history from before the stamp
/// trailer gives no provenance, whatever its files hold; once the fix has
/// kept the old keys as `x_` keys, a real status change stamps, carries the
/// trailer, and survives `reindex`.
#[test]
fn provenance_comes_only_from_stamped_revisions() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    legacy_history(dir.path()).unwrap();
    store.reindex().unwrap();
    assert_eq!(stamp_columns(dir.path(), "JD-1").unwrap(), (None, None));

    let fixed = store
        .fix_front_matter_keys(&Actor::new("admin", "cli"), None)
        .unwrap();
    assert_eq!(fixed[0].documents.len(), 1, "{fixed:?}");
    let main = store.get("JD-1", None).unwrap().markdown;
    assert!(!main.contains("\nstatus_changed"), "no stamp: {main}");
    assert!(
        main.contains("x_status_changed: \"2026-10-01\"\nx_status_changed_by: someone\n"),
        "{main}"
    );
    let notes = store.get_file("JD-1", "notes", None).unwrap().markdown;
    assert!(
        notes.contains("x_status_changed: \"2026-10-02\"\nx_status_changed_by: another\n"),
        "{notes}"
    );
    assert_eq!(stamp_columns(dir.path(), "JD-1").unwrap(), (None, None));

    let status = [("status".to_owned(), json!("review"))]
        .into_iter()
        .collect::<Fields>();
    store
        .change_front_matter(&actor(), "JD-1", &status, &[], Some(2))
        .unwrap();
    let stamp = stamp_columns(dir.path(), "JD-1").unwrap();
    assert_eq!(stamp.1.as_deref(), Some("laptop"));
    assert!(stamp.0.is_some());
    assert_eq!(
        stamp_trailers(dir.path()).unwrap(),
        [vec![], vec![], vec!["JD-1".to_owned()]],
        "only the status change stamps"
    );
    let before = snapshot(dir.path()).unwrap();
    store.reindex().unwrap();
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(stamp_columns(dir.path(), "JD-1").unwrap(), stamp);
}

/// JD-128 AMD01-D-01: creation and every status change carry
/// `JoeDocs-Status-Changed` for the document; a write that keeps the status
/// does not; `reindex` rebuilds the stamp from the latest one.
#[test]
fn every_stamp_carries_the_status_changed_trailer() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    store.add_project("joedocs", "JD", None).unwrap();
    let id = create_with(&mut store, "Stamped", json!({}), true).unwrap();
    store.update(&actor(), update(&id, "changed\n", 1)).unwrap();
    let status = [("status".to_owned(), json!("review"))]
        .into_iter()
        .collect::<Fields>();
    store
        .change_front_matter(&actor(), &id, &status, &[], Some(2))
        .unwrap();
    store
        .restore_version(&actor(), &id, 1, Some(3), None)
        .unwrap();
    let mine = vec![id.clone()];
    assert_eq!(
        stamp_trailers(dir.path()).unwrap(),
        [mine.clone(), vec![], mine.clone(), mine],
        "create, update, status change, restore"
    );
    let stamp = stamp_columns(dir.path(), &id).unwrap();
    let before = snapshot(dir.path()).unwrap();
    store.reindex().unwrap();
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(stamp_columns(dir.path(), &id).unwrap(), stamp);
}

/// A `JoeDocs-Status-Changed` trailer that names another document is
/// refused by `reindex`.
#[test]
fn a_stamp_trailer_for_another_document_is_refused() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    store.add_project("joedocs", "JD", None).unwrap();
    let id = create_with(&mut store, "Stamped", json!({}), false).unwrap();
    let path = store.get(&id, None).unwrap().document.path;
    let file = paths(dir.path()).home.join(&path);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("revision: 1", "revision: 2")).unwrap();
    git(dir.path())
        .commit(&Commit {
            paths: vec![path],
            author: "laptop".into(),
            at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
            message: format!(
                "Update {id}\n\nJoeDocs-Document: {id}\nJoeDocs-Revision: 2\n\
                 JoeDocs-Action: update\nJoeDocs-Status-Changed: JD-9\n"
            ),
        })
        .unwrap();
    let error = store.reindex().unwrap_err().to_string();
    assert!(
        error.contains("JoeDocs-Status-Changed names JD-9, not the commit's document"),
        "{error}"
    );
}

fn comment(store: &mut Store, id: &str, content: &str, reply_to: Option<&str>) -> TestResult<()> {
    store.add_comment(
        &actor().with_key("k1"),
        &NewComment {
            document_id: id,
            content,
            reply_to,
        },
    )?;
    Ok(())
}

/// JD-159 REQ-08: a comment that resolved an attention flag, and the
/// revision that removed it, rebuild to the same rows.
#[test]
fn a_resolved_attention_flag_is_replayed() -> TestResult<()> {
    let dir = TempDir::new()?;
    let mut store = open(dir.path())?;
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let one = create(&mut store, "Plan", "Plan body\n", true)?;
    let mut flag = joedocs::document::front_matter::Fields::new();
    flag.insert("attention".to_owned(), "Which option?".into());
    store.change_front_matter(&actor(), &one, &flag, &[], None)?;
    let shown = joedocs::store::AttentionShown {
        document_id: &one,
        text: "Which option?",
    };
    let person = Actor::new("alice", "joedocs-web").with_user("u1");
    store
        .resolve_attention(&person, &shown, "Option 2.")?
        .cleared?;
    let before = snapshot(dir.path())?;
    store.reindex()?;
    assert_eq!(snapshot(dir.path())?, before);
    assert_eq!(store.attention_text(&one)?, None);
    assert_eq!(store.check()?.problems(), 0);
    Ok(())
}

/// JD-137 STEP-07: comments, and the moves, archive and unarchive that
/// carry them, rebuild to the same rows, numbers and search entries.
#[test]
fn comments_are_replayed_through_moves_and_archives() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    store.add_project("joedocs", "JD", Some("JoeDocs")).unwrap();
    let one = create(&mut store, "Plan", "Plan body\n", true).unwrap();
    let two = create(&mut store, "Other", "Other body\n", true).unwrap();
    add_file(&mut store, &one, "notes", "Notes\n").unwrap();
    comment(&mut store, &one, "First on one.", None).unwrap();
    comment(&mut store, &two, "First on two.", None).unwrap();
    comment(&mut store, &one, "A reply.", Some("JD-1-1")).unwrap();
    store.rename(&actor(), &one, "Renamed", None).unwrap();
    store.move_document(&actor(), &one, "ideas", None).unwrap();
    comment(&mut store, &one, "After the move.", None).unwrap();
    let author = actor().with_key("k1");
    let admin = Actor::new("ops", "joedocs-cli");
    store
        .edit_comment(&author, "JD-1-1", "First, edited.")
        .unwrap();
    store.remove_comment(&admin, "JD-1-2", "off topic").unwrap();
    store.remove_comment(&admin, "JD-1-1", "for now").unwrap();
    store.restore_comment(&admin, "JD-1-1").unwrap();
    store.archive(&actor(), &two, "done").unwrap();
    store.archive(&actor(), &one, "done").unwrap();
    store.unarchive(&actor(), &one).unwrap();
    assert_eq!(store.check().unwrap().problems(), 0);
    let before = snapshot(dir.path()).unwrap();
    assert_eq!(
        before
            .iter()
            .filter(|l| l.starts_with("comments |"))
            .count(),
        4,
        "{before:?}"
    );
    assert_eq!(
        before
            .iter()
            .filter(|l| l.starts_with("comment_fts"))
            .count(),
        2,
        "{before:?}"
    );

    let report = store.reindex().unwrap();
    assert_eq!(report.skipped_commits, 0);
    assert_eq!(snapshot(dir.path()).unwrap(), before);
    assert_eq!(store.check().unwrap().problems(), 0);

    // A lost comments table comes back from the history alone.
    let conn = joedocs::db::open(&paths(dir.path()).db()).unwrap();
    conn.execute_batch(
        "DELETE FROM comment_fts; DELETE FROM comments; UPDATE documents SET last_comment_seq = 0;",
    )
    .unwrap();
    drop(conn);
    store.reindex().unwrap();
    assert_eq!(snapshot(dir.path()).unwrap(), before);
}

/// JD-138 STEP-02: the links table and the sub-files' headings are written
/// by every write and rebuilt to the same rows, and a database from 0.7.1
/// (index format 2, no links) is filled by the rebuild its format asks for.
#[test]
fn links_and_headings_rebuild_identically() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    store.add_project("joedocs", "JD", Some("JoeDocs")).unwrap();
    let one = create(&mut store, "Plan", "# Plan\n\nSee JD-2.\n", true).unwrap();
    let two = create(&mut store, "Other", "Other, see [[Plan]].\n", true).unwrap();
    add_file(
        &mut store,
        &one,
        "amendments/01-fixes",
        "# Amendment 01 - Fixes\n\n((JD-2r1)) and [[Other|it]].\n",
    )
    .unwrap();
    add_file(&mut store, &one, "notes", "No heading, ((JD-2-1)).\n").unwrap();
    add_file(&mut store, &two, "old", "# Old\n\nJD-1\n").unwrap();
    comment(&mut store, &two, "On ((JD-1/amendments/01-fixes)).", None).unwrap();
    comment(&mut store, &two, "And JD-1 again.", None).unwrap();
    store
        .update_file(
            &actor(),
            &one,
            "notes",
            // Hidden text and a tag link nothing, as on the page (JD-138
            // AMD01-REQ-03).
            "# Notes %%draft%%\n\nNow ((JD-2/old)). %%((JD-2))%% #JD-2\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    store
        .archive_file(&actor(), &two, "old", None, Some("gone"))
        .unwrap();
    let admin = Actor::new("ops", "joedocs-cli");
    store.remove_comment(&admin, "JD-2-2", "off topic").unwrap();

    let conn = joedocs::db::open(&paths(dir.path()).db()).unwrap();
    let headings: Vec<(String, Option<String>, Option<String>)> = conn
        .prepare("SELECT path, heading, archived_at FROM document_files ORDER BY id")
        .unwrap()
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let headings: Vec<_> = headings
        .into_iter()
        .map(|(path, heading, archived)| (path, heading, archived.is_some()))
        .collect();
    assert_eq!(
        headings,
        [
            (
                "amendments/01-fixes".to_owned(),
                Some("Amendment 01 - Fixes".to_owned()),
                false
            ),
            ("notes".to_owned(), Some("Notes".to_owned()), false),
            ("old".to_owned(), None, true),
        ]
    );
    let before = snapshot(dir.path()).unwrap();
    let links: Vec<&String> = before
        .iter()
        .filter(|l| l.starts_with("doc_links"))
        .collect();
    assert_eq!(
        links,
        [
            "doc_links | JD-1 | Null | Null | id | JD-2 | JD-2 | Null",
            "doc_links | JD-1 | Integer(1) | Null | quick | JD-2 | JD-2 | Null",
            "doc_links | JD-1 | Integer(1) | Null | wiki | Other | Null | Null",
            "doc_links | JD-1 | Integer(2) | Null | quick | JD-2 | JD-2 | old",
            "doc_links | JD-2 | Null | Null | wiki | Plan | Null | Null",
            "doc_links | JD-2 | Null | Integer(1) | quick | JD-1 | JD-1 | amendments/01-fixes",
        ],
        "{before:?}"
    );

    store.reindex().unwrap();
    assert_eq!(snapshot(dir.path()).unwrap(), before);

    // An index from 0.7.1: no links or headings, and the old format.
    conn.execute_batch(
        "DELETE FROM doc_links; UPDATE document_files SET heading = NULL;
         UPDATE meta SET value = '2' WHERE key = 'index_format';",
    )
    .unwrap();
    drop(conn);
    assert!(store.needs_reindex().unwrap());
    store.reindex().unwrap();
    assert!(!store.needs_reindex().unwrap());
    assert_eq!(snapshot(dir.path()).unwrap(), before);
}
