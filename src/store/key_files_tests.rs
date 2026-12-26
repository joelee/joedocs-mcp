//! Store tests of the key files (JD-124 STEP-02): `<home>/.joedocs.toml`
//! and `<project>/.joedocs.toml`, how they are committed and checked, and
//! the merged key list the store keeps.

use serde_json::json;

use super::super::*;
use super::{Fixture, actor, fields, fixture, git_for, new_doc, read};

const SERVER_FILE: &str = "version = 1\n[keys.team]\ndescription = \"The owning team\"\n";
const PROJECT_FILE: &str =
    "version = 1\n[types.plans.keys.team]\nrequired = true\n[keys.horizon]\ndescription = \"h\"\n";

fn write(
    fx: &mut Fixture,
    scope: KeyScope<'_>,
    content: &str,
    expected: u64,
) -> Result<KeyFileWritten, Error> {
    fx.store
        .write_key_file(&actor(), scope, content, expected, None)
}

#[test]
fn a_server_key_file_has_its_own_revisions_and_commit_shape() {
    let mut fx = fixture();
    assert_eq!(fx.store.key_file(KeyScope::Server).unwrap(), (0, None));
    let first = write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    assert_eq!(first.revision, 1);
    assert_eq!(read(&fx, ".joedocs.toml"), SERVER_FILE);
    let log = git_for(&fx.paths).log().unwrap();
    let last = log.last().unwrap();
    assert_eq!(last.trailer("JoeDocs-Revision"), Some("1"));
    assert_eq!(last.trailer("JoeDocs-Document"), None);
    assert_eq!(last.changes.len(), 1);
    let again = SERVER_FILE.replace("owning", "owner");
    assert_eq!(
        write(&mut fx, KeyScope::Server, &again, 1)
            .unwrap()
            .revision,
        2
    );
    assert_eq!(
        fx.store.key_file(KeyScope::Server).unwrap(),
        (2, Some(again))
    );
    // The project's revisions are not touched.
    assert_eq!(fx.store.project_files("joedocs", None).unwrap().revision, 0);
}

#[test]
fn a_project_key_file_is_a_third_project_file() {
    let mut fx = fixture();
    fx.store
        .write_project_file(
            &actor(),
            &ProjectWrite {
                project: "joedocs",
                file: ProjectFile::Agents,
                content: "Rules\n",
                expected_revision: 0,
                summary: None,
            },
        )
        .unwrap();
    let written = write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 1).unwrap();
    assert_eq!(written.revision, 2);
    assert_eq!(read(&fx, "joedocs/.joedocs.toml"), PROJECT_FILE);
    let files = fx.store.project_files("joedocs", None).unwrap();
    assert_eq!(files.keys.as_deref(), Some(PROJECT_FILE));
    assert_eq!(files.change.unwrap().file, ProjectFile::Keys);
    assert_eq!(
        fx.store.key_file(KeyScope::Project("joedocs")).unwrap(),
        (2, Some(PROJECT_FILE.to_owned()))
    );
}

#[test]
fn tools_cannot_name_the_key_file() {
    assert_eq!(ProjectFile::from_param("KEYS"), None);
    assert_eq!(ProjectFile::from_param("AGENTS"), Some(ProjectFile::Agents));
}

#[test]
fn a_stale_revision_conflicts() {
    let mut fx = fixture();
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    assert!(matches!(
        write(&mut fx, KeyScope::Server, "version = 1\n", 0),
        Err(Error::KeyFileConflict {
            expected: 0,
            current: 1,
            ..
        })
    ));
    write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 0).unwrap();
    assert!(matches!(
        write(&mut fx, KeyScope::Project("joedocs"), "version = 1\n", 0),
        Err(Error::ProjectConflict { .. })
    ));
}

#[test]
fn a_bad_file_is_refused_and_changes_nothing() {
    let mut fx = fixture();
    let commits = git_for(&fx.paths).log().unwrap().len();
    for (text, wanted) in [
        ("version = 1\n[keys", "invalid key file"),
        ("version = 2\n", "version 2"),
        (
            "version = 1\n[keys.x_mine]\ndescription = \"m\"\n",
            "custom keys",
        ),
        (
            "version = 1\n[keys.status]\ndescription = \"s\"\n",
            "reserves",
        ),
        // The alias is a built-in key, so the merged list breaks a rule.
        (
            "version = 1\n[keys.team]\naliases = [\"repository\"]\n",
            "both a key and an alias",
        ),
    ] {
        for scope in [KeyScope::Server, KeyScope::Project("joedocs")] {
            let error = write(&mut fx, scope, text, 0).unwrap_err();
            assert!(
                matches!(&error, Error::Invalid { field, message } if *field == "content" && message.contains(wanted)),
                "{text}: {error}"
            );
        }
    }
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits);
    assert!(!fx.paths.home.join(".joedocs.toml").exists());
    assert!(!fx.paths.home.join("joedocs/.joedocs.toml").exists());
}

#[test]
fn a_project_file_is_checked_against_the_server_file() {
    let mut fx = fixture();
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    let clash = "version = 1\n[keys.owner]\ndescription = \"o\"\naliases = [\"team\"]\n";
    let error = write(&mut fx, KeyScope::Project("joedocs"), clash, 0).unwrap_err();
    assert!(
        error.to_string().contains("both a key and an alias"),
        "{error}"
    );
}

#[test]
fn a_server_file_that_would_leave_a_project_file_out_is_refused() {
    // JD-124 AMD01-REQ-05: the project's file defines `horizon` and makes
    // `team` required on plans; a server alias `horizon` would no longer
    // merge with it, dropping the whole project file.
    let mut fx = fixture();
    write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 0).unwrap();
    let commits = git_for(&fx.paths).log().unwrap().len();
    let clash = "version = 1\n[keys.outlook]\ndescription = \"o\"\naliases = [\"horizon\"]\n";
    let error = write(&mut fx, KeyScope::Server, clash, 0).unwrap_err();
    let Error::Invalid { field, message } = &error else {
        panic!("expected invalid_argument, got {error:?}");
    };
    assert_eq!(*field, "content");
    assert!(message.contains("project joedocs"), "{message}");
    assert!(message.contains("both a key and an alias"), "{message}");
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits);
    assert_eq!(fx.store.key_file(KeyScope::Server).unwrap(), (0, None));
    // The project's file still counts: its required key is enforced.
    let missing = fx.store.create(&actor(), new_doc("No team")).unwrap_err();
    assert!(missing.to_string().contains("team"), "{missing}");
    // A server change that merges with every project file is written.
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    assert_eq!(fx.store.key_file(KeyScope::Server).unwrap().0, 1);
}

#[test]
fn an_unknown_project_is_refused() {
    let mut fx = fixture();
    assert!(matches!(
        write(&mut fx, KeyScope::Project("nope"), SERVER_FILE, 0),
        Err(Error::ProjectNotFound(_))
    ));
}

#[test]
fn a_hand_edit_stops_the_next_write() {
    let mut fx = fixture();
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    std::fs::write(fx.paths.home.join(".joedocs.toml"), "version = 1\n").unwrap();
    assert!(matches!(
        write(&mut fx, KeyScope::Server, "version = 1\n# new\n", 1),
        Err(Error::KeyFileIntegrity { .. })
    ));
    let mut fx = fixture();
    std::fs::write(fx.paths.home.join(".joedocs.toml"), "version = 1\n").unwrap();
    assert!(matches!(
        write(&mut fx, KeyScope::Server, SERVER_FILE, 0),
        Err(Error::KeyFileIntegrity { .. })
    ));
}

#[test]
fn the_key_list_merges_the_committed_files_and_reloads_after_a_write() {
    let mut fx = fixture();
    let list = fx.store.key_list(Some("joedocs")).unwrap();
    assert!(list.rules_for("plans", None).get("team").is_none());
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    let list = fx.store.key_list(Some("joedocs")).unwrap();
    let team = list.rules_for("plans", None).get("team").cloned().unwrap();
    assert_eq!(team.layer, crate::document::keys::Layer::Server);
    assert!(!team.required);
    write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 0).unwrap();
    let list = fx.store.key_list(Some("joedocs")).unwrap();
    let team = list.rules_for("plans", None).get("team").cloned().unwrap();
    assert_eq!(team.description, "The owning team");
    assert!(team.required);
    assert_eq!(team.layer, crate::document::keys::Layer::Project);
    // Other projects, and the server alone, do not see the project's file.
    let server = fx.store.key_list(None).unwrap();
    assert!(server.rules_for("notes", None).get("horizon").is_none());
    // A hand edit does not change the list: it is read from the history.
    std::fs::write(fx.paths.home.join(".joedocs.toml"), "version = 1\n").unwrap();
    let list = fx.store.key_list(None).unwrap();
    assert!(list.rules_for("plans", None).get("team").is_some());
}

/// Whether `store`'s key list for plans of `joedocs` has the server file's
/// `team` key.
fn has_team(store: &Store) -> bool {
    let list = store.key_list(Some("joedocs")).unwrap();
    list.rules_for("plans", None).get("team").is_some()
}

/// How often `store` reads the history to draw the key list, as
/// `(head, other reads)`.
fn history_reads(fx: &Fixture) -> (usize, usize) {
    use std::sync::atomic::Ordering::SeqCst;
    fx.heads.store(0, SeqCst);
    fx.reads.store(0, SeqCst);
    has_team(&fx.store);
    (fx.heads.load(SeqCst), fx.reads.load(SeqCst))
}

#[test]
fn a_key_file_written_by_another_process_is_seen() {
    // JD-164 REQ-11: a local `joedocs front-matter put` beside the server.
    let mut fx = fixture();
    let mut other = Store::open(
        fx.paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&fx.paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
    assert!(!has_team(&fx.store));
    other
        .write_key_file(&actor(), KeyScope::Server, SERVER_FILE, 0, None)
        .unwrap();
    assert!(has_team(&fx.store));
    let list = fx.store.key_list(Some("joedocs")).unwrap();
    assert!(list.rules_for("notes", None).get("horizon").is_none());
    other
        .write_key_file(
            &actor(),
            KeyScope::Project("joedocs"),
            PROJECT_FILE,
            0,
            None,
        )
        .unwrap();
    let list = fx.store.key_list(Some("joedocs")).unwrap();
    assert!(list.rules_for("notes", None).get("horizon").is_some());
    // And a project's fields, which are in its key file.
    let marker = crate::db::key_files_head(&fx.store.conn).unwrap();
    other
        .set_project_fields(
            &actor(),
            "joedocs",
            &ProjectFieldsChange {
                agent_profile: FieldChange::Set("Rust"),
                ..ProjectFieldsChange::default()
            },
        )
        .unwrap();
    assert_ne!(crate::db::key_files_head(&fx.store.conn).unwrap(), marker);
    // Any other write leaves the lists alone.
    history_reads(&fx);
    let mut note = new_doc("Note");
    note.doc_type = Some("notes".into());
    fx.store.create(&actor(), note).unwrap();
    assert_eq!(history_reads(&fx), (0, 0));
}

#[test]
fn a_reindex_records_the_last_key_file_commit() {
    let mut fx = fixture();
    let recorded = |fx: &Fixture| crate::db::key_files_head(&fx.store.conn).unwrap();
    assert_eq!(recorded(&fx).as_deref(), Some(""), "none was written");
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(recorded(&fx).as_deref(), Some(""));
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 0).unwrap();
    let commit = git_for(&fx.paths).head().unwrap();
    assert_eq!(recorded(&fx), commit);
    let mut second = new_doc("Second");
    second.front_matter = fields(json!({"team": "core"}));
    fx.store.create(&actor(), second).unwrap();
    assert_eq!(recorded(&fx), commit);

    // A database from before 0.7.7 has no record: the history's head is
    // read, as then, until its first rebuild.
    fx.store
        .conn
        .execute("DELETE FROM meta WHERE key = 'key_files_head'", [])
        .unwrap();
    assert!(has_team(&fx.store));
    assert_eq!(history_reads(&fx), (1, 0));
    fx.store.reindex().unwrap();
    assert_eq!(recorded(&fx), commit);
    history_reads(&fx);
    assert_eq!(history_reads(&fx), (0, 0));
    assert!(has_team(&fx.store));
}

#[test]
fn reindex_skips_key_file_commits_and_keeps_the_files() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 0).unwrap();
    let report = fx.store.reindex().unwrap();
    assert_eq!((report.documents, report.skipped_commits), (1, 2));
    assert_eq!(fx.store.key_file(KeyScope::Server).unwrap().0, 1);
    assert_eq!(
        fx.store.key_file(KeyScope::Project("joedocs")).unwrap().0,
        1
    );
    // The project file made `team` required after JD-1 was written: the
    // one problem `check` finds (JD-124 REQ-07).
    let checked = fx.store.check().unwrap();
    assert_eq!(
        checked.key_problems,
        ["JD-1: \"team\" is required for a plans document"]
    );
    assert_eq!(super::legacy_problems(&checked), 1, "{checked:?}");
}

#[test]
fn a_restored_backup_keeps_the_key_files() {
    let mut fx = fixture();
    write(&mut fx, KeyScope::Server, SERVER_FILE, 0).unwrap();
    write(&mut fx, KeyScope::Project("joedocs"), PROJECT_FILE, 0).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("backup.tgz");
    crate::backup::create(&fx.store, &archive).unwrap();
    let paths = Paths {
        home: dir.path().join("home"),
        state_dir: dir.path().join("state"),
    };
    let extracted = crate::backup::extract(&archive, &paths.state_dir, &paths.home).unwrap();
    let restored = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
    let _ = extracted.commit();
    assert_eq!(
        restored.key_file(KeyScope::Server).unwrap(),
        (1, Some(SERVER_FILE.to_owned()))
    );
    let list = restored.key_list(Some("joedocs")).unwrap();
    assert!(list.rules_for("plans", None).get("team").unwrap().required);
    assert_eq!(restored.check().unwrap().problems(), 0);
}

#[test]
fn a_research_amendment_takes_its_keys_from_a_later_pattern() {
    // JD-138 AMD01-REQ-01 (JD-140 MED-01): the built-in research
    // `amendments/*` has a short form and no keys, so a project's `*/*`
    // supplies the keys, as in 0.7.1.
    let mut fx = fixture();
    let view = |fx: &Fixture| {
        fx.store
            .key_list_view(Some("joedocs"), "research", Some("amendments/01-x"))
            .unwrap()
    };
    let built_in = view(&fx);
    assert_eq!(built_in.pattern, None);
    assert!(built_in.patterns.iter().any(|p| p == "amendments/*"));
    let project = "version = 1\n[types.research.files.\"*/*\".keys.team]\n\
                   required = true\nvalues = [\"a\", \"b\"]\n";
    write(&mut fx, KeyScope::Project("joedocs"), project, 0).unwrap();
    let with_team = view(&fx);
    assert_eq!(with_team.pattern.as_deref(), Some("*/*"));
    assert!(with_team.rules.get("team").unwrap().required);
    let id = fx
        .store
        .create(
            &actor(),
            NewDocument {
                doc_type: Some("research".into()),
                ..new_doc("Study")
            },
        )
        .unwrap()
        .id;
    let file = |team: Option<&str>| NewFile {
        document_id: id.clone(),
        file: "amendments/01-x".into(),
        content: "Body\n".into(),
        front_matter: team
            .map(|t| super::fields(serde_json::json!({ "team": t })))
            .unwrap_or_default(),
        ..NewFile::default()
    };
    let missing = fx.store.create_file(&actor(), &file(None)).unwrap_err();
    assert!(
        missing.to_string().contains("\"team\" is required"),
        "{missing}"
    );
    let wrong = fx
        .store
        .create_file(&actor(), &file(Some("c")))
        .unwrap_err();
    assert!(wrong.to_string().contains("one of: a, b"), "{wrong}");
    fx.store.create_file(&actor(), &file(Some("a"))).unwrap();
}

#[test]
fn overlapping_research_amendment_patterns_keep_their_order() {
    // JD-138 AMD02-REQ-01 (JD-140 R2 MED-01): a project's `amendments/0*`
    // listed before its `amendments/*` still gives `amendments/01-*` its
    // keys, as in 0.7.1, though the built-in list has `amendments/*`.
    let mut fx = fixture();
    let project = "version = 1\n\
                   [types.research.files.\"amendments/0*\".keys.team]\n\
                   required = true\nvalues = [\"a\", \"b\"]\n\
                   [types.research.files.\"amendments/*\".keys.area]\n\
                   values = [\"x\", \"y\"]\n";
    write(&mut fx, KeyScope::Project("joedocs"), project, 0).unwrap();
    let pattern = |fx: &Fixture, file: &str| {
        fx.store
            .key_list_view(Some("joedocs"), "research", Some(file))
            .unwrap()
            .pattern
    };
    assert_eq!(
        pattern(&fx, "amendments/01-scope").as_deref(),
        Some("amendments/0*")
    );
    assert_eq!(
        pattern(&fx, "amendments/10-scope").as_deref(),
        Some("amendments/*")
    );
    let id = fx
        .store
        .create(
            &actor(),
            NewDocument {
                doc_type: Some("research".into()),
                ..new_doc("Study")
            },
        )
        .unwrap()
        .id;
    let file = |path: &str, fields: serde_json::Value| NewFile {
        document_id: id.clone(),
        file: path.into(),
        content: "Body\n".into(),
        front_matter: super::fields(fields),
        ..NewFile::default()
    };
    let scope = "amendments/01-scope";
    let missing = fx
        .store
        .create_file(&actor(), &file(scope, serde_json::json!({})))
        .unwrap_err();
    assert!(
        missing.to_string().contains("\"team\" is required"),
        "{missing}"
    );
    let wrong = fx
        .store
        .create_file(&actor(), &file(scope, serde_json::json!({ "team": "c" })))
        .unwrap_err();
    assert!(wrong.to_string().contains("one of: a, b"), "{wrong}");
    fx.store
        .create_file(&actor(), &file(scope, serde_json::json!({ "team": "a" })))
        .unwrap();
    fx.store
        .create_file(
            &actor(),
            &file("amendments/10-scope", serde_json::json!({ "area": "x" })),
        )
        .unwrap();
}
