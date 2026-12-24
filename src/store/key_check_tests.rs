//! Store tests of the key list check on every write (JD-124 STEP-03):
//! unknown keys, old names and bad values refused, `x_` keys allowed,
//! required keys, only the keys a write sets checked, the `warn` and `off`
//! modes, and the writes that are never checked.

use super::super::*;
use super::{Fixture, actor, fields, fixture, git_for, new_doc, read};
use crate::config::FrontMatterKeys;
use crate::document::front_matter::Fields;
use serde_json::{Value, json};

/// `fx` with its store opened again in `mode`.
fn reopen(fx: &mut Fixture, mode: FrontMatterKeys) {
    let mut config = Config::default();
    config.documents.front_matter_keys = mode;
    fx.store = Store::open(
        fx.paths.clone(),
        Settings::from_config(&config),
        Box::new(git_for(&fx.paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
}

fn with(doc_type: &str, title: &str, front_matter: Value) -> NewDocument {
    NewDocument {
        doc_type: Some(doc_type.into()),
        front_matter: fields(front_matter),
        ..new_doc(title)
    }
}

fn refused(result: Result<Changed, Error>) -> (String, Option<String>, String) {
    match result {
        Err(Error::FrontMatterKey {
            key,
            use_key,
            message,
        }) => (key, use_key, message),
        other => panic!("expected a key refusal, got {other:?}"),
    }
}

fn commits(fx: &Fixture) -> usize {
    git_for(&fx.paths).log().unwrap().len()
}

fn issue_keys() -> Value {
    json!({"kind": "bug", "severity": "low", "repository": "o/r",
           "found_in": "0.6.9", "reported_by": "user"})
}

#[test]
fn a_new_document_with_an_unknown_key_is_refused_and_changes_nothing() {
    let mut fx = fixture();
    let before = commits(&fx);
    let (key, use_key, message) = refused(
        fx.store
            .create(&actor(), with("plans", "Plan", json!({"colour": "red"}))),
    );
    assert_eq!((key.as_str(), use_key), ("colour", None));
    assert!(message.contains("list_front_matter_keys"), "{message}");
    assert!(message.contains("\"x_\""), "{message}");
    assert_eq!(commits(&fx), before);
    assert!(!fx.paths.home.join("joedocs/plans/Plan.md").exists());
    let made = fx
        .store
        .create(
            &actor(),
            with(
                "plans",
                "Plan",
                json!({"x_colour": "red", "steps_count": 3}),
            ),
        )
        .unwrap();
    assert_eq!(made.front_matter["x_colour"], json!("red"));
    assert_eq!(made.warnings, Vec::<String>::new());
}

#[test]
fn an_old_name_is_refused_naming_the_key_to_use() {
    let mut fx = fixture();
    let (key, use_key, message) = refused(fx.store.create(
        &actor(),
        with("reviews", "Review", json!({"related_plan": "JD-9"})),
    ));
    assert_eq!(key, "related_plan");
    assert_eq!(use_key.as_deref(), Some("related_plans"));
    assert!(message.contains("use \"related_plans\""), "{message}");
}

#[test]
fn values_are_checked_after_variables_are_filled() {
    let mut fx = fixture();
    let (key, _, message) = refused(fx.store.create(
        &actor(),
        with("plans", "Plan", json!({"build_ready": "yes"})),
    ));
    assert_eq!(key, "build_ready");
    assert!(message.contains("true or false"), "{message}");
    let (key, _, _) = refused(fx.store.create(
        &actor(),
        with("plans", "Plan", json!({"previous_plan": "${now}"})),
    ));
    assert_eq!(key, "previous_plan");
    fx.store
        .create(
            &actor(),
            with("plans", "Plan", json!({"approved_by": "${api_key_name}"})),
        )
        .unwrap();
}

#[test]
fn an_issue_needs_its_required_keys_and_keeps_them() {
    let mut fx = fixture();
    let (key, _, message) = refused(
        fx.store
            .create(&actor(), with("issues", "Issue", json!({"kind": "bug"}))),
    );
    assert_eq!(key, "found_in");
    for wanted in ["found_in", "reported_by", "repository", "severity"] {
        assert!(message.contains(wanted), "{message}");
    }
    let made = fx
        .store
        .create(&actor(), with("issues", "Issue", issue_keys()))
        .unwrap();
    let (key, _, message) = refused(fx.store.change_front_matter(
        &actor(),
        &made.id,
        &Fields::new(),
        &["severity".to_owned()],
        Some(1),
    ));
    assert_eq!(key, "severity");
    assert!(message.contains("cannot be removed"), "{message}");
}

#[test]
fn updates_check_only_the_keys_they_set() {
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Off);
    let made = fx
        .store
        .create(&actor(), with("plans", "Legacy", json!({"legacy": "kept"})))
        .unwrap();
    reopen(&mut fx, FrontMatterKeys::Reject);
    // The body changes, and the client sends the keys it read back.
    let updated = fx
        .store
        .update(
            &actor(),
            Update {
                id: made.id.clone(),
                content: "New body\n".into(),
                expected_revision: 1,
                front_matter: fields(json!({"legacy": "kept", "confidence": "high"})),
                summary: None,
            },
        )
        .unwrap();
    assert_eq!(updated.front_matter["legacy"], json!("kept"));
    fx.store
        .change_front_matter(
            &actor(),
            &made.id,
            &fields(json!({"steps_count": 2})),
            &[],
            Some(2),
        )
        .unwrap();
    let edited = fx
        .store
        .edit(
            &actor(),
            &made.id,
            &[edit_of("New body", "Newer body")],
            None,
            None,
        )
        .unwrap();
    assert_eq!(edited.revision, 4);
    let (key, _, _) = refused(fx.store.change_front_matter(
        &actor(),
        &made.id,
        &fields(json!({"legacy": "changed"})),
        &[],
        Some(4),
    ));
    assert_eq!(key, "legacy");
    let (key, _, _) = refused(fx.store.update(
        &actor(),
        Update {
            id: made.id.clone(),
            content: "x\n".into(),
            expected_revision: 4,
            front_matter: fields(json!({"colour": "red"})),
            summary: None,
        },
    ));
    assert_eq!(key, "colour");
    // Removing a key that is not required is fine, listed or not.
    fx.store
        .change_front_matter(
            &actor(),
            &made.id,
            &Fields::new(),
            &["legacy".to_owned()],
            Some(4),
        )
        .unwrap();
}

fn edit_of(old: &str, new: &str) -> Replacement {
    Replacement {
        old: old.into(),
        new: new.into(),
    }
}

fn multi(fx: &mut Fixture) -> String {
    fx.store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                ..new_doc("Roadmap")
            },
        )
        .unwrap()
        .id
}

fn new_file(id: &str, file: &str, front_matter: Value) -> NewFile {
    NewFile {
        document_id: id.into(),
        file: file.into(),
        content: "Body\n".into(),
        front_matter: fields(front_matter),
        ..NewFile::default()
    }
}

#[test]
fn sub_files_are_checked_by_their_path() {
    let mut fx = fixture();
    let id = multi(&mut fx);
    let (key, _, message) = refused(fx.store.create_file(
        &actor(),
        &new_file(&id, "builder/log", json!({"status": "done"})),
    ));
    assert_eq!(key, "status");
    assert!(
        message.contains("file builder/log of a plans document"),
        "{message}"
    );
    fx.store
        .create_file(
            &actor(),
            &new_file(&id, "builder/log", json!({"role": "builder"})),
        )
        .unwrap();
    fx.store
        .create_file(
            &actor(),
            &new_file(
                &id,
                "amendments/01-fix",
                json!({"status": "draft", "steps_count": 1}),
            ),
        )
        .unwrap();
    // A plan's own keys do not reach a file that matches no pattern.
    let (key, _, _) = refused(
        fx.store
            .create_file(&actor(), &new_file(&id, "notes", json!({"steps_count": 1}))),
    );
    assert_eq!(key, "steps_count");
    let (key, _, _) = refused(fx.store.change_file_front_matter(
        &actor(),
        &id,
        "builder/log",
        &fields(json!({"colour": "red"})),
        &[],
        None,
    ));
    assert_eq!(key, "colour");
    let (key, _, _) = refused(fx.store.update_file(
        &actor(),
        &id,
        "builder/log",
        "New\n",
        &fields(json!({"role": "other"})),
        None,
        None,
    ));
    assert_eq!(key, "role");
    let before = commits(&fx);
    let writes = WriteFiles {
        document_id: id.clone(),
        files: vec![
            FileWrite {
                file: "builder/steps".into(),
                content: "Steps\n".into(),
                front_matter: fields(json!({"role": "builder"})),
            },
            FileWrite {
                file: "builder/other".into(),
                content: "x\n".into(),
                front_matter: fields(json!({"colour": "red"})),
            },
        ],
        expected_revision: None,
        summary: None,
    };
    match fx.store.write_files(&actor(), &writes) {
        Err(Error::FrontMatterKey { key, .. }) => assert_eq!(key, "colour"),
        other => panic!("expected a key refusal, got {other:?}"),
    }
    assert_eq!(commits(&fx), before);
    assert!(
        !fx.paths
            .home
            .join("joedocs/plans/Roadmap/builder/steps.md")
            .exists()
    );
}

#[test]
fn warn_mode_writes_and_returns_the_problems() {
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Warn);
    let made = fx
        .store
        .create(
            &actor(),
            with(
                "plans",
                "Plan",
                json!({"colour": "red", "related_plan": ["JD-1"]}),
            ),
        )
        .unwrap();
    assert_eq!(made.warnings.len(), 2, "{:?}", made.warnings);
    assert!(
        made.warnings[0].contains("\"colour\""),
        "{:?}",
        made.warnings
    );
    assert!(read(&fx, &made.path).contains("colour: red"));
    let changed = fx
        .store
        .change_front_matter(
            &actor(),
            &made.id,
            &fields(json!({"size": 1})),
            &[],
            Some(1),
        )
        .unwrap();
    assert_eq!(changed.warnings.len(), 1);
    let id = multi(&mut fx);
    let written = fx
        .store
        .write_files(
            &actor(),
            &WriteFiles {
                document_id: id,
                files: vec![FileWrite {
                    file: "builder/log".into(),
                    content: "Log\n".into(),
                    front_matter: fields(json!({"colour": "red"})),
                }],
                expected_revision: None,
                summary: None,
            },
        )
        .unwrap();
    assert_eq!(written.warnings.len(), 1, "{:?}", written.warnings);
}

#[test]
fn off_mode_checks_nothing() {
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Off);
    let made = fx
        .store
        .create(&actor(), with("issues", "Issue", json!({"colour": "red"})))
        .unwrap();
    assert_eq!(made.warnings, Vec::<String>::new());
}

#[test]
fn restoring_brings_back_keys_the_list_no_longer_allows() {
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Off);
    let made = fx
        .store
        .create(&actor(), with("plans", "Plan", json!({"legacy": 1})))
        .unwrap();
    reopen(&mut fx, FrontMatterKeys::Reject);
    fx.store
        .change_front_matter(
            &actor(),
            &made.id,
            &Fields::new(),
            &["legacy".to_owned()],
            Some(1),
        )
        .unwrap();
    let restored = fx
        .store
        .restore_version(&actor(), &made.id, 1, Some(2), None)
        .unwrap();
    assert_eq!(restored.front_matter["legacy"], json!(1));
}

#[test]
fn a_project_key_file_extends_the_list_for_that_project_only() {
    let mut fx = fixture();
    fx.store.add_project("other", "OT", None).unwrap();
    fx.store
        .write_key_file(
            &actor(),
            KeyScope::Project("joedocs"),
            "version = 1\n[keys.team]\ndescription = \"The owning team\"\n",
            0,
            None,
        )
        .unwrap();
    fx.store
        .create(&actor(), with("plans", "Plan", json!({"team": "docs"})))
        .unwrap();
    let elsewhere = NewDocument {
        project: "other".into(),
        ..with("plans", "Plan", json!({"team": "docs"}))
    };
    let (key, _, _) = refused(fx.store.create(&actor(), elsewhere));
    assert_eq!(key, "team");
}

// --- `check` (JD-124 STEP-07) ---------------------------------------------

/// Replaces `old` with `new` in the vault file at `path`, by hand.
fn hand_edit(fx: &Fixture, path: &str, old: &str, new: &str) {
    let full = fx.paths.home.join(path);
    let text = std::fs::read_to_string(&full).unwrap();
    assert!(text.contains(old), "{text}");
    std::fs::write(&full, text.replacen(old, new, 1)).unwrap();
}

#[test]
fn a_clean_store_reports_no_key_problems() {
    let mut fx = fixture();
    fx.store
        .create(&actor(), with("plans", "Plan", json!({"x_mine": 1})))
        .unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(report.key_problems, Vec::<String>::new());
    assert_eq!(report.key_files, Vec::<String>::new());
    assert_eq!(super::legacy_problems(&report), 0);
}

#[test]
fn hand_edited_documents_report_unknown_and_missing_keys() {
    let mut fx = fixture();
    let plan = fx
        .store
        .create(&actor(), with("plans", "Plan", json!({})))
        .unwrap();
    let issue = fx
        .store
        .create(&actor(), with("issues", "Bug", issue_keys()))
        .unwrap();
    let id = multi(&mut fx);
    fx.store
        .create_file(&actor(), &new_file(&id, "items/one", json!({})))
        .unwrap();
    hand_edit(
        &fx,
        &plan.path,
        "type: plans\n",
        "type: plans\ncolour: red\n",
    );
    hand_edit(&fx, &issue.path, "severity: low\n", "");
    let file = "joedocs/plans/Roadmap/items/one.md";
    hand_edit(&fx, file, "revision:", "related_plan: [JD-1]\nrevision:");

    let report = fx.store.check().unwrap();
    assert_eq!(
        report.key_problems,
        [
            format!(
                "{}: \"colour\" is not a front matter key for a plans document; list_front_matter_keys lists them, and your own keys start with \"x_\"",
                plan.id
            ),
            format!(
                "{}: \"severity\" is required for an issues document",
                issue.id
            ),
            format!("{id} file items/one: \"related_plan\" is an old name; use \"related_plans\""),
        ]
    );
    // The hand edits are drift too; each key problem counts.
    assert_eq!(super::legacy_problems(&report), report.drifted.len() + 3);
}

/// JD-156 AMD01-REQ-06: only a write with an API key is an agent's, so a
/// person's document needs no model, and `joedocs check` reports none.
#[test]
fn only_an_agent_must_name_its_model() {
    let mut fx = fixture();
    let agent = actor().with_key("k1");
    let (key, use_key, message) =
        refused(fx.store.create(&agent, with("plans", "Plan", json!({}))));
    assert_eq!((key.as_str(), use_key), ("planner_model", None));
    assert!(message.contains("enter \"unknown\""), "{message}");
    fx.store
        .create(&actor(), with("plans", "Plan", json!({})))
        .unwrap();
    assert_eq!(fx.store.check().unwrap().key_problems, Vec::<String>::new());

    reopen(&mut fx, FrontMatterKeys::Warn);
    let made = fx
        .store
        .create(&agent, with("plans", "Warned", json!({})))
        .unwrap();
    assert_eq!(made.warnings.len(), 1, "{:?}", made.warnings);
    assert!(made.warnings[0].contains("\"planner_model\" is required"));
    reopen(&mut fx, FrontMatterKeys::Off);
    let made = fx
        .store
        .create(&agent, with("plans", "Unchecked", json!({})))
        .unwrap();
    assert_eq!(made.warnings, Vec::<String>::new());
}

/// JD-156 AMD02-REQ-04: a model credit is text, but only when an agent
/// creates. A person's document, an edit and `joedocs check` are not asked,
/// and a key an administrator marks may hold another kind of value.
#[test]
fn only_an_agents_new_document_needs_its_model_as_text() {
    let mut fx = fixture();
    let agent = actor().with_key("k1");
    for value in [json!([]), json!(false), json!(5)] {
        let (key, _, message) = refused(fx.store.create(
            &agent,
            with("plans", "Plan", json!({"planner_model": value})),
        ));
        assert_eq!(key, "planner_model");
        assert!(message.contains("name your model"), "{message}");
    }
    let made = fx
        .store
        .create(
            &actor(),
            with("plans", "By hand", json!({"planner_model": []})),
        )
        .unwrap();
    let mut set = Fields::new();
    set.insert("planner_model".to_owned(), json!(false));
    fx.store
        .change_front_matter(&agent, &made.id, &set, &[], None)
        .unwrap();
    assert_eq!(fx.store.check().unwrap().key_problems, Vec::<String>::new());

    let file = "version = 1\n\
        [types.notes.keys.teams]\nvalue = \"list\"\nrequired_from_agents = true\n\
        [types.notes.keys.car_model]\nvalue = \"number\"\nrequired_from_agents = true\n\
        [types.notes.keys.size_model]\nvalues = [1, 2]\nrequired_from_agents = true\n";
    fx.store
        .write_key_file(&actor(), KeyScope::Server, file, 0, None)
        .unwrap();
    let keys = json!({"teams": [], "car_model": 3, "size_model": 2});
    fx.store
        .create(&agent, with("notes", "Note", keys.clone()))
        .unwrap();
    // Left out, such a key is not answered with a model's advice, which it
    // would refuse (AMD03-REQ-01).
    let without = |key: &str| {
        let mut rest = keys.clone();
        rest.as_object_mut().unwrap().remove(key);
        rest
    };
    let says = |key: &str| format!("\"{key}\" is required from agents for a notes document");
    for left_out in ["car_model", "size_model"] {
        let (key, _, message) = refused(
            fx.store
                .create(&agent, with("notes", "Short", without(left_out))),
        );
        assert_eq!(key, left_out);
        assert_eq!(message, says(left_out));
    }
    reopen(&mut fx, FrontMatterKeys::Warn);
    for left_out in ["car_model", "size_model"] {
        let made = fx
            .store
            .create(&agent, with("notes", left_out, without(left_out)))
            .unwrap();
        assert_eq!(made.warnings.len(), 1, "{:?}", made.warnings);
        assert!(
            made.warnings[0].contains(&says(left_out)),
            "{:?}",
            made.warnings
        );
    }
}

#[test]
fn key_problems_are_not_reported_when_the_check_is_off() {
    let mut fx = fixture();
    let plan = fx
        .store
        .create(&actor(), with("plans", "Plan", json!({})))
        .unwrap();
    hand_edit(
        &fx,
        &plan.path,
        "type: plans\n",
        "type: plans\ncolour: red\n",
    );
    reopen(&mut fx, FrontMatterKeys::Off);
    assert_eq!(fx.store.check().unwrap().key_problems, Vec::<String>::new());
    reopen(&mut fx, FrontMatterKeys::Warn);
    assert_eq!(fx.store.check().unwrap().key_problems.len(), 1);
}

#[test]
fn key_file_problems_are_reported() {
    let mut fx = fixture();
    let path = fx.paths.home.join(".joedocs.toml");
    std::fs::write(&path, "version = 1\n").unwrap();
    assert_eq!(
        fx.store.check().unwrap().key_files,
        [".joedocs.toml: not written through JoeDocs (not in the history)"]
    );
    std::fs::remove_file(&path).unwrap();
    fx.store
        .write_key_file(&actor(), KeyScope::Server, "version = 1\n", 0, None)
        .unwrap();
    assert_eq!(fx.store.check().unwrap().problems(), 0);
    std::fs::write(&path, "version = 1\n[keys.team]\n").unwrap();
    assert_eq!(
        fx.store.check().unwrap().key_files,
        [".joedocs.toml: differs from the history"]
    );
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        fx.store.check().unwrap().key_files,
        [".joedocs.toml: missing from the vault"]
    );
}

#[test]
fn a_committed_key_file_that_no_longer_merges_is_reported() {
    let fx = fixture();
    // As an older release could have written it: a committed key file
    // the current rules refuse.
    std::fs::write(fx.paths.home.join(".joedocs.toml"), "version = 2\n").unwrap();
    git_for(&fx.paths)
        .commit(&crate::history::Commit {
            paths: vec![".joedocs.toml".into()],
            author: "admin".into(),
            at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
            message: "Update .joedocs.toml\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n".into(),
        })
        .unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(report.key_files.len(), 1, "{:?}", report.key_files);
    assert!(
        report.key_files[0].starts_with(".joedocs.toml: left out of the key list: "),
        "{:?}",
        report.key_files
    );
}

/// JD-137 AMD02-REQ-03: `check` reports each file pattern starting with
/// `~` left out of a committed key file, the server's once (not once per
/// project) and each project's once, and counts them; with the patterns
/// removed it reports nothing for them.
#[test]
fn check_reports_each_reserved_key_file_pattern_once() {
    let mut fx = fixture();
    fx.store.add_project("infra", "IN", None).unwrap();
    let with = "version = 1\n\
        [types.notes.files.\"~drafts/*\".keys.draft_of]\ndescription = \"A draft\"\n\
        [types.notes.files.\"later/*\".keys.later_of]\ndescription = \"Kept\"\n";
    for path in [".joedocs.toml", "infra/.joedocs.toml"] {
        // As 0.7.1 could have written it: a pattern 0.7.2 reserves.
        let full = fx.paths.home.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, with).unwrap();
        git_for(&fx.paths)
            .commit(&crate::history::Commit {
                paths: vec![path.into()],
                author: "admin".into(),
                at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
                message: format!("Update {path}\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n"),
            })
            .unwrap();
    }
    fx.store.reindex().unwrap();
    let note = |path: &str| {
        format!(
            "{path}: file pattern types.notes.files.\"~drafts/*\" left out of the key list: \
             names starting with `~` are reserved for JoeDocs; remove it from the key file"
        )
    };
    let report = fx.store.check().unwrap();
    assert_eq!(
        report.key_files,
        [note(".joedocs.toml"), note("infra/.joedocs.toml")],
        "{report:?}"
    );
    assert_eq!(report.problems(), 2, "{report:?}");
    let without =
        "version = 1\n[types.notes.files.\"later/*\".keys.later_of]\ndescription = \"Kept\"\n";
    for scope in [KeyScope::Server, KeyScope::Project("infra")] {
        let (revision, _) = fx.store.key_file(scope).unwrap();
        fx.store
            .write_key_file(&actor(), scope, without, revision, None)
            .unwrap();
    }
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0, "{report:?}");
}
