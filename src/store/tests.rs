//! Store unit tests: a temporary vault, real git, and a history that can be
//! made to fail.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::*;
use crate::auth::{CountingRandom, OsRandom, Permission};
use crate::clock::FixedClock;
use crate::document::front_matter::Fields;
use crate::history::{Commit, GitCli, Logged};

#[path = "sign_in_tests.rs"]
mod sign_in;

#[path = "project_files_tests.rs"]
mod project_files;

#[path = "key_files_tests.rs"]
mod key_files;

#[path = "key_check_tests.rs"]
mod key_check;

#[path = "project_fields_tests.rs"]
mod project_fields;

#[path = "convert_all_tests.rs"]
mod convert_all;

#[path = "settings_tests.rs"]
mod settings;

#[path = "suggest_tests.rs"]
mod suggest;

#[path = "linked_tests.rs"]
mod links_and_graph;

#[path = "workflow_tests.rs"]
mod workflow;

#[path = "provenance_tests.rs"]
mod provenance;

#[path = "file_provenance_tests.rs"]
mod file_provenance;

#[path = "comments_tests.rs"]
mod comments;

#[path = "approvals_tests.rs"]
mod approvals;

#[path = "approving_tests.rs"]
mod approving;

#[path = "stated_tests.rs"]
mod stated;

#[path = "comment_integrity_tests.rs"]
mod comment_integrity;

#[path = "roles_tests.rs"]
mod roles;

#[path = "session_expiry_tests.rs"]
mod session_expiry;

#[path = "attention_tests.rs"]
mod attention;

#[path = "user_email_tests.rs"]
mod user_email;

#[path = "changes_tests.rs"]
mod changes;

#[path = "questions_tests.rs"]
mod questions;

#[path = "answers_tests.rs"]
mod answers;

/// A history that delegates to git but can be told to fail commits, or
/// its `head`, and counts its reads.
struct Flaky {
    git: GitCli,
    fail: Arc<AtomicBool>,
    /// How many more commits succeed.
    commits_left: Arc<std::sync::atomic::AtomicUsize>,
    /// How many times `log` was called.
    logs: Arc<std::sync::atomic::AtomicUsize>,
    /// Whether `head` fails.
    fail_head: Arc<AtomicBool>,
    /// How many times `head` was called.
    heads: Arc<std::sync::atomic::AtomicUsize>,
    /// How many times `log`, `log_paths` or `show` was called.
    reads: Arc<std::sync::atomic::AtomicUsize>,
}

impl History for Flaky {
    fn exists(&self) -> bool {
        self.git.exists()
    }
    fn init(&self) -> Result<(), HistoryError> {
        self.git.init()
    }
    fn head(&self) -> Result<Option<String>, HistoryError> {
        self.heads.fetch_add(1, Ordering::SeqCst);
        if self.fail_head.load(Ordering::SeqCst) {
            return Err(HistoryError::Failed {
                command: "rev-parse".into(),
                stderr: "injected".into(),
            });
        }
        self.git.head()
    }
    fn commit(&self, commit: &Commit) -> Result<String, HistoryError> {
        let left = self
            .commits_left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        if self.fail.load(Ordering::SeqCst) || left.is_err() {
            return Err(HistoryError::Failed {
                command: "commit".into(),
                stderr: "injected".into(),
            });
        }
        self.git.commit(commit)
    }
    /// From the first commit that may not succeed, git gets no message, so
    /// it refuses that commit after making the ones before it.
    fn commit_all(&self, commits: &[Commit]) -> Result<Vec<String>, HistoryError> {
        let mut commits = commits.to_vec();
        for commit in &mut commits {
            let left = self
                .commits_left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
            if self.fail.load(Ordering::SeqCst) || left.is_err() {
                commit.message.clear();
            }
        }
        self.git.commit_all(&commits)
    }
    fn show(&self, id: &str, path: &str) -> Result<Vec<u8>, HistoryError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.git.show(id, path)
    }
    fn log(&self) -> Result<Vec<Logged>, HistoryError> {
        self.logs.fetch_add(1, Ordering::SeqCst);
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.git.log()
    }
    fn log_paths(&self, paths: &[String]) -> Result<Vec<Logged>, HistoryError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.git.log_paths(paths)
    }
    fn diff(
        &self,
        from: (&str, &str),
        to: (&str, &str),
        context: u32,
    ) -> Result<String, HistoryError> {
        self.git.diff(from, to, context)
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    paths: Paths,
    clock: Arc<FixedClock>,
    fail: Arc<AtomicBool>,
    /// How many more commits succeed; no limit unless a test sets one.
    commits_left: Arc<std::sync::atomic::AtomicUsize>,
    /// How many times the store's history was logged in full.
    logs: Arc<std::sync::atomic::AtomicUsize>,
    /// Makes the history's `head` fail.
    fail_head: Arc<AtomicBool>,
    /// How many times the history's `head` was read.
    heads: Arc<std::sync::atomic::AtomicUsize>,
    /// How many times the history was otherwise read (`log`, `log_paths`,
    /// `show`).
    reads: Arc<std::sync::atomic::AtomicUsize>,
    store: Store,
}

fn git_for(paths: &Paths) -> GitCli {
    GitCli::new(paths.git_dir(), &paths.home)
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: dir.path().join("home"),
        state_dir: dir.path().join("state"),
    };
    assert_eq!(
        Store::init(&paths, &git_for(&paths)).unwrap(),
        InitOutcome::Created
    );
    let clock = Arc::new(FixedClock::at(1_793_000_000));
    let fail = Arc::new(AtomicBool::new(false));
    let commits_left = Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
    let logs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fail_head = Arc::new(AtomicBool::new(false));
    let heads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let history = Flaky {
        git: git_for(&paths),
        fail: Arc::clone(&fail),
        commits_left: Arc::clone(&commits_left),
        logs: Arc::clone(&logs),
        fail_head: Arc::clone(&fail_head),
        heads: Arc::clone(&heads),
        reads: Arc::clone(&reads),
    };
    let mut store = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(history),
        Arc::clone(&clock) as Arc<dyn Clock>,
    )
    .unwrap();
    store.add_project("joedocs", "JD", Some("JoeDocs")).unwrap();
    Fixture {
        _dir: dir,
        paths,
        clock,
        fail,
        commits_left,
        logs,
        fail_head,
        heads,
        reads,
        store,
    }
}

fn actor() -> Actor {
    Actor::new("laptop", "claude-code")
}

fn fields(value: Value) -> Fields {
    match value {
        Value::Object(map) => map.into_iter().collect(),
        _ => Fields::new(),
    }
}

fn new_doc(title: &str) -> NewDocument {
    NewDocument {
        project: "joedocs".into(),
        doc_type: Some("plans".into()),
        title: title.into(),
        content: "Body\n".into(),
        ..NewDocument::default()
    }
}

fn read(fx: &Fixture, path: &str) -> String {
    fs::read_to_string(fx.paths.home.join(path)).unwrap()
}

/// Every file under `dir`, vault-relative and sorted.
fn vault_files(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, files: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), files);
            } else {
                files.push(name);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, "", &mut files);
    files.sort();
    files
}

fn git_log(fx: &Fixture) -> String {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(fx.paths.git_dir())
        .args([
            "log",
            "--format=%an|%s|%(trailers:key=JoeDocs-Action,valueonly)",
        ])
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\n\n", "\n")
}

fn update(id: &str, content: &str, expected: u64) -> Update {
    Update {
        id: id.into(),
        content: content.into(),
        expected_revision: expected,
        ..Update::default()
    }
}

#[test]
fn a_document_can_be_parked_and_resumed_on_default_settings() {
    let mut fx = fixture();
    let created = fx
        .store
        .create(
            &actor(),
            NewDocument {
                status: Some("parked".into()),
                ..new_doc("Parked idea")
            },
        )
        .unwrap();
    let resumed = fx
        .store
        .change_front_matter(
            &actor(),
            &created.id,
            &fields(json!({"status": "draft"})),
            &[],
            Some(1),
        )
        .unwrap();
    assert_eq!(resumed.revision, 2);
}

#[test]
fn the_change_marker_moves_on_every_write_including_another_processes() {
    let mut fx = fixture();
    let before = fx.store.change_marker().unwrap();
    let created = fx.store.create(&actor(), new_doc("Marked")).unwrap();
    let after_create = fx.store.change_marker().unwrap();
    assert_ne!(after_create, before, "a write moves the marker");
    fx.store.get(&created.id, None).unwrap();
    assert_eq!(
        fx.store.change_marker().unwrap(),
        after_create,
        "a read does not"
    );
    // Another process: a second store on the same files writes.
    let mut other = Store::open(
        fx.paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&fx.paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
    other
        .change_front_matter(
            &actor(),
            &created.id,
            &fields(json!({"status": "review"})),
            &[],
            Some(1),
        )
        .unwrap();
    assert_ne!(
        fx.store.change_marker().unwrap(),
        after_create,
        "the first store sees the other's write"
    );
}

#[test]
fn init_is_idempotent_and_refuses_a_foreign_directory() {
    let fx = fixture();
    let git = git_for(&fx.paths);
    assert_eq!(
        Store::init(&fx.paths, &git).unwrap(),
        InitOutcome::AlreadyInitialised
    );

    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: dir.path().join("home"),
        state_dir: dir.path().join("state"),
    };
    fs::create_dir_all(&paths.home).unwrap();
    fs::write(paths.home.join("notes.md"), "mine").unwrap();
    let err = Store::init(&paths, &git_for(&paths)).unwrap_err();
    assert!(matches!(err, Error::HomeNotEmpty(_)), "{err}");
    assert!(err.is_user_error());
}

#[test]
fn open_requires_init() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: dir.path().join("home"),
        state_dir: dir.path().join("state"),
    };
    let err = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&paths)),
        Arc::new(FixedClock::at(0)),
    )
    .unwrap_err();
    assert!(err.to_string().contains("run `joedocs init`"), "{err}");
}

#[test]
fn create_writes_the_file_commits_and_indexes_it() {
    let mut fx = fixture();
    let mut request = new_doc("Initial plan: v1");
    request.front_matter = fields(json!({"x_owner": "joel", "tags": ["mvp"]}));
    let created = fx.store.create(&actor(), request).unwrap();
    assert_eq!(created.id, "JD-1");
    assert_eq!(created.revision, 1);
    assert_eq!(created.path, "joedocs/plans/Initial plan v1.md");
    assert_eq!(created.front_matter["x_owner"], json!("joel"));

    assert_eq!(
        read(&fx, &created.path),
        "---\nid: JD-1\ntitle: \"Initial plan: v1\"\nproject: joedocs\ntype: plans\n\
         status: draft\nrevision: 1\ncreated: \"2026-10-26T07:33:20Z\"\ncreated_by: laptop\n\
         updated: \"2026-10-26T07:33:20Z\"\nupdated_by: laptop\nclient: claude-code\n\
         status_changed: \"2026-10-26T07:33:20Z\"\nstatus_changed_by: laptop\n\
         tags:\n- mvp\nx_owner: joel\n---\nBody\n"
    );
    assert_eq!(
        git_log(&fx),
        "laptop|Create JD-1: Initial plan: v1|create\n"
    );
    let dates = Command::new("git")
        .arg("--git-dir")
        .arg(fx.paths.git_dir())
        .args(["log", "--format=%aI %cI"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(dates.stdout).unwrap(),
        "2026-10-26T07:33:20Z 2026-10-26T07:33:20Z\n",
        "commits carry the revision time"
    );

    let fetched = fx.store.get("jd-1", None).unwrap();
    assert_eq!(fetched.markdown, read(&fx, &created.path));
    assert_eq!(fetched.document.title, "Initial plan: v1");
    assert_eq!(fetched.revision.action, "create");
    assert_eq!(fetched.revision.summary, "Create JD-1: Initial plan: v1");
    assert_eq!(fx.store.projects().unwrap()[0].documents, 1);
}

#[test]
fn create_uses_defaults_and_numbers_documents_per_project() {
    let mut fx = fixture();
    fx.store.add_project("alpha", "AL", None).unwrap();
    let mut request = new_doc("Home");
    request.doc_type = None;
    request.summary = Some("  first\n  page ".into());
    let first = fx.store.create(&actor(), request).unwrap();
    assert_eq!(first.path, "joedocs/home/Home.md");
    assert_eq!(first.front_matter["status"], json!("draft"));
    assert!(git_log(&fx).starts_with("laptop|Create JD-1: first page|"));

    let mut other = new_doc("Home");
    other.project = "alpha".into();
    assert_eq!(fx.store.create(&actor(), other).unwrap().id, "AL-1");
    assert_eq!(
        fx.store.create(&actor(), new_doc("Two")).unwrap().id,
        "JD-2"
    );
}

#[test]
fn create_validates_its_arguments() {
    let mut fx = fixture();
    let invalid = |fx: &mut Fixture, request: NewDocument| {
        let err = fx.store.create(&actor(), request).unwrap_err();
        assert!(err.is_user_error(), "{err}");
        err.to_string()
    };
    let mut r = new_doc("x");
    r.doc_type = Some("memo".into());
    assert!(invalid(&mut fx, r).starts_with("invalid type: \"memo\" is not one of: home,"));
    let mut r = new_doc("x");
    r.status = Some("open".into());
    assert!(invalid(&mut fx, r).starts_with("invalid status:"));
    assert_eq!(
        invalid(&mut fx, new_doc(" ")),
        "invalid title: must not be empty"
    );
    let mut r = new_doc("x");
    r.front_matter = fields(json!({"status": "done"}));
    assert!(invalid(&mut fx, r).contains("its own parameter"));
    let mut r = new_doc("x");
    r.front_matter = fields(json!({"id": "JD-9"}));
    assert!(invalid(&mut fx, r).contains("owned by the server"));
    let mut r = new_doc("x");
    r.project = "nope".into();
    assert_eq!(invalid(&mut fx, r), "project nope does not exist");
    let mut r = new_doc("x");
    r.project = "JD".into();
    assert_eq!(invalid(&mut fx, r), "project JD does not exist");
    let mut r = new_doc("x");
    r.content = "x".repeat(2 * 1024 * 1024);
    assert!(invalid(&mut fx, r).contains("server.max_document_bytes"));

    assert_eq!(git_log(&fx), "");
    // No document, and no INDEX.md (no longer maintained).
    assert_eq!(vault_files(&fx.paths.home), Vec::<String>::new());
}

#[test]
fn clashing_file_names_get_the_id_appended() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let second = fx.store.create(&actor(), new_doc("plan")).unwrap();
    assert_eq!(second.path, "joedocs/plans/plan (JD-2).md");

    fs::write(fx.paths.home.join("joedocs/plans/Stray.md"), "not ours").unwrap();
    let third = fx.store.create(&actor(), new_doc("Stray")).unwrap();
    assert_eq!(third.path, "joedocs/plans/Stray (JD-3).md");
    assert_eq!(read(&fx, "joedocs/plans/Stray.md"), "not ours");
}

#[test]
fn update_replaces_the_body_and_merges_front_matter() {
    let mut fx = fixture();
    let mut request = new_doc("Plan");
    request.front_matter = fields(json!({"x_owner": "joel"}));
    let created = fx.store.create(&actor(), request).unwrap();
    fx.clock.advance(60);

    let mut change = update("JD-1", "New body\n", 1);
    change.front_matter = fields(json!({"status": "review", "x_due": "2026-12-01"}));
    change.summary = Some("tighten scope".into());
    let other = Actor::new("desktop", "");
    let updated = fx.store.update(&other, change).unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.path, created.path);

    let text = read(&fx, &created.path);
    assert!(
        text.ends_with("x_owner: joel\nx_due: \"2026-12-01\"\n---\nNew body\n"),
        "{text}"
    );
    assert!(text.contains("status: review\nrevision: 2\n"), "{text}");
    assert!(text.contains("created_by: laptop\nupdated: \"2026-10-26T07:34:20Z\"\nupdated_by: desktop\nclient: unknown\n"), "{text}");
    assert!(git_log(&fx).starts_with("desktop|Update JD-1: tighten scope|update\n"));

    let old = fx.store.get("JD-1", Some(1)).unwrap();
    assert!(old.markdown.ends_with("---\nBody\n"));
    assert_eq!(old.revision.revision, 1);
    assert_eq!(old.document.revision, 2);
    assert_eq!(old.document.status, "review");
}

#[test]
fn stale_revisions_conflict() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store.update(&actor(), update("JD-1", "a", 1)).unwrap();
    let err = fx
        .store
        .update(&actor(), update("JD-1", "b", 1))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "document JD-1 is at revision 2, not 1; read it again and reapply the change"
    );
    let err = fx
        .store
        .rename(&actor(), "JD-1", "New", Some(7))
        .unwrap_err();
    assert!(matches!(err, Error::Conflict { current: 2, .. }), "{err}");
}

#[test]
fn files_edited_behind_the_stores_back_are_not_overwritten() {
    let mut fx = fixture();
    let created = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let file = fx.paths.home.join(&created.path);
    let committed = fs::read_to_string(&file).unwrap();
    fs::write(&file, "edited in place\n").unwrap();

    let err = fx
        .store
        .update(&actor(), update("JD-1", "x", 1))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "document JD-1: joedocs/plans/Plan.md was changed, added or removed outside JoeDocs, so it will not be overwritten"
    );
    assert!(!err.is_user_error());
    assert_eq!(fs::read_to_string(&file).unwrap(), "edited in place\n");
    assert!(matches!(
        fx.store.archive(&actor(), "JD-1", "old"),
        Err(Error::Integrity { .. })
    ));
    assert_eq!(git_log(&fx).lines().count(), 1);

    let fetched = fx.store.get("JD-1", None).unwrap();
    assert_eq!(
        fetched.markdown, committed,
        "reads fall back to the history"
    );

    fs::remove_file(&file).unwrap();
    assert!(matches!(
        fx.store
            .change_front_matter(&actor(), "JD-1", &fields(json!({"a": 1})), &[], None),
        Err(Error::Integrity { .. })
    ));
}

#[test]
fn rename_moves_the_file_and_keeps_the_old_title_as_an_alias() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Draft plan")).unwrap();
    let renamed = fx
        .store
        .rename(&actor(), "JD-1", "Final plan", Some(1))
        .unwrap();
    assert_eq!(renamed.path, "joedocs/plans/Final plan.md");
    assert_eq!(renamed.front_matter["aliases"], json!(["Draft plan"]));
    assert!(!fx.paths.home.join("joedocs/plans/Draft plan.md").exists());
    assert!(read(&fx, &renamed.path).contains("title: Final plan\n"));
    assert!(git_log(&fx).starts_with("laptop|Rename JD-1: Draft plan → Final plan|rename\n"));

    let back = fx
        .store
        .rename(&actor(), "JD-1", "Draft plan", None)
        .unwrap();
    assert_eq!(back.front_matter["aliases"], json!(["Final plan"]));

    let case = fx
        .store
        .rename(&actor(), "JD-1", "draft plan", None)
        .unwrap();
    assert_eq!(case.path, "joedocs/plans/draft plan.md");
    let names: Vec<_> = fs::read_dir(fx.paths.home.join("joedocs/plans"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["draft plan.md"]);

    let same_file = fx
        .store
        .rename(&actor(), "JD-1", "draft plan?", None)
        .unwrap();
    assert_eq!(same_file.path, "joedocs/plans/draft plan.md");

    let err = fx
        .store
        .rename(&actor(), "JD-1", "draft plan?", None)
        .unwrap_err();
    assert!(
        err.to_string().contains("already the document's title"),
        "{err}"
    );
    let old = fx.store.get("JD-1", Some(1)).unwrap();
    assert!(old.markdown.contains("title: Draft plan\n"));
    assert_eq!(old.revision.path, "joedocs/plans/Draft plan.md");
}

#[test]
fn front_matter_keys_can_be_set_and_removed() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let set = fields(json!({"x_owner": "joel", "status": "approved", "tags": ["a"]}));
    let changed = fx
        .store
        .change_front_matter(&actor(), "JD-1", &set, &[], Some(1))
        .unwrap();
    assert_eq!(changed.front_matter["status"], json!("approved"));
    let changed = fx
        .store
        .change_front_matter(
            &actor(),
            "JD-1",
            &Fields::new(),
            &["x_owner".to_owned()],
            None,
        )
        .unwrap();
    assert!(!changed.front_matter.contains_key("x_owner"));
    assert_eq!(changed.revision, 3);
    assert!(read(&fx, &changed.path).ends_with("tags:\n- a\n---\nBody\n"));
    assert!(git_log(&fx).starts_with("laptop|Change front matter of JD-1|front_matter\n"));

    let err = fx
        .store
        .change_front_matter(&actor(), "JD-1", &Fields::new(), &[], None)
        .unwrap_err();
    assert!(err.to_string().contains("nothing to change"), "{err}");
    let err = fx
        .store
        .change_front_matter(&actor(), "JD-1", &Fields::new(), &["tags".into()], None)
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid front_matter: \"tags\" cannot be removed"
    );
    let err = fx
        .store
        .update(
            &actor(),
            Update {
                front_matter: fields(json!({"revision": 1})),
                ..update("JD-1", "x", 3)
            },
        )
        .unwrap_err();
    assert!(err.to_string().contains("owned by the server"), "{err}");
}

/// The writing key's ID goes into `created_by_key` and `updated_by_key`,
/// each right after its name key (JD-108 REQ-08). A write with no API key
/// removes `updated_by_key` and keeps `created_by_key` (D-07); clients can
/// neither set nor remove them.
#[test]
fn a_keys_writes_record_its_id_after_its_name() {
    let mut fx = fixture();
    let keyed = |id: &str| Actor::new("laptop", "claude-code").with_key(id);
    let plan = NewDocument {
        front_matter: fields(json!({"planner_model": "unknown"})),
        ..new_doc("Plan")
    };
    let created = fx.store.create(&keyed("k1"), plan).unwrap();
    assert_eq!(created.front_matter["created_by_key"], "k1");
    assert_eq!(created.front_matter["updated_by_key"], "k1");
    let text = read(&fx, &created.path);
    assert!(
        text.contains("created_by: laptop\ncreated_by_key: k1\nupdated: ")
            && text.contains("updated_by: laptop\nupdated_by_key: k1\nclient: "),
        "{text}"
    );

    let changed = fx
        .store
        .update(&keyed("k2"), update("JD-1", "Two\n", 1))
        .unwrap();
    assert_eq!(changed.front_matter["created_by_key"], "k1");
    assert_eq!(changed.front_matter["updated_by_key"], "k2");

    // The web interface and the admin API write with no API key.
    let changed = fx
        .store
        .update(
            &Actor::new("dev", "joedocs-web"),
            update("JD-1", "Three\n", 2),
        )
        .unwrap();
    assert_eq!(changed.front_matter["created_by_key"], "k1");
    assert!(!changed.front_matter.contains_key("updated_by_key"));
    assert!(!read(&fx, &changed.path).contains("updated_by_key"));

    for key in ["created_by_key", "updated_by_key"] {
        let err = fx
            .store
            .update(
                &keyed("k2"),
                Update {
                    front_matter: fields(json!({key: "forged"})),
                    ..update("JD-1", "x", 3)
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("owned by the server"), "{err}");
        let err = fx
            .store
            .change_front_matter(
                &keyed("k2"),
                "JD-1",
                &Fields::new(),
                &[key.to_owned()],
                Some(3),
            )
            .unwrap_err();
        assert!(err.to_string().contains("owned by the server"), "{err}");
    }
}

/// A document written with no API key, as every document before 0.6.7
/// was, has neither key, and a change keeps it so.
#[test]
fn a_document_with_no_key_ids_gets_none_from_a_keyless_write() {
    let mut fx = fixture();
    let created = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    assert!(!created.front_matter.contains_key("created_by_key"));
    assert!(!created.front_matter.contains_key("updated_by_key"));
    let before = read(&fx, &created.path);
    let got = fx.store.get("JD-1", None).unwrap();
    assert_eq!(got.revision.revision, 1);
    assert_eq!(read(&fx, &created.path), before, "a read writes nothing");
    let changed = fx
        .store
        .update(&actor().with_key("k9"), update("JD-1", "Two\n", 1))
        .unwrap();
    assert!(!changed.front_matter.contains_key("created_by_key"));
    assert_eq!(changed.front_matter["updated_by_key"], "k9");
}

#[test]
fn archive_removes_the_file_but_keeps_the_history() {
    let mut fx = fixture();
    let created = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let err = fx.store.archive(&actor(), "JD-1", "  ").unwrap_err();
    assert_eq!(err.to_string(), "invalid reason: must not be empty");

    let archived = fx
        .store
        .archive(&actor(), "JD-1", "superseded by JD-2")
        .unwrap();
    assert_eq!(archived.revision, 2);
    assert_eq!(archived.archived_at, "2026-10-26T07:33:20Z");
    assert!(
        !fx.paths.home.join("joedocs/plans").exists(),
        "empty folders are removed"
    );
    assert_eq!(
        vault_files(&fx.paths.home),
        Vec::<String>::new(),
        "the project folder is empty"
    );
    assert!(git_log(&fx).starts_with("laptop|Archive JD-1: superseded by JD-2|archive\n"));
    assert_eq!(fx.store.projects().unwrap()[0].documents, 0);

    assert_eq!(
        fx.store.get("JD-1", None).unwrap_err().to_string(),
        "document JD-1 is archived"
    );
    assert!(matches!(
        fx.store.update(&actor(), update("JD-1", "x", 2)),
        Err(Error::Archived(_))
    ));
    let again = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    assert_eq!(
        again.path, created.path,
        "archived documents free their path"
    );
}

#[test]
fn get_reports_missing_documents_and_revisions() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    assert_eq!(
        fx.store.get("JD-9", None).unwrap_err().to_string(),
        "document JD-9 does not exist"
    );
    assert_eq!(
        fx.store.get("JD-1", Some(2)).unwrap_err().to_string(),
        "invalid version: JD-1 has revisions 1 to 1"
    );
    assert!(fx.store.get("JD-1", Some(0)).is_err());
    assert_eq!(
        fx.store.get("plan", None).unwrap_err().to_string(),
        "invalid document_id: \"plan\" is not a document ID like JD-42"
    );
}

/// Three projects: joedocs and infra with two documents each, other with
/// one, all updated at the same time.
fn across_fixture() -> Fixture {
    let mut fx = fixture();
    fx.store.add_project("infra", "IN", None).unwrap();
    fx.store.add_project("other", "OT", None).unwrap();
    // The same updated time for every document, so ties decide the order.
    for (project, title, doc_type, status) in [
        ("joedocs", "Plan A", "plans", "draft"),
        ("infra", "Plan B", "plans", "draft"),
        ("joedocs", "Idea C", "ideas", "done"),
        ("infra", "Note D", "notes", "review"),
        ("other", "Plan E", "plans", "draft"),
    ] {
        let mut doc = new_doc(title);
        project.clone_into(&mut doc.project);
        doc.doc_type = Some(doc_type.into());
        doc.status = Some(status.into());
        fx.store.create(&actor(), doc).unwrap();
    }
    fx
}

fn across(projects: &[&str]) -> ListAcross {
    ListAcross {
        projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        doc_types: Vec::new(),
        statuses: Vec::new(),
        marked: None,
        sort: Sort::UpdatedDesc,
        start: 1,
        limit: 10,
    }
}

#[test]
fn listing_across_projects_types_and_statuses() {
    let fx = across_fixture();
    let ids =
        |listing: &Listing| -> Vec<String> { listing.items.iter().map(|d| d.id.clone()).collect() };
    let mut request = ListAcross {
        projects: vec!["joedocs".into(), "infra".into()],
        doc_types: Vec::new(),
        statuses: Vec::new(),
        marked: None,
        sort: Sort::UpdatedDesc,
        start: 1,
        limit: 10,
    };
    // Ties (all updated at once) break by project, then number, in the
    // sort's direction: infra was added after joedocs.
    let all = fx.store.list_across(&request).unwrap();
    assert_eq!(ids(&all), ["IN-2", "IN-1", "JD-2", "JD-1"]);
    assert_eq!(all.total, 4);
    request.sort = Sort::UpdatedAsc;
    assert_eq!(
        ids(&fx.store.list_across(&request).unwrap()),
        ["JD-1", "JD-2", "IN-1", "IN-2"]
    );
    // ID order is by project key, then number.
    request.sort = Sort::IdAsc;
    assert_eq!(
        ids(&fx.store.list_across(&request).unwrap()),
        ["IN-1", "IN-2", "JD-1", "JD-2"]
    );
    request.sort = Sort::IdDesc;
    assert_eq!(
        ids(&fx.store.list_across(&request).unwrap()),
        ["JD-2", "JD-1", "IN-2", "IN-1"]
    );
    // Several types and statuses.
    request.sort = Sort::IdAsc;
    request.doc_types = vec!["plans".into(), "notes".into()];
    assert_eq!(
        ids(&fx.store.list_across(&request).unwrap()),
        ["IN-1", "IN-2", "JD-1"]
    );
    request.statuses = vec!["review".into(), "done".into()];
    assert_eq!(ids(&fx.store.list_across(&request).unwrap()), ["IN-2"]);
    // Paging across projects; a project named twice counts once.
    request.doc_types.clear();
    request.statuses.clear();
    request.projects = vec!["joedocs".into(), "infra".into(), "joedocs".into()];
    request.limit = 3;
    let first = fx.store.list_across(&request).unwrap();
    assert_eq!(ids(&first), ["IN-1", "IN-2", "JD-1"]);
    assert_eq!((first.total, first.next_start), (4, Some(4)));
    request.start = 4;
    assert_eq!(ids(&fx.store.list_across(&request).unwrap()), ["JD-2"]);
}

#[test]
fn listing_one_project_across_is_listing_it_and_refusals_name_the_fault() {
    let fx = across_fixture();
    // One project, one type and one status: exactly what `list` gives.
    for sort in [
        Sort::UpdatedDesc,
        Sort::CreatedAsc,
        Sort::Title,
        Sort::StatusDesc,
    ] {
        let one = ListAcross {
            projects: vec!["infra".into()],
            doc_types: vec!["plans".into()],
            statuses: vec!["draft".into()],
            marked: None,
            sort,
            start: 1,
            limit: 10,
        };
        let single = ListRequest {
            project: "infra".into(),
            doc_type: Some("plans".into()),
            status: Some("draft".into()),
            sort,
            start: 1,
            limit: 10,
        };
        assert_eq!(
            fx.store.list_across(&one).unwrap(),
            fx.store.list(&single).unwrap()
        );
    }
    // Refusals name what is wrong.
    for (edit, message) in [
        (
            Box::new(|r: &mut ListAcross| r.projects = vec!["joedocs".into(), "nope".into()])
                as Box<dyn Fn(&mut ListAcross)>,
            "project nope",
        ),
        (Box::new(|r| r.projects.clear()), "invalid project"),
        (
            Box::new(|r| r.doc_types = vec!["memo".into()]),
            "invalid type",
        ),
        (
            Box::new(|r| r.statuses = vec!["open".into()]),
            "invalid status",
        ),
        (Box::new(|r| r.start = 0), "invalid start"),
    ] {
        let mut bad = across(&["joedocs", "infra"]);
        edit(&mut bad);
        let err = fx.store.list_across(&bad).unwrap_err().to_string();
        assert!(err.starts_with(message), "{message}: {err}");
    }
}

#[test]
fn list_filters_sorts_and_pages() {
    let mut fx = fixture();
    for title in ["B", "A", "C"] {
        fx.store.create(&actor(), new_doc(title)).unwrap();
        fx.clock.advance(1);
    }
    let mut idea = new_doc("Idea");
    idea.doc_type = Some("ideas".into());
    idea.status = Some("done".into());
    fx.store.create(&actor(), idea).unwrap();

    let mut request = ListRequest {
        project: "joedocs".into(),
        doc_type: Some("plans".into()),
        status: None,
        sort: Sort::Title,
        start: 1,
        limit: 2,
    };
    let page = fx.store.list(&request).unwrap();
    let titles: Vec<_> = page.items.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, ["A", "B"]);
    assert_eq!((page.total, page.next_start), (3, Some(3)));
    request.start = 3;
    let page = fx.store.list(&request).unwrap();
    assert_eq!(page.items[0].title, "C");
    assert_eq!(page.next_start, None);

    request.doc_type = Some("all".into());
    request.start = 1;
    request.limit = 10;
    request.sort = Sort::UpdatedDesc;
    let page = fx.store.list(&request).unwrap();
    assert_eq!(page.items[0].id, "JD-4");
    request.status = Some("done".into());
    assert_eq!(fx.store.list(&request).unwrap().total, 1);

    for (edit, message) in [
        (
            Box::new(|r: &mut ListRequest| r.start = 0) as Box<dyn Fn(&mut ListRequest)>,
            "invalid start",
        ),
        (Box::new(|r| r.limit = 0), "invalid limit"),
        (Box::new(|r| r.limit = MAX_LIST_LIMIT + 1), "invalid limit"),
        (
            Box::new(|r| r.doc_type = Some("memo".into())),
            "invalid type",
        ),
        (
            Box::new(|r| r.status = Some("open".into())),
            "invalid status",
        ),
        (Box::new(|r| r.project = "nope".into()), "project nope"),
    ] {
        let mut bad = request.clone();
        edit(&mut bad);
        let err = fx.store.list(&bad).unwrap_err().to_string();
        assert!(err.starts_with(message), "{err}");
    }
}

#[test]
fn a_failed_history_commit_changes_nothing() {
    let mut fx = fixture();
    let created = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let before = read(&fx, &created.path);
    fx.fail.store(true, Ordering::SeqCst);

    let err = fx
        .store
        .update(&actor(), update("JD-1", "x", 1))
        .unwrap_err();
    assert_eq!(err.to_string(), "git commit failed: injected");
    assert_eq!(read(&fx, &created.path), before);
    assert!(fx.store.rename(&actor(), "JD-1", "Other", None).is_err());
    assert!(!fx.paths.home.join("joedocs/plans/Other.md").exists());
    assert_eq!(read(&fx, &created.path), before);
    assert!(fx.store.archive(&actor(), "JD-1", "x").is_err());
    assert_eq!(read(&fx, &created.path), before);
    assert!(fx.store.create(&actor(), new_doc("New")).is_err());
    assert!(!fx.paths.home.join("joedocs/plans/New.md").exists());

    fx.fail.store(false, Ordering::SeqCst);
    assert_eq!(fx.store.get("JD-1", None).unwrap().document.revision, 1);
    assert_eq!(
        fx.store.create(&actor(), new_doc("New")).unwrap().id,
        "JD-2"
    );
    assert_eq!(
        fx.store
            .update(&actor(), update("JD-1", "x", 1))
            .unwrap()
            .revision,
        2
    );
}

/// A move that rewrites links is two commits, recorded together or not at
/// all (JD-164 AMD02-D-03).
#[test]
fn a_move_whose_links_cannot_be_recorded_changes_nothing() {
    let mut fx = fixture();
    let link = "((JD-1/one))\n";
    for title in ["Source", "Target", "Third"] {
        let document = NewDocument {
            content: link.into(),
            multifile: true,
            ..new_doc(title)
        };
        fx.store.create(&actor(), document).unwrap();
    }
    let file = crate::store::NewFile {
        document_id: "JD-1".into(),
        file: "one".into(),
        content: link.into(),
        ..crate::store::NewFile::default()
    };
    fx.store.create_file(&actor(), &file).unwrap();
    let state = |fx: &Fixture| {
        let texts = vault_files(&fx.paths.home)
            .into_iter()
            .map(|path| (read(fx, &path), path));
        let revisions =
            ["JD-1", "JD-2", "JD-3"].map(|id| fx.store.get(id, None).unwrap().document.revision);
        let texts: Vec<(String, String)> = texts.collect();
        (texts, revisions, git_log(fx))
    };
    let before = state(&fx);
    let options = crate::store::MoveOptions {
        rewrite_links: true,
        ..crate::store::MoveOptions::default()
    };
    let relink = |fx: &mut Fixture| {
        fx.store
            .move_file_with(&actor(), "JD-1", "one", "JD-2", None, options)
    };
    for made in [0, 1] {
        fx.commits_left.store(made, Ordering::SeqCst);
        let error = relink(&mut fx).unwrap_err();
        assert!(matches!(error, Error::History(_)), "{made}: {error}");
        fx.commits_left.store(usize::MAX, Ordering::SeqCst);
        assert_eq!(state(&fx), before, "{made}");
        assert_eq!(fx.store.check().unwrap().problems(), 0, "{made}");
    }
    // The next write works, and then the move.
    fx.store
        .append(&actor(), "JD-3", "More.\n", None, None)
        .unwrap();
    let moved = relink(&mut fx).unwrap();
    assert_eq!((moved.source_revision, moved.target_revision), (4, 3));
    assert_eq!(moved.relinked.len(), 3);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn writes_stop_when_the_history_moved_without_the_index() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fs::write(fx.paths.home.join("stray.md"), "x").unwrap();
    git_for(&fx.paths)
        .commit(&Commit {
            paths: vec!["stray.md".into()],
            author: "someone".into(),
            at: jiff::Timestamp::UNIX_EPOCH,
            message: "outside".into(),
        })
        .unwrap();
    let err = fx
        .store
        .update(&actor(), update("JD-1", "x", 1))
        .unwrap_err();
    assert!(matches!(err, Error::OutOfSync { .. }), "{err}");
    assert!(err.to_string().contains("writes are refused"), "{err}");
}

#[test]
fn projects_are_validated_and_unique() {
    let mut fx = fixture();
    let project = fx.store.add_project("alpha", "AL", None).unwrap();
    assert_eq!(project.title, "alpha");
    let err = |result: Result<ProjectRow, Error>| result.unwrap_err().to_string();
    assert_eq!(
        err(fx.store.add_project("alpha", "AX", None)),
        "project alpha already exists"
    );
    assert_eq!(
        err(fx.store.add_project("beta", "AL", None)),
        "project key AL (used by alpha) already exists"
    );
    assert!(err(fx.store.add_project("Beta", "BE", None)).starts_with("invalid project"));
    assert!(err(fx.store.add_project("beta", "be", None)).starts_with("invalid key"));
    assert!(err(fx.store.add_project("beta", "BE", Some(""))).starts_with("invalid title"));
    let names: Vec<_> = fx
        .store
        .projects()
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["alpha", "joedocs"]);
}

#[test]
fn keys_are_created_granted_and_revoked() {
    let mut fx = fixture();
    fx.store.add_project("alpha", "AL", None).unwrap();
    let grants = ["joedocs:write".parse().unwrap()];
    let created = fx
        .store
        .create_key("laptop", &grants, &CountingRandom(7))
        .unwrap();
    assert_eq!(created.key.id, "0708090a0b0c");
    let (id, secret) = crate::auth::parse_token(&created.token).unwrap();
    assert_eq!(id, created.key.id);
    assert!(!secret_is_empty(&secret));

    let err = fx
        .store
        .create_key("laptop", &[], &CountingRandom(1))
        .unwrap_err();
    assert_eq!(err.to_string(), "API key laptop already exists");
    let err = fx
        .store
        .create_key("desk", &["nope:read".parse().unwrap()], &CountingRandom(2))
        .unwrap_err();
    assert_eq!(err.to_string(), "project nope does not exist");
    assert_eq!(
        fx.store.keys().unwrap().len(),
        1,
        "failed creates leave nothing"
    );
    assert!(
        fx.store
            .create_key("Desk", &[], &CountingRandom(3))
            .unwrap_err()
            .to_string()
            .starts_with("invalid name")
    );

    let key = fx
        .store
        .grant("laptop", &["alpha:read".parse().unwrap()])
        .unwrap();
    assert_eq!(key.grants.len(), 2);
    assert_eq!(key.grants[0].permission, Permission::Read);
    assert!(fx.store.grant("laptop", &[]).is_err());
    assert!(matches!(
        fx.store.grant("nobody", &grants),
        Err(Error::KeyNotFound(_))
    ));

    let revoked = fx.store.revoke("laptop").unwrap();
    assert!(revoked.revoked_at.is_some());
    assert_eq!(
        fx.store.revoke("laptop").unwrap().revoked_at,
        revoked.revoked_at
    );
    assert!(
        fx.store
            .grant("laptop", &grants)
            .unwrap_err()
            .to_string()
            .contains("revoked")
    );
    assert!(matches!(
        fx.store.revoke("nobody"),
        Err(Error::KeyNotFound(_))
    ));
}

fn secret_is_empty(secret: &secrecy::SecretString) -> bool {
    use secrecy::ExposeSecret as _;
    secret.expose_secret().is_empty()
}

#[test]
fn actors_tidy_the_client_name() {
    let actor = Actor::new("laptop", "  Claude\tCode \n");
    assert_eq!((actor.name(), actor.client()), ("laptop", "Claude Code"));
    assert_eq!(Actor::new("x", &"c".repeat(100)).client().len(), 64);
}

#[test]
fn store_exposes_its_paths_and_settings() {
    let fx = fixture();
    assert_eq!(fx.store.paths(), &fx.paths);
    assert_eq!(fx.store.settings().default_type, "home");
    assert!(format!("{:?}", fx.store).starts_with("Store {"));
    assert!(fx.paths.lock_file().ends_with("state/joedocs.lock"));
}

#[test]
fn tokens_authenticate_until_revoked() {
    let mut fx = fixture();
    let created = fx
        .store
        .create_key(
            "laptop",
            &["joedocs:read".parse().unwrap()],
            &CountingRandom(3),
        )
        .unwrap();
    let key = fx.store.authenticate(&created.token).unwrap().unwrap();
    assert_eq!(key.name, "laptop");
    assert_eq!(
        fx.store.keys().unwrap()[0].last_used_at.as_deref(),
        Some("2026-10-26T07:33:20Z")
    );

    let token = secrecy::ExposeSecret::expose_secret(&created.token);
    let wrong_secret = format!(
        "{}{}",
        &token[..token.len() - 1],
        if token.ends_with('0') { "1" } else { "0" }
    );
    let unknown_id = format!("jd_ffffffffffff_{}", &token[16..]);
    for bad in [wrong_secret, unknown_id, "nonsense".to_owned()] {
        assert!(fx.store.authenticate(&bad.into()).unwrap().is_none());
    }
    fx.store.revoke("laptop").unwrap();
    assert!(fx.store.authenticate(&created.token).unwrap().is_none());
}

#[test]
fn grants_are_removed_all_or_nothing() {
    let mut fx = fixture();
    fx.store.add_project("alpha", "AL", None).unwrap();
    fx.store.add_project("beta", "BE", None).unwrap();
    let grants = [
        "joedocs:write".parse().unwrap(),
        "alpha:read".parse().unwrap(),
    ];
    fx.store
        .create_key("laptop", &grants, &CountingRandom(7))
        .unwrap();
    let names = |key: &KeyRow| {
        key.grants
            .iter()
            .map(|g| g.project.clone())
            .collect::<Vec<_>>()
    };
    let key = fx.store.ungrant("laptop", &["alpha".to_owned()]).unwrap();
    assert_eq!(names(&key), ["joedocs"]);
    let refusals = [
        (vec!["alpha"], "API key laptop has no grant on alpha"),
        (vec!["beta"], "API key laptop has no grant on beta"),
        (vec!["nope"], "project nope does not exist"),
        (vec!["joedocs", "nope"], "project nope does not exist"),
        (
            vec!["joedocs", "alpha"],
            "API key laptop has no grant on alpha",
        ),
    ];
    for (projects, message) in refusals {
        let projects: Vec<String> = projects.into_iter().map(str::to_owned).collect();
        let err = fx.store.ungrant("laptop", &projects).unwrap_err();
        assert!(err.to_string().contains(message), "{projects:?}: {err}");
        assert!(err.is_user_error());
    }
    let left = fx.store.keys().unwrap();
    assert_eq!(names(&left[0]), ["joedocs"], "refusals change nothing");
    assert!(fx.store.ungrant("laptop", &[]).is_err());
    assert!(matches!(
        fx.store.ungrant("nobody", &["joedocs".to_owned()]),
        Err(Error::KeyNotFound(_))
    ));
    let key = fx.store.ungrant("laptop", &["joedocs".to_owned()]).unwrap();
    assert!(key.grants.is_empty(), "a key may be left with no grants");
    assert!(key.revoked_at.is_none());
    fx.store.revoke("laptop").unwrap();
    let err = fx
        .store
        .ungrant("laptop", &["joedocs".to_owned()])
        .unwrap_err();
    assert!(err.to_string().contains("is revoked"), "{err}");
}

#[test]
fn rotating_a_key_replaces_its_token_but_keeps_its_id_and_grants() {
    let mut fx = fixture();
    let grants = ["joedocs:write".parse().unwrap()];
    let created = fx
        .store
        .create_key("laptop", &grants, &CountingRandom(3))
        .unwrap();
    let rotated = fx.store.rotate_key("laptop", &CountingRandom(90)).unwrap();
    assert_eq!(rotated.key.id, created.key.id);
    assert_eq!(rotated.key.grants, created.key.grants);
    let (id, _) = crate::auth::parse_token(&rotated.token).unwrap();
    assert_eq!(id, created.key.id);
    assert!(fx.store.authenticate(&created.token).unwrap().is_none());
    let key = fx.store.authenticate(&rotated.token).unwrap().unwrap();
    assert_eq!(key.name, "laptop");

    assert!(matches!(
        fx.store.rotate_key("nobody", &CountingRandom(1)),
        Err(Error::KeyNotFound(_))
    ));
    fx.store.revoke("laptop").unwrap();
    let err = fx
        .store
        .rotate_key("laptop", &CountingRandom(5))
        .unwrap_err();
    assert!(err.to_string().contains("is revoked"), "{err}");
    assert!(fx.store.authenticate(&rotated.token).unwrap().is_none());
}

#[test]
fn reactivating_a_revoked_key_gives_it_a_new_token_and_its_grants_back() {
    let mut fx = fixture();
    fx.store.add_project("demo", "DM", None).unwrap();
    let grants = [
        "joedocs:write".parse().unwrap(),
        "demo:read".parse().unwrap(),
    ];
    let created = fx
        .store
        .create_key("laptop", &grants, &CountingRandom(3))
        .unwrap();
    fx.store.rename_key("laptop", "laptop-2").unwrap();
    let revoked = fx.store.revoke("laptop-2").unwrap();
    assert!(revoked.revoked_at.is_some());

    let back = fx
        .store
        .reactivate_key("laptop-2", &CountingRandom(90))
        .unwrap();
    // The same key: its ID, name, grants and creation time stay.
    assert_eq!(back.key.id, created.key.id);
    assert_eq!(back.key.name, "laptop-2");
    assert_eq!(back.key.grants, created.key.grants);
    assert_eq!(back.key.created_at, created.key.created_at);
    assert!(back.key.revoked_at.is_none());
    let listed = fx.store.keys().unwrap();
    let row = listed.iter().find(|k| k.id == created.key.id).unwrap();
    assert!(row.revoked_at.is_none());
    assert_eq!(row.grants, created.key.grants);
    // Its past name stays recorded, and taken.
    let past: Vec<String> = fx
        .store
        .key_names(&created.key.id)
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(past, ["laptop"]);
    // The revoked token never works again; the new one does.
    let (id, _) = crate::auth::parse_token(&back.token).unwrap();
    assert_eq!(id, created.key.id);
    assert!(fx.store.authenticate(&created.token).unwrap().is_none());
    let key = fx.store.authenticate(&back.token).unwrap().unwrap();
    assert_eq!(key.name, "laptop-2");
}

#[test]
fn only_a_revoked_key_can_be_reactivated() {
    let mut fx = fixture();
    let created = fx
        .store
        .create_key(
            "laptop",
            &["joedocs:write".parse().unwrap()],
            &CountingRandom(3),
        )
        .unwrap();
    let err = fx
        .store
        .reactivate_key("laptop", &CountingRandom(5))
        .unwrap_err();
    assert!(matches!(err, Error::Invalid { .. }), "{err}");
    assert!(
        err.to_string()
            .contains("API key laptop is not revoked; rotate it to get a new token"),
        "{err}"
    );
    // Refused, so the token is unchanged.
    assert!(fx.store.authenticate(&created.token).unwrap().is_some());
    assert!(matches!(
        fx.store.reactivate_key("nobody", &CountingRandom(1)),
        Err(Error::KeyNotFound(_))
    ));
}

#[test]
fn a_revoked_key_is_refused_with_a_pointer_to_reactivate() {
    let mut fx = fixture();
    fx.store
        .create_key(
            "laptop",
            &["joedocs:write".parse().unwrap()],
            &CountingRandom(3),
        )
        .unwrap();
    fx.store.revoke("laptop").unwrap();
    let grant = fx
        .store
        .grant("laptop", &["joedocs:read".parse().unwrap()])
        .unwrap_err();
    let ungrant = fx
        .store
        .ungrant("laptop", &["joedocs".to_owned()])
        .unwrap_err();
    let rotate = fx
        .store
        .rotate_key("laptop", &CountingRandom(5))
        .unwrap_err();
    let rename = fx.store.rename_key("laptop", "laptop-2").unwrap_err();
    for (err, says) in [
        (grant, "API key laptop is revoked; reactivate it first"),
        (ungrant, "API key laptop is revoked; reactivate it first"),
        (
            rotate,
            "API key laptop is revoked; reactivate it to get a new token",
        ),
        (rename, "API key laptop is revoked; reactivate it first"),
    ] {
        assert!(matches!(err, Error::Invalid { .. }), "{err}");
        assert!(err.to_string().contains(says), "{err}");
        assert!(!err.to_string().contains("create a new key"), "{err}");
    }
}

#[test]
fn documents_map_to_projects_by_key() {
    let fx = fixture();
    assert_eq!(
        fx.store.project_of_document("jd-99").unwrap().unwrap().name,
        "joedocs"
    );
    assert!(fx.store.project_of_document("XX-1").unwrap().is_none());
    assert!(fx.store.project_of_document("joedocs").is_err());
    assert_eq!(fx.store.project("joedocs").unwrap().unwrap().key, "JD");
    assert!(fx.store.project("JD").unwrap().is_none());
    fx.store
        .audit("k", &actor(), "archive_document", Some("JD-1"), "ok")
        .unwrap();
}

/// The field and message of an `Error::Invalid`, or a description of what
/// came back instead.
fn invalid_parts<T: std::fmt::Debug>(result: Result<T, Error>) -> (String, String) {
    match result {
        Err(Error::Invalid { field, message }) => (field.to_owned(), message),
        other => (format!("not invalid: {other:?}"), String::new()),
    }
}

fn replacement(old: &str, new: &str) -> Replacement {
    Replacement {
        old: old.into(),
        new: new.into(),
    }
}

#[test]
fn changes_that_change_nothing_are_refused() {
    let mut fx = fixture();
    let mut request = new_doc("Plan");
    request.front_matter = fields(json!({"x_owner": "joel"}));
    let created = fx.store.create(&actor(), request).unwrap();
    let file = read(&fx, &created.path);
    let log = git_log(&fx);

    let edits = [
        vec![replacement("Body", "Body")],
        vec![replacement("Body", "Text"), replacement("Text", "Body")],
    ];
    for edits in edits {
        assert_eq!(
            invalid_parts(fx.store.edit(&actor(), "JD-1", &edits, Some(1), None)),
            ("edits".into(), "the edits leave the body unchanged".into())
        );
    }
    let same = [
        update("JD-1", "Body\n", 1),
        Update {
            front_matter: fields(json!({"x_owner": "joel", "status": "draft"})),
            ..update("JD-1", "Body\n", 1)
        },
    ];
    for change in same {
        assert_eq!(
            invalid_parts(fx.store.update(&actor(), change)),
            (
                "content".into(),
                "the content and front matter are unchanged".into()
            )
        );
    }
    let current = fields(json!({"x_owner": "joel", "status": "draft"}));
    assert_eq!(
        invalid_parts(
            fx.store
                .change_front_matter(&actor(), "JD-1", &current, &[], Some(1))
        ),
        (
            "front_matter".into(),
            "nothing would change; the keys already have these values".into()
        )
    );
    // Removing a key that is not set was already refused.
    let (field, message) = invalid_parts(fx.store.change_front_matter(
        &actor(),
        "JD-1",
        &Fields::new(),
        &["x_due".to_owned()],
        None,
    ));
    assert_eq!(field, "front_matter");
    assert!(message.contains("is not set"), "{message}");

    assert_eq!(fx.store.get("JD-1", None).unwrap().document.revision, 1);
    assert_eq!(fx.store.history("JD-1", 1, 10).unwrap().revisions.len(), 1);
    assert_eq!(read(&fx, &created.path), file);
    assert_eq!(git_log(&fx), log);
}

#[test]
fn changes_to_only_the_body_or_only_the_front_matter_still_succeed() {
    let mut fx = fixture();
    let mut request = new_doc("Plan");
    request.front_matter = fields(json!({"x_owner": "joel"}));
    fx.store.create(&actor(), request).unwrap();

    let body_only = Update {
        front_matter: fields(json!({"x_owner": "joel"})),
        ..update("JD-1", "New body\n", 1)
    };
    assert_eq!(fx.store.update(&actor(), body_only).unwrap().revision, 2);
    let front_matter_only = Update {
        front_matter: fields(json!({"x_owner": "ana"})),
        ..update("JD-1", "New body\n", 2)
    };
    assert_eq!(
        fx.store
            .update(&actor(), front_matter_only)
            .unwrap()
            .revision,
        3
    );
    let set = fields(json!({"x_owner": "ana", "status": "review"}));
    assert_eq!(
        fx.store
            .change_front_matter(&actor(), "JD-1", &set, &[], Some(3))
            .unwrap()
            .revision,
        4
    );
    let edits = [
        replacement("New", "Old"),
        replacement("Old body", "Final body"),
    ];
    assert_eq!(
        fx.store
            .edit(&actor(), "JD-1", &edits, Some(4), None)
            .unwrap()
            .revision,
        5
    );
}

#[test]
fn a_stale_revision_is_reported_before_a_no_op() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store
        .update(&actor(), update("JD-1", "Text\n", 1))
        .unwrap();
    let no_op = [replacement("Text", "Text")];
    assert!(matches!(
        fx.store.edit(&actor(), "JD-1", &no_op, Some(1), None),
        Err(Error::Conflict { current: 2, .. })
    ));
    assert!(matches!(
        fx.store.update(&actor(), update("JD-1", "Text\n", 1)),
        Err(Error::Conflict { current: 2, .. })
    ));
}

// --- INDEX.md (no longer maintained, JD-84 REQ-03) -------------------------

/// Every `INDEX.md` in the vault, vault-relative.
fn index_files(home: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = vec![home.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.file_name().is_some_and(|n| n == "INDEX.md") {
                found.push(path.strip_prefix(home).unwrap().display().to_string());
            }
        }
    }
    found.sort();
    found
}

#[test]
fn no_change_writes_an_index_file() {
    let mut fx = fixture();
    fx.store.add_project("other", "OT", None).unwrap();
    let created = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store
        .update(&actor(), update("JD-1", "New\n", created.revision))
        .unwrap();
    fx.store
        .rename(&actor(), "JD-1", "Renamed plan", None)
        .unwrap();
    let mut folder = new_doc("Folder");
    folder.multifile = true;
    fx.store.create(&actor(), folder).unwrap();
    fx.store.archive(&actor(), "JD-1", "done with it").unwrap();
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    fx.store.reindex().unwrap();
    fx.store.retire_index_files();
    assert_eq!(index_files(&fx.paths.home), Vec::<String>::new());
}

#[test]
fn index_files_left_in_a_vault_become_the_notice_once() {
    let mut fx = fixture();
    let mut folder = new_doc("Folder");
    folder.multifile = true;
    let created = fx.store.create(&actor(), folder).unwrap();
    let project = fx.paths.home.join("joedocs/INDEX.md");
    let folder_index = fx
        .paths
        .home
        .join(&created.path)
        .parent()
        .unwrap()
        .join("INDEX.md");
    fs::write(&project, "# joedocs (JD)\n\nold table\n").unwrap();
    fs::write(&folder_index, "# JD-1 Folder\n\nold list\n").unwrap();

    fx.store.retire_index_files();
    assert_eq!(fs::read_to_string(&project).unwrap(), index_file::RETIRED);
    assert_eq!(
        fs::read_to_string(&folder_index).unwrap(),
        index_file::RETIRED
    );

    // Written once: a second pass, and `reindex`, leave it alone.
    let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    File::options()
        .write(true)
        .open(&project)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    fx.store.retire_index_files();
    fx.store.reindex().unwrap();
    assert_eq!(
        fs::metadata(&project).unwrap().modified().unwrap(),
        long_ago
    );

    // A deleted one is never created again.
    fs::remove_file(&project).unwrap();
    fx.store.reindex().unwrap();
    fx.store.retire_index_files();
    assert!(!project.exists());

    // Reserved paths: never unknown, never stale.
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0, "{report:?}");
}

#[test]
fn reindex_retires_index_files_too() {
    let mut fx = fixture();
    let path = fx.paths.home.join("joedocs/INDEX.md");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "edited by hand\n").unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), index_file::RETIRED);
}

#[test]
fn check_never_reports_index_files_as_stale() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fs::write(fx.paths.home.join("joedocs/INDEX.md"), "edited by hand\n").unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(legacy_problems(&report), 0, "{report:?}");
    assert_eq!(
        fx.store.summary().unwrap().stale_index_files,
        Vec::<String>::new()
    );
}

/// Everything `tracing` writes while `f` runs, as text.
fn captured_logs(f: impl FnOnce()) -> String {
    #[derive(Clone, Default)]
    struct Buffer(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    let bytes = buffer.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

#[cfg(unix)]
#[test]
fn a_failed_notice_write_warns() {
    // The temporary file cannot be made: a directory is at its name. No
    // permission change, so this holds when the tests run as root too.
    let fx = fixture();
    let dir = fx.paths.home.join("joedocs");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("INDEX.md"), "old\n").unwrap();
    let temp = index_file::temp_name(&dir);
    fs::create_dir(&temp).unwrap();
    let logs = captured_logs(|| fx.store.retire_index_files());
    assert!(logs.contains("WARN"), "{logs}");
    assert!(logs.contains("joedocs/INDEX.md"), "{logs}");
    assert_eq!(fs::read_to_string(dir.join("INDEX.md")).unwrap(), "old\n");
    assert!(temp.is_dir(), "what was there is left alone");
}

#[test]
fn the_notice_never_writes_through_a_file_or_link_beside_it() {
    let fx = fixture();
    let dir = fx.paths.home.join("joedocs");
    fs::create_dir_all(&dir).unwrap();
    let index = dir.join("INDEX.md");
    // The name 0.6.0's first build wrote to: a file, then a link to a file
    // outside the folder.
    let old_temp = dir.join(".INDEX.md.tmp");
    let outside = fx.paths.home.join("outside.txt");
    fs::write(&outside, "outside\n").unwrap();

    fs::write(&index, "old\n").unwrap();
    fs::write(&old_temp, "mine\n").unwrap();
    fx.store.retire_index_files();
    assert_eq!(fs::read_to_string(&index).unwrap(), index_file::RETIRED);
    assert_eq!(fs::read_to_string(&old_temp).unwrap(), "mine\n");

    fs::remove_file(&old_temp).unwrap();
    std::os::unix::fs::symlink(&outside, &old_temp).unwrap();
    fs::write(&index, "old\n").unwrap();
    fx.store.retire_index_files();
    assert_eq!(fs::read_to_string(&index).unwrap(), index_file::RETIRED);
    assert!(
        fs::symlink_metadata(&old_temp)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&old_temp).unwrap(), outside);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");
    assert!(
        !index_file::temp_name(&dir).exists(),
        "no temporary file left"
    );
}

#[test]
fn the_history_ignores_index_files_from_init_and_on_open() {
    let mut fx = fixture();
    let exclude = fx.paths.git_dir().join("info/exclude");
    let lines = |text: &str| text.lines().filter(|l| *l == "/*/INDEX.md").count();
    assert_eq!(lines(&fs::read_to_string(&exclude).unwrap()), 1);

    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fs::write(fx.paths.home.join("joedocs/INDEX.md"), "left over\n").unwrap();
    let status = Command::new("git")
        .arg("--git-dir")
        .arg(fx.paths.git_dir())
        .arg("--work-tree")
        .arg(&fx.paths.home)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(!status.contains("INDEX.md"), "{status}");

    // An older install: the line is missing, other lines are kept.
    fs::write(&exclude, "# local rules\n*.swp").unwrap();
    drop(reopen(&fx));
    let text = fs::read_to_string(&exclude).unwrap();
    assert!(text.starts_with("# local rules\n*.swp\n"), "{text}");
    assert_eq!(lines(&text), 1, "{text}");
    drop(reopen(&fx));
    assert_eq!(fs::read_to_string(&exclude).unwrap(), text, "added once");
}

/// Another store over `fx`'s vault and history.
fn reopen(fx: &Fixture) -> Store {
    Store::open(
        fx.paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&fx.paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap()
}

#[test]
fn check_reports_an_index_file_outside_a_project_as_unknown() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.home.join("stray")).unwrap();
    fs::write(fx.paths.home.join("stray/INDEX.md"), "not a project\n").unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(report.unknown_files, ["stray/INDEX.md"]);
}

// --- Marks (stars, JD-84 REQ-11) ---------------------------------------------

#[test]
fn marks_are_per_user_kept_through_archive_and_go_with_the_user() {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store.create(&actor(), new_doc("Other")).unwrap();
    let alice = fx
        .store
        .create_user("alice", "$argon2id$one-time", &crate::auth::OsRandom)
        .unwrap()
        .row;
    let bob = fx
        .store
        .create_user("bob", "$argon2id$one-time", &crate::auth::OsRandom)
        .unwrap()
        .row;
    // Set twice, or with a lower-case ID: one mark, under the stored ID.
    assert_eq!(
        fx.store.set_mark(&alice.id, "jd-1", STARRED, true).unwrap(),
        "JD-1"
    );
    fx.store.set_mark(&alice.id, "JD-1", STARRED, true).unwrap();
    fx.store.set_mark(&alice.id, "JD-2", STARRED, true).unwrap();
    fx.store.set_mark(&bob.id, "JD-2", STARRED, true).unwrap();
    let all = ["JD-1".to_owned(), "JD-2".to_owned()];
    assert_eq!(
        fx.store.marked_among(&alice.id, STARRED, &all).unwrap(),
        ["JD-1", "JD-2"]
    );
    assert_eq!(
        fx.store.marked_among(&bob.id, STARRED, &all).unwrap(),
        ["JD-2"]
    );
    assert!(!fx.store.has_mark(&bob.id, "JD-1", STARRED).unwrap());
    fx.store
        .set_mark(&alice.id, "JD-2", STARRED, false)
        .unwrap();
    fx.store
        .set_mark(&alice.id, "JD-2", STARRED, false)
        .unwrap();
    assert_eq!(
        fx.store.marked_among(&alice.id, STARRED, &all).unwrap(),
        ["JD-1"]
    );

    // Not a revision, a commit or front matter.
    assert_eq!(fx.store.get("JD-1", None).unwrap().document.revision, 1);
    assert!(!git_log(&fx).contains("star"), "{}", git_log(&fx));

    // Archived: kept, but no new mark; restored: there again. `reindex`
    // keeps marks too.
    fx.store.archive(&actor(), "JD-1", "for now").unwrap();
    let refused = fx
        .store
        .set_mark(&bob.id, "JD-1", STARRED, true)
        .unwrap_err();
    assert!(matches!(refused, Error::Archived(_)), "{refused}");
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    fx.store.reindex().unwrap();
    assert!(fx.store.has_mark(&alice.id, "JD-1", STARRED).unwrap());
    assert!(matches!(
        fx.store
            .set_mark(&alice.id, "JD-99", STARRED, true)
            .unwrap_err(),
        Error::NotFound(_)
    ));

    fx.store.remove_user("alice").unwrap();
    assert_eq!(
        fx.store.marked_among(&alice.id, STARRED, &all).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        fx.store.marked_among(&bob.id, STARRED, &all).unwrap(),
        ["JD-2"]
    );
}

#[test]
fn views_keep_a_users_five_latest_live_documents_and_go_with_the_user() {
    let mut fx = fixture();
    for n in 1..=7 {
        fx.store
            .create(&actor(), new_doc(&format!("Doc {n}")))
            .unwrap();
    }
    let alice = fx
        .store
        .create_user("alice", "$argon2id$one-time", &crate::auth::OsRandom)
        .unwrap()
        .row;
    let bob = fx
        .store
        .create_user("bob", "$argon2id$one-time", &crate::auth::OsRandom)
        .unwrap()
        .row;
    let ids = |docs: Vec<DocumentInfo>| docs.into_iter().map(|d| d.id).collect::<Vec<_>>();
    // Opened one after another (a lower-case ID is the stored one): the
    // newest five, newest first (JD-88 REQ-03).
    for id in ["jd-1", "JD-2", "JD-3", "JD-4", "JD-5", "JD-6"] {
        fx.clock.advance(1);
        fx.store.record_view(&alice.id, id).unwrap();
    }
    assert_eq!(
        ids(fx.store.marked_by(&alice.id, VIEWED, None, 10).unwrap()),
        ["JD-6", "JD-5", "JD-4", "JD-3", "JD-2"]
    );
    // Opened again: first, no duplicate.
    fx.clock.advance(1);
    fx.store.record_view(&alice.id, "JD-3").unwrap();
    assert_eq!(
        ids(fx.store.marked_by(&alice.id, VIEWED, None, 10).unwrap()),
        ["JD-3", "JD-6", "JD-5", "JD-4", "JD-2"]
    );
    // Another user's are their own; a view is not a star.
    fx.store.record_view(&bob.id, "JD-7").unwrap();
    assert_eq!(
        ids(fx.store.marked_by(&bob.id, VIEWED, None, 10).unwrap()),
        ["JD-7"]
    );
    assert_eq!(
        ids(fx.store.marked_by(&alice.id, STARRED, None, 10).unwrap()),
        Vec::<String>::new()
    );
    // An archived document is left out, and no view of it is recorded.
    fx.store.archive(&actor(), "JD-6", "for now").unwrap();
    assert_eq!(
        ids(fx.store.marked_by(&alice.id, VIEWED, None, 10).unwrap()),
        ["JD-3", "JD-5", "JD-4", "JD-2"]
    );
    assert!(matches!(
        fx.store.record_view(&alice.id, "JD-6").unwrap_err(),
        Error::Archived(_)
    ));
    assert!(matches!(
        fx.store.record_view(&alice.id, "JD-99").unwrap_err(),
        Error::NotFound(_)
    ));
    // Not a revision, a commit or a change the Board's stream sees.
    let marker = fx.store.change_marker().unwrap();
    fx.store.record_view(&alice.id, "JD-1").unwrap();
    assert_eq!(fx.store.change_marker().unwrap(), marker);
    assert_eq!(fx.store.get("JD-1", None).unwrap().document.revision, 1);
    // Removing the user removes them.
    fx.store.remove_user("alice").unwrap();
    assert_eq!(
        ids(fx.store.marked_by(&alice.id, VIEWED, None, 10).unwrap()),
        Vec::<String>::new()
    );
    assert_eq!(
        ids(fx.store.marked_by(&bob.id, VIEWED, None, 10).unwrap()),
        ["JD-7"]
    );
}

// --- Admin tokens -----------------------------------------------------------

/// The current TOTP code of `created`, `offset` steps from the clock's.
fn admin_code(fx: &Fixture, created: &CreatedAdminToken, offset: i64) -> String {
    use secrecy::ExposeSecret as _;
    let secret = crate::totp::base32_decode(created.totp_secret.expose_secret()).unwrap();
    let step = crate::totp::step_at(fx.clock.now().as_second()) + offset;
    crate::totp::code(&secret, step)
}

#[test]
fn admin_login_accepts_one_step_of_skew_and_each_step_once() {
    let mut fx = fixture();
    let random = CountingRandom(40);
    let created = fx.store.create_admin_token("laptop", &random).unwrap();
    assert!(matches!(
        fx.store.create_admin_token("laptop", &random),
        Err(Error::AlreadyExists(_))
    ));
    for offset in [-1, 0, 1] {
        // A fresh minute for each, so the steps do not overlap.
        fx.clock.advance(120);
        let code = admin_code(&fx, &created, offset);
        let session = fx
            .store
            .admin_login(&created.token, &code, 8, &OsRandom)
            .unwrap();
        assert!(session.expires_at > fx.store.now());
        // The same code (the same step) is refused the second time.
        let again = fx.store.admin_login(&created.token, &code, 8, &OsRandom);
        assert!(matches!(
            again,
            Err(Error::AdminRefused(AdminRefusal::Unauthorized))
        ));
    }
    for offset in [-2, 2] {
        fx.clock.advance(120);
        let code = admin_code(&fx, &created, offset);
        assert!(
            fx.store
                .admin_login(&created.token, &code, 8, &OsRandom)
                .is_err()
        );
    }
}

#[test]
fn five_failed_logins_lock_the_token_for_fifteen_minutes() {
    let mut fx = fixture();
    let random = CountingRandom(40);
    let created = fx.store.create_admin_token("laptop", &random).unwrap();
    // Four failures, then a success, reset the count.
    for _ in 0..4 {
        assert!(
            fx.store
                .admin_login(&created.token, "000000", 8, &OsRandom)
                .is_err()
        );
    }
    let code = admin_code(&fx, &created, 0);
    fx.store
        .admin_login(&created.token, &code, 8, &OsRandom)
        .unwrap();
    assert_eq!(fx.store.admin_tokens().unwrap()[0].failed_logins, 0);
    // Five in a row lock it, even for the right code.
    for _ in 0..MAX_FAILED_LOGINS {
        let refused = fx.store.admin_login(&created.token, "000000", 8, &OsRandom);
        assert!(matches!(
            refused,
            Err(Error::AdminRefused(AdminRefusal::Unauthorized))
        ));
    }
    fx.clock.advance(60);
    let code = admin_code(&fx, &created, 0);
    let locked = fx.store.admin_login(&created.token, &code, 8, &OsRandom);
    match locked {
        Err(Error::AdminRefused(AdminRefusal::Locked { retry_after, .. })) => {
            assert!(retry_after > 0 && retry_after <= 900, "{retry_after}");
        }
        other => panic!("expected a lock, got {other:?}"),
    }
    fx.clock.advance(LOCK_SECONDS);
    let code = admin_code(&fx, &created, 0);
    fx.store
        .admin_login(&created.token, &code, 8, &OsRandom)
        .unwrap();
}

#[test]
fn sessions_expire_belong_to_their_token_and_end_with_it() {
    let mut fx = fixture();
    let random = CountingRandom(40);
    let a = fx.store.create_admin_token("a", &random).unwrap();
    let b = fx
        .store
        .create_admin_token("b", &CountingRandom(90))
        .unwrap();
    let code = admin_code(&fx, &a, 0);
    let session = fx.store.admin_login(&a.token, &code, 8, &OsRandom).unwrap();
    assert_eq!(
        fx.store
            .admin_session(&a.token, &session.token)
            .unwrap()
            .name,
        "a"
    );
    assert!(matches!(
        fx.store.admin_session(&b.token, &session.token),
        Err(Error::AdminRefused(AdminRefusal::NoSession))
    ));
    let bogus = secrecy::SecretString::from("jda_000000000000_".to_owned() + &"0".repeat(64));
    assert!(matches!(
        fx.store.admin_session(&bogus, &session.token),
        Err(Error::AdminRefused(AdminRefusal::Unauthorized))
    ));
    fx.clock.advance(8 * 3600);
    assert!(matches!(
        fx.store.admin_session(&a.token, &session.token),
        Err(Error::AdminRefused(AdminRefusal::SessionExpired))
    ));

    let code = admin_code(&fx, &a, 0);
    let second = fx.store.admin_login(&a.token, &code, 8, &OsRandom).unwrap();
    fx.store.end_admin_session(&a.token, &second.token).unwrap();
    assert!(matches!(
        fx.store.admin_session(&a.token, &second.token),
        Err(Error::AdminRefused(AdminRefusal::NoSession))
    ));

    fx.clock.advance(60);
    let code = admin_code(&fx, &a, 0);
    let third = fx.store.admin_login(&a.token, &code, 8, &OsRandom).unwrap();
    let revoked = fx.store.revoke_admin_token("a").unwrap();
    assert!(revoked.revoked_at.is_some());
    assert!(fx.store.admin_session(&a.token, &third.token).is_err());
    assert!(fx.store.admin_token_for(&a.token).unwrap().is_none());
    assert!(matches!(
        fx.store.revoke_admin_token("nobody"),
        Err(Error::NotFound(_))
    ));
}

// --- Wiki link lookup (JD-32 STEP-05) -----------------------------------------

#[test]
fn wiki_link_titles_resolve_by_title_then_alias_same_project_first() {
    let mut fx = fixture();
    fx.store.add_project("notes", "NT", None).unwrap();
    let plan = fx.store.create(&actor(), new_doc("Rollout Plan")).unwrap();
    let mut aliased = new_doc("Formal name");
    aliased.front_matter = fields(json!({"aliases": ["Nickname"]}));
    let alias = fx.store.create(&actor(), aliased).unwrap();
    let mut elsewhere = new_doc("Rollout plan");
    elsewhere.project = "notes".into();
    elsewhere.doc_type = Some("notes".into());
    let other = fx.store.create(&actor(), elsewhere).unwrap();
    let gone = fx.store.create(&actor(), new_doc("Old thing")).unwrap();
    fx.store.archive(&actor(), &gone.id, "done").unwrap();

    let find = |fx: &Fixture, project: &str, target: &str| {
        fx.store.find_by_title(project, target).unwrap()
    };
    assert_eq!(find(&fx, "joedocs", "rollout plan"), Some(plan.id.clone()));
    assert_eq!(find(&fx, "notes", "ROLLOUT PLAN"), Some(other.id.clone()));
    assert_eq!(find(&fx, "joedocs", "nickname"), Some(alias.id.clone()));
    assert_eq!(find(&fx, "notes", "Nickname"), Some(alias.id.clone()));
    assert_eq!(find(&fx, "nowhere", "Rollout Plan"), Some(plan.id));
    assert_eq!(find(&fx, "joedocs", "Old thing"), None, "archived");
    assert_eq!(find(&fx, "joedocs", "Nothing like it"), None);
}

#[test]
fn wiki_link_files_resolve_by_path_or_unique_name() {
    let mut fx = fixture();
    let mut multi = new_doc("Backlog");
    multi.multifile = true;
    let doc = fx.store.create(&actor(), multi).unwrap();
    for file in ["items/one", "items/two", "other/one"] {
        let request = NewFile {
            document_id: doc.id.clone(),
            file: file.into(),
            content: "Item\n".into(),
            front_matter: Fields::new(),
            expected_revision: None,
            summary: None,
        };
        fx.store.create_file(&actor(), &request).unwrap();
    }
    let find = |target: &str| fx.store.find_file(&doc.id, target).unwrap();
    assert_eq!(find("items/one"), Some("items/one".to_owned()));
    assert_eq!(find("ITEMS/One.md"), Some("items/one".to_owned()));
    assert_eq!(find("two"), Some("items/two".to_owned()));
    assert_eq!(find("one"), None, "two files are called one");
    assert_eq!(find("nope"), None);
    assert_eq!(fx.store.find_file("JD-99", "one").unwrap(), None);
}

/// `(rowid, title)` of every row of `table`, by rowid.
fn index_rows(store: &Store, table: &str) -> Vec<(i64, String)> {
    store
        .conn
        .prepare(&format!("SELECT rowid, title FROM {table} ORDER BY rowid"))
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn the_title_index_follows_every_write_and_the_reindex() {
    let mut fx = fixture();
    let same = |store: &Store, when: &str| {
        let titles = index_rows(store, "doc_titles");
        assert_eq!(titles, index_rows(store, "doc_fts"), "{when}");
        titles.len()
    };
    let mut plan = new_doc("Delivery plan - Rate limits");
    plan.front_matter = fields(json!({"aliases": ["Throttling"]}));
    let plan = fx.store.create(&actor(), plan).unwrap();
    let mut multi = new_doc("Backlog");
    multi.multifile = true;
    let backlog = fx.store.create(&actor(), multi).unwrap();
    for file in ["items/one", "items/two"] {
        let request = NewFile {
            document_id: backlog.id.clone(),
            file: file.into(),
            content: "Item\n".into(),
            front_matter: Fields::new(),
            expected_revision: None,
            summary: None,
        };
        fx.store.create_file(&actor(), &request).unwrap();
    }
    assert_eq!(same(&fx.store, "created"), 4);
    fx.store
        .rename(&actor(), &plan.id, "Rate limit plan", None)
        .unwrap();
    same(&fx.store, "renamed");
    assert!(
        index_rows(&fx.store, "doc_titles")
            .iter()
            .any(|(_, t)| t.starts_with("Rate limit plan")),
        "the new title is indexed"
    );
    fx.store
        .archive_file(&actor(), &backlog.id, "items/two", None, Some("done"))
        .unwrap();
    same(&fx.store, "a file archived");
    fx.store.archive(&actor(), &plan.id, "obsolete").unwrap();
    same(&fx.store, "archived");
    fx.store.unarchive(&actor(), &plan.id).unwrap();
    same(&fx.store, "restored");
    let before = same(&fx.store, "before the reindex");
    fx.store
        .conn
        .execute_batch("DELETE FROM doc_titles")
        .unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(same(&fx.store, "reindexed"), before);
}

// --- Web sessions (JD-32 STEP-02) ---------------------------------------------

#[test]
fn web_sessions_and_api_sessions_are_kept_apart() {
    use secrecy::ExposeSecret as _;
    let mut fx = fixture();
    let created = fx
        .store
        .create_admin_token("laptop", &CountingRandom(40))
        .unwrap();
    let code = admin_code(&fx, &created, 0);
    let web = fx
        .store
        .web_login(&created.token, &code, 8, &OsRandom)
        .unwrap();
    assert!(web.token.expose_secret().starts_with("jdw_"));
    let checked = fx.store.web_session(&web.token).unwrap();
    assert_eq!(checked.admin.name, "laptop");
    assert_eq!(checked.expires_at, web.expires_at);
    // A web session does not work as an API session, with or without the
    // admin token.
    assert!(matches!(
        fx.store.admin_session(&created.token, &web.token),
        Err(Error::AdminRefused(AdminRefusal::NoSession))
    ));
    // An API session does not work as a web session.
    fx.clock.advance(60);
    let code = admin_code(&fx, &created, 0);
    let api = fx
        .store
        .admin_login(&created.token, &code, 8, &OsRandom)
        .unwrap();
    assert!(matches!(
        fx.store.web_session(&api.token),
        Err(Error::AdminRefused(AdminRefusal::NoSession))
    ));
    // Even with a web prefix, an API session's ID and secret are refused.
    let disguised =
        secrecy::SecretString::from(api.token.expose_secret().replacen("jds_", "jdw_", 1));
    assert!(fx.store.web_session(&disguised).is_err());
}

#[test]
fn web_logins_share_the_lockout() {
    let mut fx = fixture();
    let created = fx
        .store
        .create_admin_token("laptop", &CountingRandom(40))
        .unwrap();
    for _ in 0..MAX_FAILED_LOGINS {
        assert!(matches!(
            fx.store.web_login(&created.token, "000000", 8, &OsRandom),
            Err(Error::AdminRefused(AdminRefusal::Unauthorized))
        ));
    }
    let code = admin_code(&fx, &created, 0);
    assert!(matches!(
        fx.store.web_login(&created.token, &code, 8, &OsRandom),
        Err(Error::AdminRefused(AdminRefusal::Locked { .. }))
    ));
    assert!(matches!(
        fx.store.admin_login(&created.token, &code, 8, &OsRandom),
        Err(Error::AdminRefused(AdminRefusal::Locked { .. }))
    ));
}

#[test]
fn web_sessions_expire_end_and_die_with_their_token() {
    use secrecy::ExposeSecret as _;
    let mut fx = fixture();
    let created = fx
        .store
        .create_admin_token("laptop", &CountingRandom(40))
        .unwrap();
    let code = admin_code(&fx, &created, 0);
    let first = fx
        .store
        .web_login(&created.token, &code, 1, &OsRandom)
        .unwrap();
    fx.clock.advance(3600);
    assert!(matches!(
        fx.store.web_session(&first.token),
        Err(Error::AdminRefused(AdminRefusal::SessionExpired))
    ));

    fx.clock.advance(60);
    let code = admin_code(&fx, &created, 0);
    let second = fx
        .store
        .web_login(&created.token, &code, 8, &OsRandom)
        .unwrap();
    // A tampered secret is refused.
    let mut tampered = second.token.expose_secret().to_owned();
    let last = if tampered.ends_with('0') { "1" } else { "0" };
    tampered.replace_range(tampered.len() - 1.., last);
    assert!(matches!(
        fx.store.web_session(&secrecy::SecretString::from(tampered)),
        Err(Error::AdminRefused(AdminRefusal::NoSession))
    ));
    assert!(matches!(
        fx.store
            .web_session(&secrecy::SecretString::from("nonsense".to_owned())),
        Err(Error::AdminRefused(AdminRefusal::NoSession))
    ));
    // Signing out ends it; ending it again, or an unknown one, is refused.
    assert_eq!(
        fx.store.end_web_session(&second.token).unwrap().name,
        "laptop"
    );
    assert!(fx.store.web_session(&second.token).is_err());
    assert!(fx.store.end_web_session(&second.token).is_err());

    fx.clock.advance(60);
    let code = admin_code(&fx, &created, 0);
    let third = fx
        .store
        .web_login(&created.token, &code, 8, &OsRandom)
        .unwrap();
    fx.store.revoke_admin_token("laptop").unwrap();
    assert!(fx.store.web_session(&third.token).is_err());
}

// --- State permissions (JD-10 STEP-01) ----------------------------------------

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_new_store_keeps_its_state_private() {
    let fx = fixture();
    assert_eq!(mode_of(&fx.paths.state_dir), 0o700);
    for name in ["joedocs.db", "joedocs.db-wal", "joedocs.db-shm"] {
        let path = fx.paths.state_dir.join(name);
        if path.exists() {
            assert_eq!(mode_of(&path), 0o600, "{name}");
        }
    }
}

#[test]
fn opening_an_existing_store_tightens_readable_state() {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = fixture();
    fs::set_permissions(&fx.paths.state_dir, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(fx.paths.db(), fs::Permissions::from_mode(0o644)).unwrap();
    let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = std::sync::Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || Sink(std::sync::Arc::clone(&sink)))
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        let reopened = Store::open(
            fx.paths.clone(),
            Settings::from_config(&Config::default()),
            Box::new(git_for(&fx.paths)),
            Arc::new(FixedClock::at(1_793_000_000)),
        );
        assert!(reopened.is_ok());
    });
    assert_eq!(mode_of(&fx.paths.state_dir), 0o700);
    assert_eq!(mode_of(&fx.paths.db()), 0o600);
    let text = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(text.contains("made") && text.contains("private"), "{text}");
}

/// A log writer into a shared buffer.
struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut logs) = self.0.lock() {
            logs.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failed_history_commit_leaves_no_partial_folder() {
    let mut fx = fixture();
    let mut doc = new_doc("Roadmap");
    doc.multifile = true;
    fx.store.create(&actor(), doc).unwrap();
    let request = |file: &str| NewFile {
        document_id: "JD-1".into(),
        file: file.into(),
        content: "x\n".into(),
        ..NewFile::default()
    };
    fx.store.create_file(&actor(), &request("a")).unwrap();
    let files_before = vault_tree(&fx.paths.home);
    let a_before = read(&fx, "joedocs/plans/Roadmap/a.md");
    fx.fail.store(true, Ordering::SeqCst);

    assert!(fx.store.create_file(&actor(), &request("new/b")).is_err());
    assert!(
        fx.store
            .append_file(&actor(), "JD-1", "a", "more\n", None, None)
            .is_err()
    );
    assert!(
        fx.store
            .rename_file(&actor(), "JD-1", "a", "moved/a", None)
            .is_err()
    );
    let writes = WriteFiles {
        document_id: "JD-1".into(),
        files: vec![
            FileWrite {
                file: "a".into(),
                content: "y\n".into(),
                front_matter: Fields::new(),
            },
            FileWrite {
                file: "c/d".into(),
                content: "z\n".into(),
                front_matter: fields(json!({"x_k": 1})),
            },
        ],
        expected_revision: None,
        summary: None,
    };
    assert!(fx.store.write_files(&actor(), &writes).is_err());
    assert_eq!(vault_tree(&fx.paths.home), files_before);
    assert_eq!(read(&fx, "joedocs/plans/Roadmap/a.md"), a_before);

    fx.fail.store(false, Ordering::SeqCst);
    assert_eq!(fx.store.get("JD-1", None).unwrap().document.revision, 2);
    let listed: Vec<String> = fx
        .store
        .list_files("JD-1", None)
        .unwrap()
        .into_iter()
        .map(|f| f.file)
        .collect();
    assert_eq!(listed, ["Roadmap", "a"]);
    assert_eq!(fx.store.write_files(&actor(), &writes).unwrap().revision, 3);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn a_failed_multi_file_create_leaves_no_folder_and_a_retry_takes_its_name() {
    let mut fx = fixture();
    let tree_before = vault_tree(&fx.paths.home);
    let mut doc = new_doc("Roadmap");
    doc.multifile = true;
    fx.fail.store(true, Ordering::SeqCst);
    assert!(fx.store.create(&actor(), doc.clone()).is_err());
    assert_eq!(vault_tree(&fx.paths.home), tree_before);
    fx.fail.store(false, Ordering::SeqCst);
    let created = fx.store.create(&actor(), doc).unwrap();
    assert_eq!(created.path, "joedocs/plans/Roadmap/Roadmap.md");
}

/// JD-108 AMD03-REQ-02: the main file's name with `.md` in any case names
/// the main file, wherever `file` is checked.
#[test]
fn the_main_files_name_takes_md_in_any_case() {
    let mut fx = fixture();
    let mut doc = new_doc("Roadmap");
    doc.multifile = true;
    let created = fx.store.create(&actor(), doc).unwrap();
    for name in [
        "Roadmap",
        "roadmap.md",
        "ROADMAP.MD",
        "Roadmap.Md",
        "roadmap.mD",
    ] {
        assert!(
            fx.store.names_main_file(&created.id, name).unwrap(),
            "{name}"
        );
        let fetched = fx.store.get_file(&created.id, name, None).unwrap();
        assert_eq!(fetched.file.as_deref(), Some("Roadmap"), "{name}");
    }
    assert!(
        !fx.store
            .names_main_file(&created.id, "Roadmap.mdx")
            .unwrap()
    );
}

/// Every file and directory under `dir`, vault-relative and sorted, with
/// directories ending in `/`; generated INDEX.md files are left out.
fn vault_tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                out.push(format!("{name}/"));
                walk(&entry.path(), &format!("{name}/"), out);
            } else if !name.ends_with("INDEX.md") {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out.sort();
    out
}

#[test]
fn a_failed_folder_restore_leaves_the_tree_as_it_was() {
    let mut fx = fixture();
    let mut doc = new_doc("Roadmap");
    doc.multifile = true;
    fx.store.create(&actor(), doc).unwrap();
    for file in ["a", "deep/b"] {
        let request = NewFile {
            document_id: "JD-1".into(),
            file: file.into(),
            content: "x\n".into(),
            ..NewFile::default()
        };
        fx.store.create_file(&actor(), &request).unwrap();
    }
    fx.store
        .archive_file(&actor(), "JD-1", "deep/b", None, None)
        .unwrap();
    fx.store
        .archive_file(&actor(), "JD-1", "a", None, None)
        .unwrap();
    let tree = vault_tree(&fx.paths.home);
    fx.fail.store(true, Ordering::SeqCst);
    assert!(
        fx.store
            .restore_version(&actor(), "JD-1", 3, None, None)
            .is_err()
    );
    assert_eq!(vault_tree(&fx.paths.home), tree);
    fx.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        fx.store
            .restore_version(&actor(), "JD-1", 3, None, None)
            .unwrap()
            .revision,
        6
    );
}

/// An audit row's key and user columns.
type AuditColumns = (String, String, String, Option<String>, Option<String>);

#[test]
fn admin_audit_rows_name_tokens_in_the_key_columns_and_leave_the_user_columns_empty() {
    let mut fx = fixture();
    let created = fx
        .store
        .create_admin_token("ops", &crate::auth::CountingRandom(1))
        .unwrap();
    let who = super::Admin::Token(created.row.clone());
    fx.store
        .audit_admin(
            Some(&who),
            "joedocs/0.5.1",
            "admin:status",
            "ok",
            None,
            None,
        )
        .unwrap();
    fx.store
        .audit_admin(None, "curl", "admin:status", "unauthorized", None, None)
        .unwrap();
    let mut stmt = fx
        .store
        .conn
        .prepare(
            "SELECT api_key_id, key_name, outcome, user_id, user_name FROM audit_log ORDER BY rowid",
        )
        .unwrap();
    let rows: Vec<AuditColumns> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            (
                created.row.id.clone(),
                "ops".to_owned(),
                "ok".to_owned(),
                None,
                None
            ),
            (
                "unknown".to_owned(),
                "unknown".to_owned(),
                "unauthorized".to_owned(),
                None,
                None
            ),
        ]
    );
    assert_eq!(who.name(), "ops");
    assert_eq!(who.token(), Some(&created.row));
    assert_eq!(who.user(), None);
}

#[test]
fn one_time_passwords_lapse_after_72_hours_and_removed_names_stay_taken() {
    let mut fx = fixture();
    let created = fx
        .store
        .create_user("alice", "$argon2id$stub", &crate::auth::CountingRandom(3))
        .unwrap();
    assert!(created.row.must_change_password);
    let state = |fx: &Fixture| fx.store.users().unwrap()[0].state.clone();
    fx.clock.advance(72 * 3600 - 60);
    assert!(
        matches!(state(&fx), super::UserState::SetupPending { ref until } if *until == created.until),
        "{:?}",
        state(&fx)
    );
    fx.clock.advance(120);
    assert_eq!(state(&fx), super::UserState::SetupExpired);
    fx.store.disable_user("alice").unwrap();
    assert_eq!(state(&fx), super::UserState::Disabled);
    fx.store.enable_user("alice").unwrap();
    let reset = fx.store.reset_totp("alice", "$argon2id$stub2").unwrap();
    assert!(matches!(state(&fx), super::UserState::SetupPending { .. }));
    assert!(reset.until > created.until);
    fx.store.remove_user("alice").unwrap();
    assert!(matches!(state(&fx), super::UserState::Removed { .. }));
    assert!(matches!(
        fx.store
            .create_user("alice", "$argon2id$x", &crate::auth::CountingRandom(9)),
        Err(super::Error::AlreadyExists(_))
    ));
    assert!(matches!(
        fx.store.user("nobody"),
        Err(super::Error::UserNotFound(_))
    ));
    assert!(fx.store.disable_user("alice").unwrap_err().is_user_error());
}

#[test]
fn renaming_a_key_keeps_its_id_grants_and_token_and_never_frees_a_name() {
    let mut fx = fixture();
    let grants = ["joedocs:write".parse().unwrap()];
    let created = fx
        .store
        .create_key("laptop", &grants, &CountingRandom(3))
        .unwrap();
    let key = fx.store.authenticate(&created.token).unwrap().unwrap();
    let first = fx
        .store
        .create(&Actor::new(key.name.clone(), "c"), new_doc("Before"))
        .unwrap();

    fx.clock.advance(60);
    let renamed = fx.store.rename_key("laptop", "laptop-2").unwrap();
    assert_eq!(renamed.id, created.key.id);
    assert_eq!(renamed.name, "laptop-2");
    assert_eq!(renamed.grants, created.key.grants);
    let key = fx.store.authenticate(&created.token).unwrap().unwrap();
    assert_eq!(key.name, "laptop-2", "the same token, the new name");

    // Writes from now on carry the new name; what was written keeps the old.
    let id = first.id.clone();
    let later = fx
        .store
        .update(
            &Actor::new(key.name.clone(), "c"),
            update(&id, "Later\n", first.revision),
        )
        .unwrap();
    assert_eq!(fx.store.get(&id, None).unwrap().revision.author, "laptop-2");
    assert_eq!(later.front_matter["updated_by"], "laptop-2");
    let old = fx.store.get(&id, Some(1)).unwrap();
    assert_eq!(old.revision.author, "laptop");
    assert!(
        old.markdown.contains("created_by: laptop\n"),
        "{}",
        old.markdown
    );

    let past = fx.store.key_names(&created.key.id).unwrap();
    assert_eq!(past.len(), 1);
    assert_eq!(past[0].name, "laptop");

    // A name any key holds or has held is never used again.
    fx.store
        .create_key("desk", &[], &CountingRandom(5))
        .unwrap();
    fx.store.revoke("desk").unwrap();
    for taken in ["laptop", "laptop-2", "desk"] {
        let err = fx
            .store
            .create_key(taken, &[], &CountingRandom(7))
            .unwrap_err();
        let past = taken == "laptop";
        assert_eq!(
            (
                matches!(err, Error::KeyNameRetired(_)),
                matches!(err, Error::AlreadyExists(_))
            ),
            (past, !past),
            "{taken}: {err}"
        );
    }
    for taken in ["laptop", "desk"] {
        let err = fx.store.rename_key("laptop-2", taken).unwrap_err();
        let past = taken == "laptop";
        assert_eq!(
            (
                matches!(err, Error::KeyNameRetired(_)),
                matches!(err, Error::AlreadyExists(_))
            ),
            (past, !past),
            "{taken}: {err}"
        );
    }

    // Refusals.
    for (old, new, says) in [
        ("laptop-2", "laptop-2", "already"),
        ("laptop-2", "Bad Name", "lower-case"),
        ("desk", "desk-2", "is revoked"),
    ] {
        let err = fx.store.rename_key(old, new).unwrap_err();
        assert!(
            matches!(err, Error::Invalid { .. }),
            "{old} -> {new}: {err}"
        );
        assert!(err.to_string().contains(says), "{err}");
    }
    assert!(matches!(
        fx.store.rename_key("nobody", "somebody"),
        Err(Error::KeyNotFound(_))
    ));
    assert!(
        matches!(
            fx.store.rename_key("laptop", "laptop-3"),
            Err(Error::KeyNotFound(_))
        ),
        "a past name is not the key's name"
    );
}

#[test]
fn a_keys_audit_lists_its_own_calls_and_the_admin_actions_on_it() {
    let mut fx = fixture();
    let created = fx
        .store
        .create_key("laptop", &[], &CountingRandom(3))
        .unwrap();
    let other = fx
        .store
        .create_key("desk", &[], &CountingRandom(4))
        .unwrap();
    let ops = fx
        .store
        .create_admin_token("ops", &crate::auth::CountingRandom(1))
        .unwrap();
    let who = super::Admin::Token(ops.row.clone());
    fx.store
        .audit(
            &created.key.id,
            &Actor::new("laptop", "c"),
            "new_document",
            None,
            "ok",
        )
        .unwrap();
    fx.clock.advance(1);
    fx.store
        .audit(
            &other.key.id,
            &Actor::new("desk", "c"),
            "new_document",
            None,
            "ok",
        )
        .unwrap();
    fx.clock.advance(1);
    fx.store
        .audit_admin(
            Some(&who),
            "web",
            "admin:keys.rotate",
            "ok",
            Some(&created.key.id),
            None,
        )
        .unwrap();
    fx.clock.advance(1);
    fx.store
        .audit_admin(Some(&who), "web", "admin:status", "ok", None, None)
        .unwrap();
    let tools: Vec<String> = fx
        .store
        .key_audit(&created.key.id, 20)
        .unwrap()
        .into_iter()
        .map(|row| row.tool)
        .collect();
    assert_eq!(tools, ["admin:keys.rotate", "new_document"]);
    assert_eq!(fx.store.key_audit(&created.key.id, 1).unwrap().len(), 1);
}

/// The problems `check` finds besides the single-file documents this
/// test's store has, as a store from before 0.7.0 does: the upgrade
/// converts them (JD-124 REQ-12), and `check` names any left.
pub(super) fn legacy_problems(report: &CheckReport) -> usize {
    report.problems() - report.single_file.len()
}
