//! End-to-end tests of the admin commands (`init`, `project`, `key`,
//! `reindex`, `archive`, `check`) run through the compiled binary against a
//! temporary vault and real git.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

/// A command with a cleared environment except `PATH` (to find `git`), the
/// storage paths under `root`, and `LLVM_PROFILE_FILE` for coverage.
fn cmd(root: &Path) -> Command {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!();
    cmd.env_clear()
        .env("HOME", root)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("JOEDOCS__STORAGE__HOME", root.join("vault"))
        .env("JOEDOCS__STORAGE__STATE_DIR", root.join("state"))
        .current_dir(root);
    if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", profile);
    }
    cmd
}

fn vault(root: &Path) -> PathBuf {
    root.join("vault")
}

#[test]
fn init_creates_an_empty_vault_and_separate_state() {
    let root = TempDir::new().unwrap();
    cmd(root.path())
        .arg("init")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("Initialised JoeDocs.\n"));
    assert_eq!(std::fs::read_dir(vault(root.path())).unwrap().count(), 0);
    for file in ["joedocs.db", "history.git/HEAD", "joedocs.lock"] {
        assert!(root.path().join("state").join(file).exists(), "{file}");
    }
    cmd(root.path())
        .arg("init")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("Already initialised"));
}

#[test]
fn init_refuses_a_directory_with_other_files() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(vault(root.path())).unwrap();
    std::fs::write(vault(root.path()).join("mine.md"), "x").unwrap();
    cmd(root.path())
        .arg("init")
        .assert()
        .code(65)
        .stderr(predicate::str::contains(
            "is not empty and has no JoeDocs history",
        ));
}

#[test]
fn commands_before_init_explain_what_to_do() {
    let root = TempDir::new().unwrap();
    cmd(root.path())
        .args(["project", "list"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("run `joedocs init`"));
    cmd(root.path())
        .env_remove("JOEDOCS__STORAGE__HOME")
        .arg("init")
        .assert()
        .code(78)
        .stderr(predicate::str::contains("storage.home is not set"));
}

#[test]
fn projects_and_keys_can_be_managed() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args([
            "project", "add", "joedocs", "--key", "JD", "--title", "JoeDocs",
        ])
        .assert()
        .success()
        .stdout("Added project joedocs (key JD): JoeDocs\n");
    cmd(root.path())
        .args(["project", "add", "Bad Name", "--key", "BN"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("invalid project"));
    cmd(root.path())
        .args(["project", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("joedocs  JD   0          JoeDocs"));

    let output = cmd(root.path())
        .args(["key", "create", "laptop", "--grant", "joedocs:write"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    let token = stdout.lines().last().unwrap();
    assert!(token.starts_with("jd_"), "{stdout}");
    assert_eq!(token.len(), 80);

    let listing = cmd(root.path())
        .args(["key", "list"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let listing = String::from_utf8(listing).unwrap();
    assert!(listing.contains("active  joedocs:write"), "{listing}");
    assert!(!listing.contains(token), "tokens are never listed");

    cmd(root.path())
        .args(["key", "grant", "laptop", "other:read"])
        .assert()
        .code(65)
        .stderr("error: project other does not exist\n");

    let output = cmd(root.path())
        .args(["key", "rotate", "laptop"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let rotated = String::from_utf8(output).unwrap();
    assert!(
        rotated.starts_with("Rotated API key laptop (id "),
        "{rotated}"
    );
    let new_token = rotated.lines().last().unwrap();
    assert_eq!(new_token.len(), 80);
    assert_ne!(new_token, token);
    assert_eq!(new_token[..16], token[..16], "the key ID is kept");
    let store = library_store(root.path()).unwrap();
    assert!(
        store
            .authenticate(&token.to_owned().into())
            .unwrap()
            .is_none()
    );
    let key = store
        .authenticate(&new_token.to_owned().into())
        .unwrap()
        .unwrap();
    assert_eq!(key.grants.len(), 1);
    drop(store);

    cmd(root.path())
        .args(["key", "revoke", "laptop"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("API key laptop is revoked"));
    cmd(root.path())
        .args(["key", "rotate", "laptop"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains(
            "is revoked; reactivate it to get a new token",
        ));
}

#[test]
fn a_revoked_key_can_be_reactivated_with_a_new_token() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let output = cmd(root.path())
        .args(["key", "create", "laptop", "--grant", "joedocs:write"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    let token = stdout.lines().last().unwrap().to_owned();
    let new_token = token.as_str();
    cmd(root.path())
        .args(["key", "revoke", "laptop"])
        .assert()
        .success();
    // Reactivating gives the revoked key a new token and its grants back.
    let output = cmd(root.path())
        .args(["key", "reactivate", "laptop"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let reactivated = String::from_utf8(output).unwrap();
    assert!(
        reactivated.starts_with("Reactivated API key laptop (id "),
        "{reactivated}"
    );
    assert!(
        reactivated.contains("its grants are back: joedocs:write"),
        "{reactivated}"
    );
    let back_token = reactivated.lines().last().unwrap();
    assert_eq!(back_token.len(), 80);
    assert_eq!(back_token[..16], token[..16], "the key ID is kept");
    let store = library_store(root.path()).unwrap();
    assert!(
        store
            .authenticate(&new_token.to_owned().into())
            .unwrap()
            .is_none(),
        "the revoked token never works again"
    );
    assert!(
        store
            .authenticate(&back_token.to_owned().into())
            .unwrap()
            .is_some()
    );
    drop(store);
    let listing = cmd(root.path())
        .args(["key", "list"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let listing = String::from_utf8(listing).unwrap();
    assert!(listing.contains("active  joedocs:write"), "{listing}");
    // An active key is refused as rotate refuses a revoked one.
    cmd(root.path())
        .args(["key", "reactivate", "laptop"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains(
            "API key laptop is not revoked; rotate it to get a new token",
        ));
    cmd(root.path())
        .args(["key", "reactivate", "nobody"])
        .assert()
        .code(65);
}

#[test]
fn key_rename_keeps_the_token_and_never_frees_the_old_name() {
    let root = TempDir::new().unwrap();
    browse_store(root.path()).unwrap();
    let output = cmd(root.path())
        .args(["key", "create", "laptop", "--grant", "p:write"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    let token = stdout.lines().last().unwrap().to_owned();
    let id = &token[3..15];
    cmd(root.path())
        .args(["key", "rename", "laptop", "laptop-2"])
        .assert()
        .success()
        .stdout(format!("Renamed API key laptop to laptop-2 (id {id}).\n"));
    let store = library_store(root.path()).unwrap();
    let key = store.authenticate(&token.into()).unwrap().unwrap();
    assert_eq!(key.name, "laptop-2");
    assert_eq!(key.grants.len(), 1);
    drop(store);
    cmd(root.path())
        .args(["key", "create", "laptop"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("names are never used again"));
    cmd(root.path())
        .args(["key", "rename", "laptop", "laptop-3"])
        .assert()
        .code(65)
        .stderr("error: API key laptop does not exist\n");
    cmd(root.path())
        .args(["key", "rename", "laptop-2", "Laptop"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("must be lower-case"));
}

#[test]
fn key_ungrant_removes_grants() {
    let root = TempDir::new().unwrap();
    browse_store(root.path()).unwrap();
    cmd(root.path())
        .args(["key", "create", "laptop", "--grant", "p:write"])
        .assert()
        .success();
    cmd(root.path())
        .args(["key", "ungrant", "laptop", "p"])
        .assert()
        .success()
        .stdout("API key laptop grants: none\n");
    cmd(root.path())
        .args(["key", "ungrant", "laptop", "p"])
        .assert()
        .code(65)
        .stderr("error: invalid project: API key laptop has no grant on p\n");
    cmd(root.path())
        .args(["key", "ungrant", "laptop"])
        .assert()
        .code(2);
}

/// Opens the store the binary uses under `root`, through the library.
fn library_store(root: &Path) -> Result<joedocs::store::Store, joedocs::store::Error> {
    use std::sync::Arc;
    let paths = joedocs::store::Paths {
        home: vault(root),
        state_dir: root.join("state"),
    };
    let git = joedocs::history::GitCli::new(paths.git_dir(), &paths.home);
    joedocs::store::Store::open(
        paths,
        joedocs::store::Settings::from_config(&joedocs::Config::default()),
        Box::new(git),
        Arc::new(joedocs::clock::FixedClock::at(1_793_000_000)),
    )
}

#[test]
fn reindex_rebuilds_from_the_history_and_reports_problems() {
    use joedocs::store::{Actor, NewDocument};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    for title in ["Kept", "Gone"] {
        store
            .create(
                &actor,
                NewDocument {
                    project: "joedocs".into(),
                    title: title.into(),
                    content: "x".into(),
                    ..NewDocument::default()
                },
            )
            .unwrap();
    }
    store.archive(&actor, "JD-2", "test").unwrap();
    drop(store);

    cmd(root.path())
        .arg("reindex")
        .assert()
        .success()
        .stdout("Rebuilt the index from the history: 2 documents (1 archived), 3 revisions.\n");

    std::fs::write(vault(root.path()).join("joedocs/home/Kept.md"), "edited").unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let file = root.path().join(format!("state/joedocs.db{suffix}"));
        std::fs::remove_file(file).unwrap_or_default();
    }
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path()).arg("reindex").assert().success().stdout(
        "Rebuilt the index from the history: 2 documents (1 archived), 3 revisions.\n\
         Recreated project joedocs (key JD), which was missing from the database; \
         its title is its name.\n\
         Warning: these vault files differ from the history, so writes to them are refused:\n  \
         JD-1  joedocs/home/Kept.md\n",
    );
}

#[test]
fn reindex_reports_a_history_it_cannot_replay() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    std::fs::write(vault(root.path()).join("x.md"), "x").unwrap();
    let git =
        joedocs::history::GitCli::new(root.path().join("state/history.git"), vault(root.path()));
    joedocs::history::History::commit(
        &git,
        &joedocs::history::Commit {
            paths: vec!["x.md".into()],
            author: "someone".into(),
            at: jiff::Timestamp::UNIX_EPOCH,
            message: "x\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\nJoeDocs-Action: create\n"
                .into(),
        },
    )
    .unwrap();
    cmd(root.path())
        .arg("reindex")
        .assert()
        .code(70)
        .stderr(predicate::str::contains(
            "cannot rebuild the index from history commit",
        ));
}

#[test]
fn archived_documents_are_listed_and_restored_and_check_reports_drift() {
    use joedocs::store::{Actor, NewDocument};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    cmd(root.path())
        .args(["archive", "list"])
        .assert()
        .success()
        .stdout("No archived documents.\n");
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");

    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    store
        .create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Old plan".into(),
                content: "x".into(),
                ..NewDocument::default()
            },
        )
        .unwrap();
    store.archive(&actor, "JD-1", "superseded").unwrap();
    drop(store);

    cmd(root.path())
        .args(["archive", "list", "--project", "joedocs"])
        .assert()
        .success()
        .stdout(
            "ID    PROJECT  TYPE  TITLE     ARCHIVED              BY      REASON\n\
             JD-1  joedocs  home  Old plan  2026-10-26T07:33:20Z  laptop  superseded\n",
        );
    cmd(root.path())
        .args(["archive", "restore", "jd-1"])
        .assert()
        .success()
        .stdout("Restored JD-1 at revision 4: joedocs/home/Old plan/Old plan.md\n");
    cmd(root.path())
        .args(["archive", "restore", "JD-1"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("JD-1 is not archived"));
    let log = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(root.path().join("state/history.git"))
        .args(["log", "-1", "--format=%an|%s"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&log.stdout),
        "admin|Convert JD-1: single file → folder\n"
    );

    std::fs::write(
        vault(root.path()).join("joedocs/home/Old plan/Old plan.md"),
        "edited",
    )
    .unwrap();
    std::fs::write(vault(root.path()).join("stray.md"), "x").unwrap();
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Vault files that are missing or differ from the history (writes to them are refused):\n  \
             JD-1  joedocs/home/Old plan/Old plan.md\n",
        ))
        .stdout(predicate::str::contains("restore --source=HEAD -- '<path>'"))
        .stdout(predicate::str::contains(
            "Vault files that belong to no document (move them out of the vault):\n  stray.md\n",
        ))
        .stderr("error: check found 2 problems\n");

    let conn = joedocs::db::open(&root.path().join("state/joedocs.db")).unwrap();
    conn.execute("DELETE FROM meta WHERE key = 'index_format'", [])
        .unwrap();
    drop(conn);
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with(
            "The index is behind the history",
        ));
}

/// A store with project `p` (key `P`): P-1 a `plans` draft, P-2 a
/// multi-file `notes` document with one other file, P-3 a `notes` document
/// archived, and P-4 an archived `plans` document.
fn browse_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    cmd(root).arg("init").assert().success();
    cmd(root)
        .args(["project", "add", "p", "--key", "P"])
        .assert()
        .success();
    let mut store = library_store(root)?;
    let actor = Actor::new("laptop", "test");
    for (title, doc_type, multifile) in [
        ("Roadmap", "plans", false),
        ("Notebook", "notes", true),
        ("Old notes", "notes", false),
        ("Old plan", "plans", false),
    ] {
        store.create(
            &actor,
            NewDocument {
                project: "p".into(),
                title: title.into(),
                doc_type: Some(doc_type.into()),
                content: "body\n".into(),
                multifile,
                ..NewDocument::default()
            },
        )?;
    }
    store.create_file(
        &actor,
        &NewFile {
            document_id: "P-2".into(),
            file: "pages/one".into(),
            content: "one\n".into(),
            ..NewFile::default()
        },
    )?;
    store.archive(&actor, "P-3", "done")?;
    store.archive(&actor, "P-4", "dropped")?;
    Ok(())
}

#[test]
fn list_prints_a_projects_documents() {
    let root = TempDir::new().unwrap();
    browse_store(root.path()).unwrap();
    cmd(root.path())
        .args(["list", "-p", "p", "--sort", "title"])
        .assert()
        .success()
        .stdout(
            "ID   TYPE   STATUS  REV  FILES  UPDATED               TITLE\n\
             P-2  notes  draft   2    1      2026-10-26T07:33:20Z  Notebook\n\
             P-1  plans  draft   1    -      2026-10-26T07:33:20Z  Roadmap\n",
        );
    cmd(root.path())
        .args(["list", "--project", "p", "--type", "plans"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Roadmap"))
        .stdout(predicate::str::contains("Notebook").not());
    cmd(root.path())
        .args(["list", "-p", "p", "-s", "review"])
        .assert()
        .success()
        .stdout("No documents.\n");
    cmd(root.path())
        .args(["list", "-p", "p", "--sort", "title", "-n", "1"])
        .assert()
        .success()
        .stdout(predicate::str::ends_with(
            "Showing 1-1 of 2; next page: --start 2\n",
        ));
    cmd(root.path())
        .args([
            "list", "-p", "p", "--sort", "title", "--start", "2", "-n", "1",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Roadmap"))
        .stdout(predicate::str::contains("Showing").not());
    cmd(root.path())
        .args(["list", "-p", "nope"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("project nope does not exist"));
    for bad in [["--limit", "0"], ["--type", "nope"]] {
        cmd(root.path())
            .args(["list", "-p", "p"])
            .args(bad)
            .assert()
            .code(65);
    }
    let output = cmd(root.path())
        .args(["list", "-p", "p", "-t", "notes", "-j"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    assert!(text.ends_with("}\n"), "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["total"], 1);
    assert_eq!(json["next_start"], serde_json::Value::Null);
    assert_eq!(json["items"][0]["id"], "P-2");
    assert_eq!(json["items"][0]["type"], "notes");
    assert_eq!(json["items"][0]["multifile"], true);
    assert_eq!(json["items"][0]["files"], 1);
    let long = cmd(root.path())
        .args(["list", "--project", "p", "--type", "notes", "--json"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(long.stdout).unwrap(), text);
    // Every document in the JSON says whether it is multi-file, a
    // single-file one with `false` and no `files` (JD-88 REQ-08).
    let every = cmd(root.path())
        .args(["list", "--project", "p", "--json"])
        .output()
        .unwrap();
    let every: serde_json::Value = serde_json::from_slice(&every.stdout).unwrap();
    let single: Vec<_> = every["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["id"] != "P-2")
        .collect();
    assert!(!single.is_empty(), "{every}");
    for doc in single {
        assert_eq!(doc["multifile"], false, "{doc}");
        assert_eq!(doc.get("files"), None, "{doc}");
    }
}

#[test]
fn archive_list_filters_by_type() {
    let root = TempDir::new().unwrap();
    browse_store(root.path()).unwrap();
    let all = cmd(root.path()).args(["archive", "list"]).output().unwrap();
    let all = String::from_utf8(all.stdout).unwrap();
    assert!(
        all.contains("Old notes") && all.contains("Old plan"),
        "{all}"
    );
    cmd(root.path())
        .args(["archive", "list", "-t", "notes"])
        .assert()
        .success()
        .stdout(
            "ID   PROJECT  TYPE   TITLE      ARCHIVED              BY      REASON\n\
             P-3  p        notes  Old notes  2026-10-26T07:33:20Z  laptop  done\n",
        );
    cmd(root.path())
        .args(["archive", "list", "-p", "p", "--type", "plans"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Old plan"))
        .stdout(predicate::str::contains("Old notes").not());
    cmd(root.path())
        .args(["archive", "list", "--type", "nope"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("\"nope\" is not one of"));
}

/// `browse_store`, plus project `q` (key `Q`) with Q-1, a `plans` document
/// about a zebra (front matter `x_kind: bug`, and an escape sequence in its
/// body), and a zebra page `pages/zoo` in P-2.
fn search_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    browse_store(root)?;
    cmd(root)
        .args(["project", "add", "q", "--key", "Q"])
        .assert()
        .success();
    let mut store = library_store(root)?;
    let actor = Actor::new("laptop", "test");
    store.create(
        &actor,
        NewDocument {
            project: "q".into(),
            title: "Zebra plan".into(),
            doc_type: Some("plans".into()),
            content: "a zebra \u{1b}[31m crossing\n".into(),
            front_matter: [("x_kind".to_owned(), "bug".into())].into_iter().collect(),
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &actor,
        &NewFile {
            document_id: "P-2".into(),
            file: "pages/zoo".into(),
            content: "the zebra page\n".into(),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

#[test]
fn search_finds_documents_in_every_project() {
    let root = TempDir::new().unwrap();
    search_store(root.path()).unwrap();

    let output = cmd(root.path()).args(["search", "zebra"]).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("ID   FILE "), "{text}");
    assert!(text.contains("Q-1  -  "), "{text}");
    assert!(text.contains("P-2  pages/zoo"), "{text}");
    let snippet = text
        .lines()
        .find(|line| line.starts_with("    ") && line.contains("crossing"))
        .unwrap_or_default();
    assert!(snippet.contains("«zebra»"), "{text}");
    assert!(snippet.contains("\\u{1b}[31m"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    cmd(root.path())
        .args(["search", "zebra", "-p", "p"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Q-1").not())
        .stdout(predicate::str::contains("P-2"));
    cmd(root.path())
        .args(["search", "zebra", "-d", "P-2", "-t", "notes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pages/zoo"))
        .stdout(predicate::str::contains("Q-1").not());
    // Filters test the matched file's own front matter: the page has no
    // status.
    cmd(root.path())
        .args(["search", "zebra", "-s", "draft"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Q-1"))
        .stdout(predicate::str::contains("pages/zoo").not());
    cmd(root.path())
        .args(["search", "-F", "x_kind=bug"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Q-1"))
        .stdout(predicate::str::contains("P-1").not());
    cmd(root.path())
        .args([
            "search",
            "--filters",
            r#"{"x_kind": {"in": ["bug", "chore"]}}"#,
            "-j",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"id\": \"Q-1\""));
    cmd(root.path())
        .args(["search", "--", "zebra", "-crossing"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pages/zoo"))
        .stdout(predicate::str::contains("Q-1").not());
    cmd(root.path())
        .args(["search", "nothing-like-this"])
        .assert()
        .success()
        .stdout("No matches.\n");
    // What a quick link names, then what links to it (JD-164 D-14).
    cmd(root.path())
        .args(["search", "((p-2/pages/zoo))"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with(
            "The link names P-2, file pages/zoo: ",
        ))
        .stdout(predicate::str::ends_with("\nNo matches.\n"));
    cmd(root.path())
        .args(["search", "((P-99))", "-j"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "\"missing\": \"No document P-99\"",
        ));
    cmd(root.path())
        .args(["search", "zebra", "-n", "1"])
        .assert()
        .success()
        .stdout(predicate::str::ends_with(
            "Showing 1-1 of 2; next page: --start 2\n",
        ));
    for (args, needle) in [
        (vec!["-s", "draft", "-F", "status=done"], "status"),
        (vec!["-F", "kind"], "--filter"),
        (vec!["--filters", "[1]"], "--filters"),
        (vec!["--filters", "{nope"], "--filters"),
        (vec!["-p", "nope"], "project nope does not exist"),
    ] {
        cmd(root.path())
            .arg("search")
            .args(args)
            .assert()
            .code(65)
            .stderr(predicate::str::contains(needle));
    }
}

/// The columns ID and FILE of `joedocs search`'s table.
fn hits(root: &Path, args: &[&str]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let output = cmd(root).arg("search").args(args).output()?;
    let text = String::from_utf8(output.stdout)?;
    if !output.status.success() {
        return Err(String::from_utf8(output.stderr)?.into());
    }
    let mut hits: Vec<String> = text
        .lines()
        .skip(1)
        .filter(|line| line.starts_with("P-") || line.starts_with("Q-"))
        .map(|line| {
            let columns: Vec<&str> = line.split_whitespace().take(2).collect();
            columns.join(" ").replace(" -", "")
        })
        .collect();
    hits.sort();
    Ok(hits)
}

/// JD-168 REQ-01 and REQ-03: the filters in the text, as over MCP.
#[test]
fn search_takes_filters_in_the_text() {
    let root = TempDir::new().unwrap();
    search_store(root.path()).unwrap();
    for (args, found) in [
        (&["type:plans zebra"][..], &["Q-1"][..]),
        (&["zebra", "type:notes,plans"], &["P-2 pages/zoo", "Q-1"]),
        (
            &["zebra", "type:plans", "type:notes"],
            &["P-2 pages/zoo", "Q-1"],
        ),
        (&["zebra", "project:q"], &["Q-1"]),
        (&["zebra", "status:draft"], &["Q-1"]),
        (&["zebra", "-t", "notes", "type:plans"], &[]),
        (&["zebra", "tag:none"], &[]),
        // What starts with `-` goes after `--`.
        (&["--", "zebra", "-type:plans"], &["P-2 pages/zoo"]),
        (&["--", "-type:plans", "zebra"], &["P-2 pages/zoo"]),
        (&["--", "zebra", "-status:draft"], &["P-2 pages/zoo"]),
        (&["--", "zebra", "-project:q"], &["P-2 pages/zoo"]),
        (&["--", "zebra", "-tag:none"], &["P-2 pages/zoo", "Q-1"]),
    ] {
        assert_eq!(hits(root.path(), args).unwrap(), found, "{args:?}");
    }
    cmd(root.path())
        .args(["search", "project:r"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains(
            "invalid query: no project \"r\". Projects: p, q. To search for the words",
        ));
}

/// JD-168 D-15: `-status:done` without `--` is `-s tatus:done`, which found
/// nothing and did not say why.
#[test]
fn a_filter_read_as_an_option_is_refused() {
    let root = TempDir::new().unwrap();
    search_store(root.path()).unwrap();
    for (filter, option) in [
        ("-status:done", "-s"),
        ("-type:plans", "-t"),
        ("-type:plans,ideas", "-t"),
        ("-tag:x", "-t"),
        ("-tags:x", "-t"),
        ("-project:q", "-p"),
        // In any letter case, as in the search text.
        ("-sTATUS:done", "-s"),
        ("-tYPE:plans", "-t"),
        ("-tAG:x", "-t"),
        ("-tAgS:x", "-t"),
        ("-pROJECT:q", "-p"),
    ] {
        for args in [vec!["zebra", filter], vec![filter], vec!["-n", "5", filter]] {
            cmd(root.path())
                .arg("search")
                .args(&args)
                .assert()
                .code(65)
                .stdout("")
                .stderr(format!(
                    "error: invalid query: {filter} was read as the option {option}; put -- before \
                     the query: joedocs search -- {filter}\n"
                ));
        }
    }
    // A real value is still the option's.
    for args in [["-s", "done"], ["-t", "plans"], ["-p", "q"]] {
        cmd(root.path()).arg("search").args(args).assert().success();
    }
    // An unknown value is still what it was.
    cmd(root.path())
        .args(["search", "-t", "plan"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("\"plan\" is not one of"));
}

/// `browse_store` with P-1 at revision 3: two appends, the second with a
/// summary holding an escape sequence.
fn revised_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::Actor;
    browse_store(root)?;
    let mut store = library_store(root)?;
    let actor = Actor::new("laptop", "test");
    store.append(&actor, "P-1", "second line\n", Some(1), None)?;
    store.append(
        &actor,
        "P-1",
        "third line\n",
        Some(2),
        Some("bad \u{1b}[2J summary"),
    )?;
    Ok(())
}

#[test]
fn history_lists_revisions_newest_first() {
    let root = TempDir::new().unwrap();
    revised_store(root.path()).unwrap();

    let output = cmd(root.path()).args(["history", "P-1"]).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].starts_with("REV  TIME                  ACTION  AUTHOR  CLIENT  SUMMARY"),
        "{text}"
    );
    assert!(lines[1].starts_with("3    "), "{text}");
    assert!(
        lines[1].contains("append") && lines[1].contains("\\u{1b}[2J"),
        "{text}"
    );
    assert!(
        lines[3].starts_with("1    ") && lines[3].contains("create"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text}");
    cmd(root.path())
        .args(["history", "P-1", "-n", "1"])
        .assert()
        .success()
        .stdout(predicate::str::ends_with(
            "Showing 1-1 of 3; next page: --start 2\n",
        ));
    cmd(root.path())
        .args(["history", "P-2", "-P", "pages/one"])
        .assert()
        .success()
        .stdout(predicate::str::contains("create_file"))
        .stdout(predicate::str::contains("\n1  ").not());
    let json = cmd(root.path())
        .args(["history", "P-1", "-j"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["total"], 3);
    assert_eq!(json["document"]["id"], "P-1");
    assert_eq!(json["revisions"][2]["action"], "create");
}

#[test]
fn diff_shows_what_changed_between_revisions() {
    let root = TempDir::new().unwrap();
    revised_store(root.path()).unwrap();
    cmd(root.path())
        .args(["diff", "P-1", "--from", "1"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with(
            "--- P-1 revision 1\n+++ P-1 revision 3\n",
        ))
        .stdout(predicate::str::contains("+second line\n"))
        .stdout(predicate::str::contains("+third line\n"));
    cmd(root.path())
        .args(["diff", "P-1", "--from", "2", "--to", "2"])
        .assert()
        .success()
        .stdout("No changes between revisions 2 and 2.\n");
    cmd(root.path())
        .args(["diff", "P-2", "--from", "1", "--context", "0"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pages/one"))
        .stdout(predicate::str::contains("+one"));
    cmd(root.path())
        .args(["diff", "P-2", "--from", "2", "-P", "pages/one"])
        .assert()
        .success()
        .stdout("No changes between revisions 2 and 2.\n");
    let json = cmd(root.path())
        .args(["diff", "P-1", "--from", "1", "--to", "2", "--json"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["changed"], true);
    assert_eq!(
        (json["from"].as_u64(), json["to"].as_u64()),
        (Some(1), Some(2))
    );
    for args in [
        vec!["diff", "P-1", "--from", "9"],
        vec!["diff", "P-9", "--from", "1"],
        vec!["history", "P-9"],
        vec!["history", "P-3"],
        vec!["diff", "P-1", "--from", "1", "--context", "101"],
    ] {
        cmd(root.path()).args(&args).assert().code(65);
    }
    cmd(root.path())
        .args(["diff", "P-1"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--from"));
}

#[test]
fn audit_reads_the_audit_log() {
    use joedocs::store::Actor;
    let root = TempDir::new().unwrap();
    browse_store(root.path()).unwrap();
    cmd(root.path())
        .arg("audit")
        .assert()
        .success()
        .stdout("No audit entries.\n");
    let store = library_store(root.path()).unwrap();
    let laptop = Actor::new("laptop", "claude");
    store
        .audit("k1", &laptop, "update_document", Some("P-1"), "conflict")
        .unwrap();
    store
        .audit("k2", &Actor::new("ci", "cli"), "admin:status", None, "ok")
        .unwrap();
    drop(store);
    cmd(root.path()).arg("audit").assert().success().stdout(
        "TIME                  KEY     CLIENT  TOOL             DOCUMENT  OUTCOME\n\
             2026-10-26T07:33:20Z  ci      cli     admin:status     -         ok\n\
             2026-10-26T07:33:20Z  laptop  claude  update_document  P-1       conflict\n",
    );
    cmd(root.path())
        .args([
            "audit",
            "-k",
            "laptop",
            "-d",
            "p-1",
            "--outcome",
            "conflict",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("update_document"))
        .stdout(predicate::str::contains("admin:status").not());
    cmd(root.path())
        .args([
            "audit",
            "--tool",
            "admin:*",
            "--since",
            "2026-10-26",
            "--until",
            "2026-10-27",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("admin:status"))
        .stdout(predicate::str::contains("update_document").not());
    cmd(root.path())
        .args(["audit", "--since", "2026-10-27"])
        .assert()
        .success()
        .stdout("No audit entries.\n");
    cmd(root.path())
        .args(["audit", "-n", "1"])
        .assert()
        .success()
        .stdout(predicate::str::ends_with(
            "Showing 1-1 of 2; next page: --start 2\n",
        ));
    let json = cmd(root.path())
        .args(["audit", "--key", "laptop", "--json"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "items": [{
                "at": "2026-10-26T07:33:20Z", "key_id": "k1", "key_name": "laptop",
                "client": "claude", "tool": "update_document",
                "document_id": "P-1", "outcome": "conflict"
            }],
            "total": 1,
            "next_start": null
        })
    );
    for bad in [["--since", "yesterday"], ["--limit", "0"], ["-d", "nope"]] {
        cmd(root.path()).arg("audit").args(bad).assert().code(65);
    }
    // Client names are tidied on the way in, but the table does not rely
    // on it: a control character in a stored row is printed as an escape.
    let conn = joedocs::db::open(&root.path().join("state/joedocs.db")).unwrap();
    conn.execute(
        "UPDATE audit_log SET outcome = 'x\u{1b}[2Jy' WHERE key_name = 'ci'",
        [],
    )
    .unwrap();
    drop(conn);
    cmd(root.path())
        .args(["audit", "-k", "ci"])
        .assert()
        .success()
        .stdout(predicate::str::contains("x\\u{1b}[2Jy"))
        .stdout(predicate::str::contains("\u{1b}").not());
}

/// Control characters in stored text are printed as escapes in tables.
#[test]
fn list_escapes_control_characters_in_titles() {
    let root = TempDir::new().unwrap();
    browse_store(root.path()).unwrap();
    // Titles cannot hold control characters, so write one into the index
    // directly: the table must still not pass it through.
    let conn = joedocs::db::open(&root.path().join("state/joedocs.db")).unwrap();
    conn.execute(
        "UPDATE documents SET title = 'Bad\u{1b}[31m\nP-9  x' WHERE seq = 1",
        [],
    )
    .unwrap();
    drop(conn);
    let output = cmd(root.path())
        .args(["list", "-p", "p", "-t", "plans"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Bad\\u{1b}[31m\\nP-9  x"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert_eq!(text.lines().count(), 2, "{text}");
}

#[test]
fn systemd_install_dry_run_shows_the_unit_for_this_binary() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let output = cmd(root.path())
        .args(["systemd", "install", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(output).unwrap();
    let exe = std::fs::canonicalize(assert_cmd::cargo::cargo_bin!()).unwrap();
    assert!(
        out.contains(&format!("ExecStart=\"{}\" serve\n", exe.display())),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "Environment=\"JOEDOCS__STORAGE__HOME={}\"\n",
            vault(root.path()).display()
        )),
        "{out}"
    );
    assert!(!root.path().join(".config/systemd").exists());
    cmd(root.path())
        .args(["systemd", "install", "--run-as", "joedocs"])
        .assert()
        .code(65)
        .stderr("error: --run-as needs --system; a user unit runs as you\n");
}

/// JD-84 REQ-03, REQ-04: `INDEX.md` is no longer written or checked; one
/// left in a vault becomes the notice on `reindex`, and setting the
/// deprecated key is a warning, not an error.
#[test]
fn index_files_are_retired_and_the_old_key_warns() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let index = vault(root.path()).join("joedocs/INDEX.md");
    assert!(!index.exists());
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, "edited by hand\n").unwrap();
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");
    cmd(root.path()).arg("reindex").assert().success();
    let text = std::fs::read_to_string(&index).unwrap();
    assert!(
        text.starts_with("# INDEX.md is no longer maintained"),
        "{text}"
    );

    let warning = "documents.index_file: is no longer used and is ignored";
    cmd(root.path())
        .env("JOEDOCS__DOCUMENTS__INDEX_FILE", "true")
        .arg("check")
        .assert()
        .stdout(predicate::str::contains(warning));
    cmd(root.path())
        .env("JOEDOCS__DOCUMENTS__INDEX_FILE", "false")
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains(warning))
        .stdout(predicate::str::contains("INDEX.md files").not());
}

#[test]
fn a_project_title_changes_without_a_history_commit() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let commits = || {
        std::process::Command::new("git")
            .arg("--git-dir")
            .arg(root.path().join("state/history.git"))
            .args(["rev-list", "--all", "--count"])
            .output()
            .unwrap()
            .stdout
    };
    let before = commits();
    cmd(root.path())
        .args(["project", "title", "joedocs", "  JoeDocs   server "])
        .assert()
        .success()
        .stdout("Changed the title of project joedocs to: JoeDocs   server\n");
    cmd(root.path())
        .args(["project", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "joedocs  JD   0          JoeDocs   server",
        ));
    cmd(root.path())
        .args(["project", "title", "joedocs", " "])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("invalid title: must not be empty"));
    cmd(root.path())
        .args(["project", "title", "JD", "Other"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("project JD does not exist"));
    cmd(root.path())
        .args(["project", "title", "nowhere", "Other"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("project nowhere does not exist"));
    assert_eq!(commits(), before);
}

#[test]
fn check_reports_project_files_that_differ_from_the_history() {
    use joedocs::store::{Actor, ProjectFile, ProjectWrite};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    store
        .write_project_file(
            &Actor::new("laptop", "test"),
            &ProjectWrite {
                project: "joedocs",
                file: ProjectFile::Agents,
                content: "Rules\n",
                expected_revision: 0,
                summary: None,
            },
        )
        .unwrap();
    drop(store);
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");

    std::fs::write(vault(root.path()).join("joedocs/AGENTS.md"), "Edited\n").unwrap();
    std::fs::write(vault(root.path()).join("joedocs/ABOUT.md"), "By hand\n").unwrap();
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Project files (AGENTS.md, ABOUT.md, .joedocs.toml) that are missing, differ from the history or were not written through JoeDocs",
        ))
        .stdout(predicate::str::contains(
            "  joedocs/ABOUT.md: not written through JoeDocs (not in the history)\n  joedocs/AGENTS.md: differs from the history\n",
        ))
        .stdout(predicate::str::contains("send the content with update_project"))
        .stdout(predicate::str::contains("belong to no document").not());
}

#[test]
fn check_and_status_report_configuration_warnings() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let warning =
        "documents.closed_statuses: \"nope\" is not one of documents.statuses, so it is ignored";
    cmd(root.path())
        .env("JOEDOCS__DOCUMENTS__CLOSED_STATUSES", r#"["done", "nope"]"#)
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "Configuration warnings (the server still starts):\n  {warning}\n"
        )))
        .stderr(predicate::str::starts_with("error: check found 1 "));
    // Nothing listens on the bind address.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", format!("127.0.0.1:{port}"))
        .env("JOEDOCS__DOCUMENTS__CLOSED_STATUSES", "[]")
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "configuration warnings:\n  documents.closed_statuses: is empty; the default is used: done, rejected, superseded\n",
        ));
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");
}

/// Writes `~/.config/joedocs/config.toml` under `root` and returns the
/// themes directory beside it (not created).
fn user_config(root: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join(".config/joedocs");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("config.toml"),
        "[admin]\nweb_theme_light = \"joedocs\"\n",
    )?;
    Ok(dir.join("themes"))
}

/// A bind address nothing listens on.
fn free_address() -> std::io::Result<String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.to_string())
}

#[test]
fn a_bad_theme_file_is_a_check_problem_and_stops_serve() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let themes = user_config(root.path()).unwrap();
    // No themes directory beside the config file: nothing to report.
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");

    std::fs::create_dir(&themes).unwrap();
    let nord = include_str!("../src/web/themes/palettes/nord.css");
    std::fs::write(themes.join("arctic.css"), nord).unwrap();
    std::fs::write(themes.join("notes.txt"), "not a theme").unwrap();
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");

    let bad = themes.join("bad.css");
    std::fs::write(&bad, nord.replace("color-scheme: dark;", "")).unwrap();
    let fault = format!(
        "{}: no `color-scheme: light;` or `color-scheme: dark;` line",
        bad.display()
    );
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with(format!(
            "Theme problems (the server does not start):\n  {fault}\n"
        )))
        .stdout(predicate::str::contains("No problems found.").not())
        .stderr("error: check found 1 problems\n");
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", free_address().unwrap())
        .arg("serve")
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(78)
        .stdout(predicate::str::contains("http://").not())
        .stderr(predicate::str::contains(fault));

    std::fs::remove_file(&bad).unwrap();
    cmd(root.path())
        .env("JOEDOCS__ADMIN__WEB_THEME_DARK", "arctic")
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");
}

#[test]
fn a_theme_key_naming_no_theme_of_its_mode_stops_serve() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let fault = "admin.web_theme_dark: \"catppuccin-latte\" is a light theme; \
                 the dark themes are joedocs, catppuccin, gruvbox-material, jade-horse, nord, \
                 tokyo-night";
    cmd(root.path())
        .env("JOEDOCS__ADMIN__WEB_THEME_DARK", "catppuccin-latte")
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "Theme problems (the server does not start):\n  {fault}\n"
        )));
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", free_address().unwrap())
        .env("JOEDOCS__ADMIN__WEB_THEME_DARK", "catppuccin-latte")
        .arg("serve")
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(78)
        .stderr(predicate::str::contains(fault));
    // A relative directory is a configuration error, naming the key.
    cmd(root.path())
        .env("JOEDOCS__ADMIN__WEB_THEMES_DIR", "themes")
        .arg("serve")
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(78)
        .stderr(predicate::str::contains("admin.web_themes_dir"));
    // A set directory that does not exist.
    cmd(root.path())
        .env("JOEDOCS__ADMIN__WEB_THEMES_DIR", root.path().join("none"))
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "  admin.web_themes_dir: \"{}\" does not exist\n",
            root.path().join("none").display()
        )));
}

#[test]
fn a_skills_directory_others_can_write_is_a_check_problem_and_stops_serve() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let skills = root.path().join("skills");
    let folder = skills.join("my-skill");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("SKILL.md"),
        "---\nname: my-skill\ndescription: Mine.\n---\n# My skill\n",
    )
    .unwrap();
    for (path, mode) in [(&skills, 0o755), (&folder, 0o755)] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    std::fs::set_permissions(
        folder.join("SKILL.md"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    cmd(root.path())
        .env("JOEDOCS__SKILLS__DIR", &skills)
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");

    std::fs::set_permissions(&skills, std::fs::Permissions::from_mode(0o777)).unwrap();
    let fault = format!(
        "skills.dir: \"{}\" can be written by users other than its owner (mode 777)",
        skills.display()
    );
    cmd(root.path())
        .env("JOEDOCS__SKILLS__DIR", &skills)
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with(format!(
            "Skill problems (the server does not start):\n  {fault}\n"
        )))
        .stderr("error: check found 1 problems\n");
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", free_address().unwrap())
        .env("JOEDOCS__SKILLS__DIR", &skills)
        .arg("serve")
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(78)
        .stdout(predicate::str::contains("http://").not())
        .stderr(predicate::str::contains(fault));
    // A relative directory is a configuration error, naming the key.
    cmd(root.path())
        .env("JOEDOCS__SKILLS__DIR", "skills")
        .arg("check")
        .assert()
        .code(78)
        .stderr(predicate::str::contains("skills.dir"));
}

/// JD-154 MED-02: a link in a hidden entry of an otherwise valid
/// directory refuses the set, for `check` and `serve` alike.
#[test]
fn a_hidden_link_in_the_skills_directory_is_a_check_problem_and_stops_serve() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let skills = root.path().join("skills");
    let folder = skills.join("my-skill");
    std::fs::create_dir_all(skills.join(".cache")).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("SKILL.md"),
        "---\nname: my-skill\ndescription: Mine.\n---\n# My skill\n",
    )
    .unwrap();
    for path in [&skills, &folder, &skills.join(".cache")] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::set_permissions(
        folder.join("SKILL.md"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let link = skills.join(".cache/passwd");
    std::os::unix::fs::symlink("/etc/passwd", &link).unwrap();
    let fault = format!("skills.dir: \"{}\" is a symbolic link", link.display());
    cmd(root.path())
        .env("JOEDOCS__SKILLS__DIR", &skills)
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with(format!(
            "Skill problems (the server does not start):\n  {fault}\n"
        )))
        .stderr("error: check found 1 problems\n");
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", free_address().unwrap())
        .env("JOEDOCS__SKILLS__DIR", &skills)
        .arg("serve")
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(78)
        .stdout(predicate::str::contains("http://").not())
        .stderr(predicate::str::contains(fault));
}

#[test]
fn get_prints_a_document_or_one_part_of_it() {
    use joedocs::store::{Actor, NewDocument};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    store
        .create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Plan".into(),
                content: "First body.\n".into(),
                ..NewDocument::default()
            },
        )
        .unwrap();
    store
        .append(&actor, "JD-1", "Second part.\n", Some(1), None)
        .unwrap();
    let latest = store.get("JD-1", None).unwrap().markdown;
    let first = store.get("JD-1", Some(1)).unwrap().markdown;
    drop(store);
    let split = |text: &str| {
        let rest = text.strip_prefix("---\n").unwrap();
        let end = rest.find("\n---\n").unwrap();
        (rest[..=end].to_owned(), rest[end + 5..].to_owned())
    };
    let (yaml, body) = split(&latest);
    let (first_yaml, first_body) = split(&first);
    assert!(body.contains("Second part."), "{body}");

    let get = |args: &[&str]| {
        let mut command = cmd(root.path());
        command.arg("get").args(args);
        command
    };
    get(&["JD-1"]).assert().success().stdout(latest.clone());
    get(&["JD-1", "--content-only"])
        .assert()
        .success()
        .stdout(body.clone());
    let output = get(&["JD-1", "--front-matter-only"]).assert().success();
    let printed = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert_eq!(printed, yaml);
    assert!(!printed.contains("---"), "{printed}");
    assert!(printed.contains("id: JD-1\n"), "{printed}");
    assert!(printed.contains("revision: 2\n"), "{printed}");

    get(&["JD-1", "--version", "1"])
        .assert()
        .success()
        .stdout(first.clone());
    get(&["JD-1", "--version", "1", "--content-only"])
        .assert()
        .success()
        .stdout(first_body);
    get(&["JD-1", "--version", "1", "--front-matter-only"])
        .assert()
        .success()
        .stdout(first_yaml);
    get(&["JD-1", "--content-only", "--front-matter-only"])
        .assert()
        .code(2);

    for (args, expected) in [
        (vec![], latest.clone()),
        (vec!["--content-only"], body.clone()),
        (vec!["--front-matter-only"], yaml.clone()),
    ] {
        let file = root.path().join("out.md");
        std::fs::write(&file, "old contents").unwrap();
        let mut full = vec!["JD-1", "-f", file.to_str().unwrap()];
        full.extend(args);
        get(&full).assert().success().stdout("");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    }
    let file = root.path().join("long.md");
    get(&["JD-1", "--file", file.to_str().unwrap()])
        .assert()
        .success()
        .stdout("");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), latest);

    get(&["JD-9"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("JD-9"));
    let mut store = library_store(root.path()).unwrap();
    store.archive(&actor, "JD-1", "done").unwrap();
    drop(store);
    get(&["JD-1"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("joedocs archive restore JD-1"));
}

/// Answers one `GET /health` with `ok`, on a free loopback port.
fn health_responder() -> std::io::Result<std::net::SocketAddr> {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut seen = Vec::new();
            let mut byte = [0_u8; 1];
            while !seen.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                seen.push(byte[0]);
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok");
        }
    });
    Ok(addr)
}

#[test]
fn status_describes_the_installation_without_secrets() {
    use joedocs::store::{Actor, NewDocument};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    cmd(root.path())
        .args(["key", "create", "laptop", "--grant", "joedocs:write"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    for title in ["One", "Two"] {
        store
            .create(
                &actor,
                NewDocument {
                    project: "joedocs".into(),
                    title: title.into(),
                    content: "x".into(),
                    ..NewDocument::default()
                },
            )
            .unwrap();
    }
    store.archive(&actor, "JD-2", "done").unwrap();
    drop(store);

    // Nothing listens on the bind address.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let output = cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", format!("127.0.0.1:{port}"))
        .env("JOEDOCS_API_TOKEN", "jd_0123456789ab_secretvalue")
        .arg("status")
        .assert()
        .success();
    let text = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    for expected in [
        "JoeDocs ",
        &format!("bind: 127.0.0.1:{port}"),
        "health: not reachable",
        &vault(root.path()).display().to_string(),
        &root.path().join("state").display().to_string(),
        "database:",
        "history:",
        "index: current",
        "API keys: 1 active, 0 revoked",
        "joedocs",
    ] {
        assert!(
            text.contains(expected),
            "{expected:?} missing from:\n{text}"
        );
    }
    assert!(
        text.lines()
            .any(|l| l.split_whitespace().collect::<Vec<_>>() == ["joedocs", "JD", "1", "1"]),
        "{text}"
    );
    for secret in ["secretvalue", "jd_", "jda_", "jds_"] {
        assert!(!text.contains(secret), "{secret} leaked:\n{text}");
    }

    let addr = health_responder().unwrap();
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", addr.to_string())
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("health: ok"));
}

#[test]
fn status_says_how_plantuml_diagrams_are_drawn() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    // PATH holds `bin` and a directory with only git, so the plantuml
    // this machine may have is not found.
    let bin = root.path().join("bin");
    let git_bin = root.path().join("git-bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&git_bin).unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("git"))
        .find(|candidate| candidate.is_file())
        .unwrap();
    std::os::unix::fs::symlink(git, git_bin.join("git")).unwrap();
    let path = std::env::join_paths([&bin, &git_bin]).unwrap();
    let web = |cmd: &mut Command| {
        cmd.env("JOEDOCS__ADMIN__ENABLED", "true")
            .env("JOEDOCS__ADMIN__WEB_UI", "true")
            .env("JOEDOCS__ADMIN__USE_PLANTUML_CLI", "true")
            .env("PATH", &path)
            .arg("status");
    };
    // The key is on, but no plantuml is on PATH: source.
    let mut missing = cmd(root.path());
    web(&mut missing);
    missing.assert().success().stdout(predicate::str::contains(
        "PlantUML diagrams: shown as source (admin.use_plantuml_cli is on, but no plantuml command is on PATH)",
    ));
    let tool = bin.join("plantuml");
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut found = cmd(root.path());
    web(&mut found);
    found
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "PlantUML diagrams: drawn on the server by {}\n",
            tool.display()
        )));
}

#[test]
fn agents_prints_the_guide_for_this_installation() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let output = cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", "127.0.0.1:9911")
        .env("JOEDOCS_API_TOKEN", "jd_0123456789ab_secretvalue")
        .env("JOEDOCS_ADMIN_TOKEN", "jda_0123456789ab_secretvalue")
        .arg("agents")
        .assert()
        .success();
    let text = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(text.starts_with("# AGENTS.md"), "{text}");
    for expected in [
        vault(root.path()).display().to_string(),
        root.path().join("state").display().to_string(),
        "127.0.0.1:9911".to_owned(),
        env!("CARGO_PKG_VERSION").to_owned(),
    ] {
        assert!(text.contains(&expected), "{expected:?} missing");
    }
    assert!(!text.contains("{{"), "unfilled placeholder:\n{text}");
    assert!(!text.contains("secretvalue"), "{text}");
}

/// The entry names in a `.tgz` and the text of `manifest.json`.
fn archive_entries(path: &Path) -> std::io::Result<(Vec<String>, String)> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut names = Vec::new();
    let mut manifest = String::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.to_string_lossy().into_owned();
        if name == "manifest.json" {
            entry.read_to_string(&mut manifest)?;
        }
        names.push(name);
    }
    Ok((names, manifest))
}

#[test]
fn backup_writes_a_private_consistent_archive() {
    use joedocs::store::{Actor, NewDocument};
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    store
        .create(
            &Actor::new("laptop", "test"),
            NewDocument {
                project: "joedocs".into(),
                title: "Plan".into(),
                content: "x".into(),
                ..NewDocument::default()
            },
        )
        .unwrap();
    let head = store.summary().unwrap().history_head.unwrap();
    drop(store);

    let file = root.path().join("backup.tgz");
    cmd(root.path())
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("Backed up 1 document"));
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let (names, manifest) = archive_entries(&file).unwrap();
    for expected in [
        "manifest.json",
        "state/joedocs.db",
        "state/history.git/HEAD",
        "content/joedocs/home/Plan.md",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} missing: {names:?}"
        );
    }
    assert!(
        !names.iter().any(|n| n.contains("joedocs.lock")),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains("backup-staging")),
        "{names:?}"
    );
    let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(manifest["format"], 1);
    assert_eq!(manifest["history_head"], head.as_str());
    assert_eq!(manifest["joedocs_version"], env!("CARGO_PKG_VERSION"));
    assert!(manifest["schema_version"].as_u64().unwrap() >= 3);
    let leftovers: Vec<_> = std::fs::read_dir(root.path().join("state"))
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("backup-staging")
        })
        .collect();
    assert!(leftovers.is_empty(), "staging left behind");

    // An existing file is never replaced.
    cmd(root.path())
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("already exists"));
    assert_eq!(archive_entries(&file).unwrap().0, names);
}

#[test]
fn a_backup_restores_multi_file_documents_intact() {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    store
        .create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Roadmap".into(),
                content: "x\n".into(),
                multifile: true,
                ..NewDocument::default()
            },
        )
        .unwrap();
    for file in ["backlog/item-1", "notes"] {
        store
            .create_file(
                &actor,
                &NewFile {
                    document_id: "JD-1".into(),
                    file: file.into(),
                    content: format!("{file}\n"),
                    ..NewFile::default()
                },
            )
            .unwrap();
    }
    let files = store.list_files("JD-1", None).unwrap();
    drop(store);
    let backup = root.path().join("b.tgz");
    cmd(root.path())
        .args(["backup", backup.to_str().unwrap()])
        .assert()
        .success();
    let (names, manifest) = archive_entries(&backup).unwrap();
    assert!(
        names
            .iter()
            .any(|n| n == "content/joedocs/home/Roadmap/backlog/item-1.md"),
        "{names:?}"
    );
    let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(manifest["format"], 1);

    let home = root.path().join("restored/vault");
    let state = root.path().join("restored/state");
    cmd_at(root.path(), &home, &state)
        .args(["backup", "--restore", backup.to_str().unwrap()])
        .assert()
        .success();
    cmd_at(root.path(), &home, &state)
        .arg("check")
        .assert()
        .success();
    let paths = joedocs::store::Paths {
        home: home.clone(),
        state_dir: state.clone(),
    };
    let git = joedocs::history::GitCli::new(paths.git_dir(), &paths.home);
    let restored = joedocs::store::Store::open(
        paths,
        joedocs::store::Settings::from_config(&joedocs::Config::default()),
        Box::new(git),
        std::sync::Arc::new(joedocs::clock::SystemClock),
    )
    .unwrap();
    assert_eq!(restored.list_files("JD-1", None).unwrap(), files);
}

#[test]
fn document_commands_convert_move_and_restore_files() {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    for (title, multifile) in [("Plan", false), ("Roadmap", true), ("Backlog", true)] {
        store
            .create(
                &actor,
                NewDocument {
                    project: "joedocs".into(),
                    title: title.into(),
                    content: "x\n".into(),
                    multifile,
                    ..NewDocument::default()
                },
            )
            .unwrap();
    }
    store
        .create_file(
            &actor,
            &NewFile {
                document_id: "JD-2".into(),
                file: "a".into(),
                content: "a\n".into(),
                ..NewFile::default()
            },
        )
        .unwrap();
    drop(store);

    let run = |args: &[&str]| cmd(root.path()).args(args).assert();
    run(&["document", "convert", "JD-1"]).success().stdout(
        "Converted JD-1 to a multi-file document at revision 2: joedocs/home/Plan/Plan.md\n",
    );
    run(&["document", "convert", "JD-1"])
        .code(65)
        .stderr(predicate::str::contains("already a multi-file document"));
    run(&["document", "move-file", "JD-2", "a", "--to", "JD-3", "--as", "b"])
        .success()
        .stdout(
            "Moved a from JD-2 (now revision 3) to JD-3 (now revision 2) as b: joedocs/home/Backlog/b.md\n",
        );
    run(&["document", "restore-file", "JD-2", "a", "--version", "2"])
        .success()
        .stdout(
            "Restored a of JD-2 as it was at revision 2, now revision 4: joedocs/home/Roadmap/a.md\n",
        );
    run(&["document", "restore-file", "JD-2", "zz", "--version", "2"])
        .code(65)
        .stderr(predicate::str::contains("has no file zz at revision 2"));
    run(&["document", "move-file", "JD-2", "a", "--to", "JD-2"])
        .code(65)
        .stderr(predicate::str::contains("same document"));
    run(&["check"]).success();
    run(&["reindex"]).success();
    run(&["check"]).success();
}

/// JD-179 D-23, on the command line: a file that was archived, came back and
/// was renamed gets its old name back, with no second file.
#[test]
fn restore_file_takes_a_renamed_file_back() {
    let root = TempDir::new().unwrap();
    renamed_after_an_archive(root.path()).unwrap();
    let run = |args: &[&str]| cmd(root.path()).args(args).assert();
    run(&["document", "restore-file", "JD-1", "a", "--version", "2"])
        .success()
        .stdout(
            "Restored a of JD-1 as it was at revision 2, now revision 6: joedocs/home/Plan/a.md\n",
        );
    let store = library_store(root.path()).unwrap();
    let files = store.list_files("JD-1", None).unwrap();
    let files: Vec<&str> = files.iter().map(|file| file.file.as_str()).collect();
    assert_eq!(files, ["Plan", "a"]);
    run(&["check"]).success();
}

/// JD-1 "Plan", whose file `a` (revision 2) was archived, came back and is
/// called `b` now (revision 5).
fn renamed_after_an_archive(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    cmd(root).arg("init").assert().success();
    cmd(root)
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root)?;
    let actor = Actor::new("laptop", "test");
    let document = NewDocument {
        project: "joedocs".into(),
        title: "Plan".into(),
        content: "x\n".into(),
        multifile: true,
        ..NewDocument::default()
    };
    store.create(&actor, document)?;
    let file = NewFile {
        document_id: "JD-1".into(),
        file: "a".into(),
        content: "a\n".into(),
        ..NewFile::default()
    };
    store.create_file(&actor, &file)?;
    store.archive_file(&actor, "JD-1", "a", None, None)?;
    store.restore_file(&actor, "JD-1", "a", 2)?;
    store.rename_file(&actor, "JD-1", "a", "b", None)?;
    Ok(())
}

/// JD-164 D-19: `--rewrite-links` is off unless given, and says which
/// documents it changed.
#[test]
fn move_file_rewrites_the_links_to_the_file_only_when_asked() {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test");
    let links = "((JD-1/a)) and ((JD-1/b#h))\n";
    for (title, content) in [("Roadmap", links), ("Backlog", "x\n"), ("Notes", links)] {
        store
            .create(
                &actor,
                NewDocument {
                    project: "joedocs".into(),
                    title: title.into(),
                    content: content.into(),
                    multifile: true,
                    ..NewDocument::default()
                },
            )
            .unwrap();
    }
    for file in ["a", "b", "c"] {
        store
            .create_file(
                &actor,
                &NewFile {
                    document_id: "JD-1".into(),
                    file: file.into(),
                    content: "x\n".into(),
                    ..NewFile::default()
                },
            )
            .unwrap();
    }
    drop(store);

    let run = |args: &[&str]| cmd(root.path()).args(args).assert();
    let moved = |file: &str, revisions: (u64, u64)| {
        format!(
            "Moved {file} from JD-1 (now revision {}) to JD-2 (now revision {}) as {file}: joedocs/home/Backlog/{file}.md\n",
            revisions.0, revisions.1
        )
    };
    run(&["document", "move-file", "JD-1", "a", "--to", "JD-2"])
        .success()
        .stdout(moved("a", (5, 2)));
    run(&["get", "JD-3", "--content-only"])
        .success()
        .stdout(links);
    let rewrite = |file: &str| {
        let args = ["document", "move-file", "JD-1", file, "--to", "JD-2"];
        run(&[&args[..], &["--rewrite-links"]].concat())
    };
    rewrite("b").success().stdout(format!(
        "{}Rewrote the links to it in JD-1 (now revision 7), JD-3 (now revision 2)\n",
        moved("b", (7, 3))
    ));
    for id in ["JD-1", "JD-3"] {
        run(&["get", id, "--content-only"])
            .success()
            .stdout("((JD-1/a)) and ((JD-2/b#h))\n");
    }
    rewrite("c")
        .success()
        .stdout(format!("{}No links to it were found\n", moved("c", (8, 4))));
    run(&["check"]).success();
}

/// A store with JD-1, a single-file "Plan", and JD-2, a multi-file
/// "Roadmap" with the files `backlog/item one` (revision 2) and `notes` (3).
fn folder_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    cmd(root).arg("init").assert().success();
    cmd(root)
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root)?;
    let actor = Actor::new("laptop", "test");
    for (title, multifile) in [("Plan", false), ("Roadmap", true)] {
        store.create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: title.into(),
                content: "main\n".into(),
                multifile,
                ..NewDocument::default()
            },
        )?;
    }
    for file in ["backlog/item one", "notes"] {
        store.create_file(
            &actor,
            &NewFile {
                document_id: "JD-2".into(),
                file: file.into(),
                content: format!("{file}\n"),
                ..NewFile::default()
            },
        )?;
    }
    Ok(())
}

#[test]
fn get_prints_a_folder_and_its_parts() {
    let root = TempDir::new().unwrap();
    folder_store(root.path()).unwrap();
    let run = |args: &[&str]| cmd(root.path()).args(args).assert();

    let listed = run(&["get", "JD-2"]).success();
    let text = String::from_utf8(listed.get_output().stdout.clone()).unwrap();
    let (main, list) = text.split_once("\n--- Other files of JD-2 ---\n").unwrap();
    assert!(
        main.starts_with("---\nid: JD-2\n") && main.ends_with("---\nmain\n"),
        "{main}"
    );
    let lines: Vec<&str> = list.lines().collect();
    assert!(
        lines[0].starts_with("FILE") && lines[0].contains("REVISION"),
        "{list}"
    );
    assert!(lines[1].starts_with("backlog/item one  2 "), "{list}");
    assert!(lines[2].starts_with("notes"), "{list}");
    run(&["get", "JD-2", "--content-only"])
        .success()
        .stdout("main\n");
    run(&["get", "JD-2", "--version", "2"])
        .success()
        .stdout(predicate::str::contains("backlog/item one"))
        .stdout(predicate::str::contains("notes").not());
    run(&[
        "get",
        "JD-2",
        "--part",
        "backlog/item one",
        "--content-only",
    ])
    .success()
    .stdout("backlog/item one\n");
    run(&["get", "JD-2", "--part", "notes.md", "--front-matter-only"])
        .success()
        .stdout(predicate::str::starts_with("document: JD-2\nrevision: 3\n"));
    run(&["get", "JD-2", "--part", "notes", "--version", "2"])
        .code(65)
        .stderr(predicate::str::contains("has no file notes at revision 2"));
    let out = root.path().join("notes.md");
    run(&[
        "get",
        "JD-2",
        "--part",
        "notes",
        "-f",
        out.to_str().unwrap(),
    ])
    .success()
    .stdout("");
    assert!(
        std::fs::read_to_string(&out)
            .unwrap()
            .ends_with("---\nnotes\n")
    );

    run(&["get", "JD-2", "--archive", "x.tgz", "--part", "notes"]).code(2);
    run(&["get", "JD-1", "--part", "notes"])
        .code(65)
        .stderr(predicate::str::contains("single-file document"));
    run(&["get", "JD-1", "--archive", "x.tgz"])
        .code(65)
        .stderr(predicate::str::contains("single-file document"));
    // A single-file document prints as before, with no list.
    run(&["get", "JD-1"])
        .success()
        .stdout(predicate::str::ends_with("---\nmain\n"));
}

#[test]
fn a_failed_write_names_the_output_path() {
    let root = TempDir::new().unwrap();
    folder_store(root.path()).unwrap();
    let run = |args: &[&str]| cmd(root.path()).args(args).assert();
    for args in [
        vec!["get", "JD-1", "-f", "missing/out.md"],
        vec!["get", "JD-2", "-P", "notes", "-f", "missing/notes.md"],
        vec!["get", "JD-2", "--archive", "missing/out.tgz"],
    ] {
        let path = args[args.len() - 1];
        run(&args).code(74).stderr(format!(
            "error: cannot write {path}: No such file or directory (os error 2)\n"
        ));
    }
    assert!(!root.path().join("missing").exists());
}

#[test]
fn get_help_points_to_part_for_a_file_of_a_document() {
    let root = TempDir::new().unwrap();
    let output = cmd(root.path()).args(["get", "--help"]).assert().success();
    let help = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    let file = help
        .split("\n  -")
        .find(|option| option.starts_with("f, --file"))
        .unwrap();
    assert!(file.contains("output"), "{file}");
    assert!(file.contains("-P/--part"), "{file}");
}

#[test]
fn get_archives_a_folder() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().unwrap();
    folder_store(root.path()).unwrap();
    let run = |args: &[&str]| cmd(root.path()).args(args).assert();
    let archive = root.path().join("roadmap.tgz");
    run(&["get", "JD-2", "--archive", archive.to_str().unwrap()])
        .success()
        .stdout("");
    let mode = std::fs::metadata(&archive).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let mut names: Vec<String> = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&archive).unwrap(),
    ))
    .entries()
    .unwrap()
    .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
    .collect();
    names.sort();
    assert_eq!(names, ["Roadmap.md", "backlog/item one.md", "notes.md"]);
    run(&[
        "get",
        "JD-2",
        "--archive",
        archive.to_str().unwrap(),
        "--version",
        "1",
    ])
    .success();
    let at_one = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&archive).unwrap(),
    ))
    .entries()
    .unwrap()
    .count();
    assert_eq!(at_one, 1);
}

#[test]
fn get_archives_a_converted_document_at_an_earlier_revision() {
    let root = TempDir::new().unwrap();
    folder_store(root.path()).unwrap();
    let run = |args: &[&str]| cmd(root.path()).args(args).assert();
    run(&["document", "convert", "JD-1"]).success();
    let archive = root.path().join("plan.tgz");
    run(&[
        "get",
        "JD-1",
        "--archive",
        archive.to_str().unwrap(),
        "--version",
        "1",
    ])
    .success();
    let names: Vec<String> = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&archive).unwrap(),
    ))
    .entries()
    .unwrap()
    .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
    .collect();
    assert_eq!(names, ["Plan.md"]);
}

#[test]
fn backup_waits_for_a_writer_holding_the_lock() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(root.path().join("state/joedocs.lock"))
        .unwrap();
    lock.lock().unwrap();
    let file = root.path().join("waited.tgz");
    let mut backup = cmd(root.path());
    backup.args(["backup", file.to_str().unwrap()]);
    let running = std::thread::spawn(move || backup.assert().success());
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(!file.exists(), "backup ran while the lock was held");
    lock.unlock().unwrap();
    running.join().unwrap();
    assert!(file.exists());
}

#[test]
fn file_writes_and_folder_operations_wait_for_a_writer_holding_the_lock() {
    use joedocs::store::Actor;
    let root = TempDir::new().unwrap();
    folder_store(root.path()).unwrap();
    let mut store = library_store(root.path()).unwrap();
    store
        .append_file(
            &Actor::new("laptop", "test"),
            "JD-2",
            "notes",
            "later\n",
            None,
            None,
        )
        .unwrap();
    drop(store);
    let notes = root.path().join("vault/joedocs/home/Roadmap/notes.md");
    let single = root.path().join("vault/joedocs/home/Plan.md");
    let notes_before = std::fs::read_to_string(&notes).unwrap();
    assert!(notes_before.ends_with("later\n"));

    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(root.path().join("state/joedocs.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut restore = cmd(root.path());
    restore.args([
        "document",
        "restore-file",
        "JD-2",
        "notes",
        "--version",
        "3",
    ]);
    let mut convert = cmd(root.path());
    convert.args(["document", "convert", "JD-1"]);
    let restoring = std::thread::spawn(move || restore.assert().success());
    let converting = std::thread::spawn(move || convert.assert().success());
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert_eq!(
        std::fs::read_to_string(&notes).unwrap(),
        notes_before,
        "a file write ran while the lock was held"
    );
    assert!(
        single.exists(),
        "a folder operation ran while the lock was held"
    );
    lock.unlock().unwrap();
    restoring.join().unwrap();
    converting.join().unwrap();
    assert!(!std::fs::read_to_string(&notes).unwrap().contains("later"));
    assert!(!single.exists());
    assert!(root.path().join("vault/joedocs/home/Plan/Plan.md").exists());
    cmd(root.path()).arg("check").assert().success();
}

/// A store under `root` with one project, one document and one key; returns
/// the key's token.
fn populated(root: &Path) -> String {
    use joedocs::store::{Actor, NewDocument};
    cmd(root).arg("init").assert().success();
    cmd(root)
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let created = cmd(root)
        .args(["key", "create", "laptop", "--grant", "joedocs:write"])
        .assert()
        .success();
    let token = String::from_utf8(created.get_output().stdout.clone())
        .unwrap_or_default()
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned();
    if let Ok(mut store) = library_store(root) {
        let actor = Actor::new("laptop", "test");
        let _ = store.create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Plan".into(),
                content: "first\n".into(),
                ..NewDocument::default()
            },
        );
        let _ = store.append(&actor, "JD-1", "second\n", Some(1), None);
    }
    token
}

/// `cmd` pointed at another vault and state directory.
fn cmd_at(root: &Path, home: &Path, state: &Path) -> Command {
    let mut command = cmd(root);
    command
        .env("JOEDOCS__STORAGE__HOME", home)
        .env("JOEDOCS__STORAGE__STATE_DIR", state);
    command
}

#[test]
fn restore_round_trips_a_backup_into_empty_directories() {
    use secrecy::SecretString;
    let root = TempDir::new().unwrap();
    let token = populated(root.path());
    let file = root.path().join("b.tgz");
    cmd(root.path())
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .success();

    let home = root.path().join("restored/vault");
    let state = root.path().join("restored/state");
    std::fs::create_dir_all(&home).unwrap(); // empty is fine
    cmd(root.path())
        .args(["backup", "--restore", "--content-dir"])
        .arg(&home)
        .arg("--state-dir")
        .arg(&state)
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::str::contains("Restored 1 document"))
        .stdout(predicate::str::contains(
            "The backup has 1 single-file document from before 0.7.0: `serve` backs the store up, \
             then converts them to multi-file, when it starts.\n",
        ))
        .stdout(predicate::str::contains("No problems found."))
        .stdout(predicate::str::contains("state_dir ="));

    // Its single-file document is named until the upgrade converts it.
    cmd_at(root.path(), &home, &state)
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains("  JD-1 joedocs/home/Plan.md\n"));
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(&state),
            0o700,
            "the restored state directory is private"
        );
        assert_eq!(mode(&state.join("joedocs.db")), 0o600);
    }
    let original = cmd(root.path()).args(["get", "JD-1"]).assert().success();
    cmd_at(root.path(), &home, &state)
        .args(["get", "JD-1"])
        .assert()
        .success()
        .stdout(String::from_utf8(original.get_output().stdout.clone()).unwrap());

    let before = library_store(root.path())
        .unwrap()
        .history("JD-1", 1, 50)
        .unwrap();
    let restored = {
        use std::sync::Arc;
        let paths = joedocs::store::Paths {
            home: home.clone(),
            state_dir: state.clone(),
        };
        let git = joedocs::history::GitCli::new(paths.git_dir(), &paths.home);
        joedocs::store::Store::open(
            paths,
            joedocs::store::Settings::from_config(&joedocs::Config::default()),
            Box::new(git),
            Arc::new(joedocs::clock::FixedClock::at(1_793_000_000)),
        )
        .unwrap()
    };
    assert_eq!(restored.history("JD-1", 1, 50).unwrap(), before);
    let key = restored
        .authenticate(&SecretString::from(token))
        .unwrap()
        .expect("the key still authenticates");
    assert_eq!(key.name, "laptop");
    drop(restored);
    // The upgrade converts its single-file document, then check is clean.
    cmd_at(root.path(), &home, &state)
        .args(["document", "convert", "--all"])
        .assert()
        .success();
    cmd_at(root.path(), &home, &state)
        .arg("check")
        .assert()
        .success();
}

#[test]
fn restore_uses_the_configured_paths_and_refuses_non_empty_ones() {
    let root = TempDir::new().unwrap();
    populated(root.path());
    let file = root.path().join("b.tgz");
    cmd(root.path())
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .success();
    // The configured store is not empty.
    cmd(root.path())
        .args(["backup", "--restore"])
        .arg(&file)
        .assert()
        .code(65)
        .stderr(predicate::str::contains("is not empty"));
    // Configured paths that do not exist yet.
    let other = TempDir::new().unwrap();
    cmd_at(
        root.path(),
        &other.path().join("vault"),
        &other.path().join("state"),
    )
    .args(["backup", "--restore"])
    .arg(&file)
    .assert()
    .success()
    .stdout(predicate::str::contains("state_dir =").not());
    // --state-dir without --restore is a usage error.
    cmd(root.path())
        .args(["backup", "--state-dir", "/tmp/x"])
        .arg(&file)
        .assert()
        .code(2);
}

/// A gzip tar with `manifest` first, then `entry` with raw header fields.
fn crafted(
    path: &Path,
    manifest: &str,
    name: &[u8],
    kind: tar::EntryType,
    link: Option<&str>,
) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::default(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(manifest.len() as u64);
    header.set_mode(0o600);
    header.set_cksum();
    builder.append_data(&mut header, "manifest.json", manifest.as_bytes())?;
    let mut header = tar::Header::new_gnu();
    if let Some(gnu) = header.as_gnu_mut() {
        gnu.name[..name.len()].copy_from_slice(name);
    }
    header.set_entry_type(kind);
    header.set_mode(0o644);
    if let Some(link) = link {
        header.set_link_name(link)?;
    }
    let data: &[u8] = if kind == tar::EntryType::Regular {
        b"x"
    } else {
        b""
    };
    header.set_size(data.len() as u64);
    header.set_cksum();
    builder.append(&header, data)?;
    builder.into_inner()?.finish()?;
    Ok(())
}

/// A manifest, an entry name, its type, its link target, and the expected error text.
type HostileCase<'a> = (String, &'a [u8], tar::EntryType, Option<&'a str>, &'a str);

#[test]
fn restore_refuses_unknown_formats_newer_schemas_and_hostile_entries() {
    let root = TempDir::new().unwrap();
    let manifest = |format: u32, schema: u32| {
        format!(
            r#"{{"format":{format},"joedocs_version":"9.9.9","schema_version":{schema},"created_at":"2026-11-08T00:00:00Z","history_head":null,"documents":0,"vault":"/v","state_dir":"/s"}}"#
        )
    };
    let good = manifest(1, 1);
    let cases: Vec<HostileCase<'_>> = vec![
        (
            manifest(2, 1),
            b"content/a.md",
            tar::EntryType::Regular,
            None,
            "format 2",
        ),
        (
            manifest(1, 99),
            b"content/a.md",
            tar::EntryType::Regular,
            None,
            "schema version 99",
        ),
        (
            good.clone(),
            b"/etc/evil",
            tar::EntryType::Regular,
            None,
            "/etc/evil",
        ),
        (
            good.clone(),
            b"content/../../evil",
            tar::EntryType::Regular,
            None,
            "content/../../evil",
        ),
        (
            good.clone(),
            b"elsewhere/a.md",
            tar::EntryType::Regular,
            None,
            "elsewhere/a.md",
        ),
        (
            good.clone(),
            b"content/link",
            tar::EntryType::Symlink,
            Some("/etc/passwd"),
            "content/link",
        ),
        (
            good.clone(),
            b"content/hard",
            tar::EntryType::Link,
            Some("content/a.md"),
            "content/hard",
        ),
        (
            good.clone(),
            b"content/dev",
            tar::EntryType::Char,
            None,
            "content/dev",
        ),
    ];
    for (index, (manifest, name, kind, link, expected)) in cases.into_iter().enumerate() {
        let file = root.path().join(format!("bad{index}.tgz"));
        crafted(&file, &manifest, name, kind, link).unwrap();
        let home = root.path().join(format!("r{index}/vault"));
        let state = root.path().join(format!("r{index}/state"));
        cmd(root.path())
            .args(["backup", "--restore", "--content-dir"])
            .arg(&home)
            .arg("--state-dir")
            .arg(&state)
            .arg(&file)
            .assert()
            .code(65)
            .stderr(predicate::str::contains(expected));
        for dir in [&home, &state] {
            let empty = std::fs::read_dir(dir).map_or(true, |mut d| d.next().is_none());
            assert!(empty, "{} left files behind for {expected}", dir.display());
        }
        assert!(!root.path().join("evil").exists());
    }
}

#[test]
fn admin_tokens_are_created_with_a_totp_secret_listed_and_revoked() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    let created = cmd(root.path())
        .args(["admin-token", "create", "laptop"])
        .assert()
        .success();
    let text = String::from_utf8(created.get_output().stdout.clone()).unwrap();
    let token = text.lines().last().unwrap();
    assert!(
        token.starts_with("jda_") && token.len() == 4 + 12 + 1 + 64,
        "{text}"
    );
    assert!(
        text.contains("on the client, export JOEDOCS_ADMIN_TOKEN with it"),
        "{text}"
    );
    let uri = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("otpauth://totp/JoeDocs:laptop?secret="))
        .unwrap_or_else(|| panic!("no otpauth URI in:\n{text}"));
    assert!(
        uri.ends_with("&issuer=JoeDocs&algorithm=SHA1&digits=6&period=30"),
        "{uri}"
    );
    let secret = uri
        .trim_start_matches("otpauth://totp/JoeDocs:laptop?secret=")
        .split('&')
        .next()
        .unwrap();
    assert_eq!(secret.len(), 32, "20 bytes in base32 without padding");
    assert!(
        text.lines().any(|l| l.trim() == secret),
        "the secret on its own line:\n{text}"
    );

    cmd(root.path())
        .args(["admin-token", "create", "laptop"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("already exists"));
    let list = cmd(root.path())
        .args(["admin-token", "list"])
        .assert()
        .success();
    let listed = String::from_utf8(list.get_output().stdout.clone()).unwrap();
    assert!(
        listed.contains("laptop") && listed.contains("active"),
        "{listed}"
    );
    assert!(
        !listed.contains(secret) && !listed.contains("jda_"),
        "{listed}"
    );
    cmd(root.path())
        .args(["admin-token", "revoke", "laptop"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Revoked admin token laptop"));
    cmd(root.path())
        .args(["admin-token", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("revoked"));
    cmd(root.path())
        .args(["admin-token", "revoke", "nobody"])
        .assert()
        .code(65);
}

/// Rewrites the backup `from` into `to`, dropping entries for which `keep`
/// is false and adding `extra` entries at the end.
fn rewrite_archive(
    from: &Path,
    to: &Path,
    keep: impl Fn(&str) -> bool,
    extra: &[(&str, &[u8])],
) -> std::io::Result<()> {
    use std::io::Read as _;
    let mut reader = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(from)?));
    let mut writer = tar::Builder::new(flate2::write::GzEncoder::new(
        std::fs::File::create(to)?,
        flate2::Compression::default(),
    ));
    for entry in reader.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.to_string_lossy().into_owned();
        if !keep(&name) {
            continue;
        }
        let mut header = entry.header().clone();
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        writer.append_data(&mut header, &name, data.as_slice())?;
    }
    for (name, data) in extra {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o600);
        header.set_cksum();
        writer.append_data(&mut header, name, *data)?;
    }
    writer.into_inner()?.finish()?;
    Ok(())
}

#[test]
fn a_restore_that_cannot_open_the_store_leaves_its_targets_as_they_were() {
    let root = TempDir::new().unwrap();
    populated(root.path());
    let good = root.path().join("good.tgz");
    cmd(root.path())
        .args(["backup", good.to_str().unwrap()])
        .assert()
        .success();
    let bad_db = root.path().join("bad-db.tgz");
    rewrite_archive(
        &good,
        &bad_db,
        |n| n != "state/joedocs.db",
        &[("state/joedocs.db", b"not a database")],
    )
    .unwrap();
    let no_history = root.path().join("no-history.tgz");
    rewrite_archive(
        &good,
        &no_history,
        |n| !n.starts_with("state/history.git"),
        &[],
    )
    .unwrap();

    for (index, archive) in [&bad_db, &no_history].into_iter().enumerate() {
        // Absent targets end up absent.
        let absent = root.path().join(format!("absent{index}"));
        cmd(root.path())
            .args(["backup", "--restore", "--state-dir"])
            .arg(absent.join("state"))
            .arg("--content-dir")
            .arg(absent.join("vault"))
            .arg(archive)
            .assert()
            .failure()
            .code(predicate::ne(1));
        assert!(
            !absent.join("state").exists() && !absent.join("vault").exists(),
            "{}",
            archive.display()
        );
        // Empty targets end up empty, and a good archive restores into them.
        let empty = root.path().join(format!("empty{index}"));
        for dir in ["state", "vault"] {
            std::fs::create_dir_all(empty.join(dir)).unwrap();
        }
        let restore = |file: &Path| {
            let mut command = cmd(root.path());
            command
                .args(["backup", "--restore", "--state-dir"])
                .arg(empty.join("state"))
                .arg("--content-dir")
                .arg(empty.join("vault"))
                .arg(file);
            command
        };
        restore(archive).assert().failure().code(predicate::ne(1));
        for dir in ["state", "vault"] {
            assert_eq!(
                std::fs::read_dir(empty.join(dir)).unwrap().count(),
                0,
                "{dir} not emptied"
            );
        }
        restore(&good).assert().success();
    }

    // A store that opens but has problems keeps its data and exits 1.
    let stray = root.path().join("stray.tgz");
    rewrite_archive(&good, &stray, |_| true, &[("content/stray.md", b"x")]).unwrap();
    let kept = root.path().join("kept");
    cmd(root.path())
        .args(["backup", "--restore", "--state-dir"])
        .arg(kept.join("state"))
        .arg("--content-dir")
        .arg(kept.join("vault"))
        .arg(&stray)
        .assert()
        .code(1);
    assert!(kept.join("state/joedocs.db").is_file());
    assert!(kept.join("vault/stray.md").is_file());
}

#[test]
fn restore_refuses_an_archive_whose_gzip_checksum_or_length_is_wrong() {
    let root = TempDir::new().unwrap();
    populated(root.path());
    let good = root.path().join("good.tgz");
    cmd(root.path())
        .args(["backup", good.to_str().unwrap()])
        .assert()
        .success();
    let bytes = std::fs::read(&good).unwrap();
    // The gzip trailer is the CRC-32 of the data, then its length.
    let trailer = bytes.len() - 8;
    let mut bad_crc = bytes.clone();
    bad_crc[trailer] ^= 0xff;
    let mut bad_length = bytes.clone();
    bad_length[trailer + 4] ^= 0xff;
    let truncated = bytes[..trailer].to_vec();

    for (index, damaged) in [bad_crc, bad_length, truncated].into_iter().enumerate() {
        let file = root.path().join(format!("damaged{index}.tgz"));
        std::fs::write(&file, damaged).unwrap();
        let target = root.path().join(format!("r{index}"));
        cmd(root.path())
            .args(["backup", "--restore", "--state-dir"])
            .arg(target.join("state"))
            .arg("--content-dir")
            .arg(target.join("vault"))
            .arg(&file)
            .assert()
            .code(65)
            .stderr(predicate::str::contains("damaged"));
        assert!(
            !target.join("state").exists() && !target.join("vault").exists(),
            "damaged{index} left files behind"
        );
    }
}

/// JD-124 REQ-07: `check` reports front matter that breaks the key list
/// and a hand-edited server key file, each counted as a problem.
#[test]
fn check_reports_key_problems_and_key_files() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    store
        .create(
            &joedocs::store::Actor::new("laptop", "test"),
            joedocs::store::NewDocument {
                project: "joedocs".into(),
                doc_type: Some("plans".into()),
                title: "Plan".into(),
                content: "Body\n".into(),
                ..joedocs::store::NewDocument::default()
            },
        )
        .unwrap();
    drop(store);
    let plan = vault(root.path()).join("joedocs/plans/Plan.md");
    let text = std::fs::read_to_string(&plan).unwrap();
    std::fs::write(
        &plan,
        text.replacen("type: plans\n", "type: plans\ncolour: red\n", 1),
    )
    .unwrap();
    std::fs::write(vault(root.path()).join(".joedocs.toml"), "version = 1\n").unwrap();
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Front matter that breaks the key list (rename a key with `joedocs front-matter rename`, or add it to a key file):\n  JD-1: \"colour\" is not a front matter key for a plans document",
        ))
        .stdout(predicate::str::contains(
            "Key files that are missing, differ from the history, were not written through JoeDocs or are left out of the key list:\n  .joedocs.toml: not written through JoeDocs (not in the history)\n",
        ))
        .stdout(predicate::str::contains("joedocs front-matter put"));
}

/// JD-124 REQ-10: `project set` sets and clears a project's fields; a
/// field and its `--clear-` flag together are refused.
#[test]
fn project_set_sets_and_clears_project_fields() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    cmd(root.path())
        .args([
            "project",
            "set",
            "joedocs",
            "--git-origin",
            "git@github.com:joelee/joedocs-mcp.git",
            "--agent-profile",
            "Rust, test first",
        ])
        .assert()
        .success()
        .stdout(
            "Changed git_origin, agent_profile of project joedocs (project revision 1):\n  git_origin     git@github.com:joelee/joedocs-mcp.git\n  agent_profile  Rust, test first\n  owner          (unset)\n",
        );
    cmd(root.path())
        .args(["project", "set", "joedocs", "--clear-agent-profile"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with(
            "Changed agent_profile of project joedocs (project revision 2):\n",
        ));
    cmd(root.path())
        .args([
            "project",
            "set",
            "joedocs",
            "--owner",
            "alice",
            "--clear-owner",
        ])
        .assert()
        .code(2);
    cmd(root.path())
        .args(["project", "set", "joedocs", "--owner", "nobody"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("nobody"));
    cmd(root.path())
        .args(["project", "set", "joedocs", "--git-origin", "http://x/y"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("https or ssh"));
    cmd(root.path()).arg("check").assert().success();
}

/// A store from before 0.7.0 whose single-file JD-1 has the 0.6.9 review
/// skill's `related_plan: JD-9`, written with the key check off.
fn legacy_key_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument};
    use std::sync::Arc;
    cmd(root).arg("init").assert().success();
    cmd(root)
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let paths = joedocs::store::Paths {
        home: vault(root),
        state_dir: root.join("state"),
    };
    let git = joedocs::history::GitCli::new(paths.git_dir(), &paths.home);
    let mut config = joedocs::Config::default();
    config.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off;
    let mut store = joedocs::store::Store::open(
        paths,
        joedocs::store::Settings::from_config(&config),
        Box::new(git),
        Arc::new(joedocs::clock::FixedClock::at(1_793_000_000)),
    )?;
    let mut front_matter = joedocs::document::front_matter::Fields::new();
    front_matter.insert("related_plan".into(), "JD-9".into());
    store.create(
        &Actor::new("admin", "test"),
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("reviews".into()),
            title: "Old review".into(),
            content: "Body\n".into(),
            front_matter,
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

#[test]
fn restoring_a_backup_with_old_keys_notes_them_and_succeeds() {
    let root = TempDir::new().unwrap();
    legacy_key_store(root.path()).unwrap();
    let file = root.path().join("old.tgz");
    cmd(root.path())
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .success();
    let restore = |dir: &str, file: &Path| {
        let mut command = cmd(root.path());
        command
            .args(["backup", "--restore", "--content-dir"])
            .arg(root.path().join(dir).join("vault"))
            .arg("--state-dir")
            .arg(root.path().join(dir).join("state"))
            .arg(file);
        command.assert()
    };
    restore("a", &file)
        .success()
        .stdout(predicate::str::contains(
            "The backup has 1 single-file document from before 0.7.0",
        ))
        .stdout(predicate::str::contains(
            "The backup has 1 front matter problem the key list of 0.7.0 reports: \
             run `joedocs check` to list it, and `joedocs front-matter rename` to fix old names.\n",
        ))
        .stdout(predicate::str::contains("No problems found."));
    // `check` still lists the key.
    let a = root.path().join("a");
    cmd_at(root.path(), &a.join("vault"), &a.join("state"))
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains("related_plan"));

    // Any other problem still fails the restore: a file changed by hand.
    std::fs::write(
        vault(root.path()).join("joedocs/reviews/Old review.md"),
        "By hand\n",
    )
    .unwrap();
    let drifted = root.path().join("drifted.tgz");
    cmd(root.path())
        .args(["backup", drifted.to_str().unwrap()])
        .assert()
        .success();
    restore("b", &drifted).code(1);
}

/// Adds two single-file documents, as a store from before 0.7.0 has.
fn single_file_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument};
    let mut store = library_store(root)?;
    store.add_project("joedocs", "JD", None)?;
    for title in ["One", "Two"] {
        store.create(
            &Actor::new("admin", "test"),
            NewDocument {
                project: "joedocs".into(),
                title: title.into(),
                content: format!("{title}\n"),
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// The backups in `state/backups`.
fn backups(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root.join("state/backups"))
        .map(|dir| dir.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// JD-124 REQ-12, D-05: `document convert --all` backs the store up
/// (0600, a backup that restores the store as it was), then converts every
/// single-file document in one commit; a second run does nothing.
#[test]
fn document_convert_all_backs_up_then_converts_every_single_file_document() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    single_file_store(root.path()).unwrap();
    let output = cmd(root.path())
        .args(["document", "convert", "--all"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let backup = backups(root.path());
    assert_eq!(backup.len(), 1, "{backup:?}");
    let backup = &backup[0];
    let name = backup.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("before-0.7.0-convert-")
            && backup.extension() == Some(std::ffi::OsStr::new("tgz")),
        "{name}"
    );
    let mode = std::fs::metadata(backup).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!(
            "Backed up the store to {}\n\
             Converted 2 single-file documents to multi-file in one commit:\n\
             \x20 JD-1 revision 2 joedocs/home/One/One.md\n\
             \x20 JD-2 revision 2 joedocs/home/Two/Two.md\n",
            backup.display()
        )
    );
    assert!(vault(root.path()).join("joedocs/home/One/One.md").exists());
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");

    cmd(root.path())
        .args(["document", "convert", "--all"])
        .assert()
        .success()
        .stdout("No single-file documents to convert.\n");
    assert_eq!(backups(root.path()).len(), 1);

    // The backup restores the store as it was before.
    let restored = root.path().join("restored");
    cmd(root.path())
        .arg("backup")
        .arg(backup)
        .arg("--restore")
        .arg("--state-dir")
        .arg(restored.join("state"))
        .arg("--content-dir")
        .arg(restored.join("vault"))
        .assert()
        .success();
    assert!(restored.join("vault/joedocs/home/One.md").exists());
    assert!(!restored.join("vault/joedocs/home/One").exists());
}

/// A single-file "Plan" (JD-1) whose two folder names are taken by the
/// multi-file documents "Plan" and "Plan (JD-1)".
fn blocked_store(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument};
    let mut store = library_store(root)?;
    store.add_project("joedocs", "JD", None)?;
    let actor = Actor::new("admin", "test");
    for (title, multifile) in [("Plan", false), ("Plan", true), ("Plan (JD-1)", true)] {
        store.create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: title.into(),
                content: "Body\n".into(),
                multifile,
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// JD-124 AMD02-REQ-03: with only blocked single-file documents,
/// `document convert --all` lists them, exits 0 and writes nothing, and
/// the start-up conversion gets the same list and no backup.
#[test]
fn convert_all_lists_the_documents_it_cannot_convert() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    blocked_store(root.path()).unwrap();
    cmd(root.path())
        .args(["document", "convert", "--all"])
        .assert()
        .success()
        .stdout(
            "No single-file documents could be converted. Left as single-file documents (see `joedocs check`):\n\
             \x20 JD-1 joedocs/home/Plan.md (no free folder name: rename it, then convert again)\n",
        );
    assert_eq!(backups(root.path()), Vec::<PathBuf>::new());
    assert!(vault(root.path()).join("joedocs/home/Plan.md").exists());
    let mut store = library_store(root.path()).unwrap();
    let outcome = joedocs::admin::convert_all_after_backup(&mut store).unwrap();
    assert_eq!(
        outcome,
        joedocs::admin::ConvertAll::Blocked(vec![
            "JD-1 joedocs/home/Plan.md (no free folder name: rename it, then convert again)"
                .to_owned()
        ])
    );
    assert_eq!(backups(root.path()), Vec::<PathBuf>::new());
}

/// `document convert` takes a document ID or `--all`, not both.
#[test]
fn document_convert_needs_an_id_or_all() {
    let root = TempDir::new().unwrap();
    cmd(root.path())
        .args(["document", "convert"])
        .assert()
        .code(2);
    cmd(root.path())
        .args(["document", "convert", "JD-1", "--all"])
        .assert()
        .code(2);
}

/// JD-124 D-05: when the backup cannot be written, `serve` stops with an
/// error naming it and converts nothing; `check` names the single-file
/// documents left.
#[test]
fn a_failing_backup_stops_serve_without_converting() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    single_file_store(root.path()).unwrap();
    // A file where the backups directory should be.
    std::fs::write(root.path().join("state/backups"), "in the way").unwrap();
    cmd(root.path())
        .env("JOEDOCS__SERVER__BIND", free_address().unwrap())
        .arg("serve")
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .failure()
        .stdout(predicate::str::contains("http://").not())
        .stderr(predicate::str::contains(
            "cannot back the store up before converting single-file documents to multi-file, \
             so nothing was converted",
        ))
        .stderr(predicate::str::contains("state/backups"));
    assert!(vault(root.path()).join("joedocs/home/One.md").exists());
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Single-file documents (every document is multi-file since 0.7.0; \
             run `joedocs document convert --all`, after renaming any whose folder name is taken):\n  JD-1 joedocs/home/One.md\n  JD-2 joedocs/home/Two.md\n",
        ));
}

/// The store with the key check off, so a test can write keys the list
/// refuses.
fn unchecked_store(root: &Path) -> Result<joedocs::store::Store, joedocs::store::Error> {
    use std::sync::Arc;
    let paths = joedocs::store::Paths {
        home: vault(root),
        state_dir: root.join("state"),
    };
    let git = joedocs::history::GitCli::new(paths.git_dir(), &paths.home);
    let mut config = joedocs::Config::default();
    config.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off;
    joedocs::store::Store::open(
        paths,
        joedocs::store::Settings::from_config(&config),
        Box::new(git),
        Arc::new(joedocs::clock::FixedClock::at(1_793_000_000)),
    )
}

/// JD-128 REQ-08: `front-matter check` prints each key problem and what
/// `--fix` would do, exiting 1; `--fix` makes those changes, prints each
/// document's new revision and what it left; afterwards only that is left.
#[test]
fn front_matter_check_reports_and_fix_fixes_key_problems() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    for (name, key) in [("joedocs", "JD"), ("infra", "IN")] {
        cmd(root.path())
            .args(["project", "add", name, "--key", key])
            .assert()
            .success();
    }
    cmd(root.path())
        .args(["front-matter", "check"])
        .assert()
        .success()
        .stdout("No front matter key problems.\n");
    let mut store = unchecked_store(root.path()).unwrap();
    for (project, title, front_matter) in [
        ("joedocs", "One", serde_json::json!({"legacy": "a"})),
        (
            "joedocs",
            "Two",
            serde_json::json!({"legacy": "b", "x_legacy": "c"}),
        ),
        ("infra", "Three", serde_json::json!({"colour": "red"})),
    ] {
        store
            .create(
                &joedocs::store::Actor::new("laptop", "test"),
                joedocs::store::NewDocument {
                    project: project.into(),
                    doc_type: Some("notes".into()),
                    title: title.into(),
                    content: "Body\n".into(),
                    front_matter: serde_json::from_value(front_matter).unwrap(),
                    multifile: true,
                    ..joedocs::store::NewDocument::default()
                },
            )
            .unwrap();
    }
    drop(store);
    let not_key = "is not a front matter key for a notes document; list_front_matter_keys lists them, and your own keys start with \"x_\"";
    let dry_run = format!(
        "Project infra:\n  IN-1: \"colour\" {not_key}\n    --fix renames colour to x_colour\n\
         Project joedocs:\n  JD-1: \"legacy\" {not_key}\n    --fix renames legacy to x_legacy\n  \
         JD-2: \"legacy\" {not_key}\n    --fix skips it: x_legacy is already set; rename or remove one by hand\n\
         3 problems: 2 to fix, 1 skipped, 0 to add by hand. Run the same command again with `--fix` to fix them.\n"
    );
    cmd(root.path())
        .args(["front-matter", "check"])
        .assert()
        .code(1)
        .stdout(dry_run);
    cmd(root.path())
        .args(["front-matter", "check", "-p", "infra"])
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with("Project infra:\n"))
        .stdout(predicate::str::contains("Project joedocs").not());
    cmd(root.path())
        .args(["front-matter", "check", "-p", "nope"])
        .assert()
        .code(65);
    cmd(root.path())
        .args(["front-matter", "check", "--fix"])
        .assert()
        .code(1)
        .stdout(format!(
            "Fixed front matter keys in project infra:\n  IN-1 revision 2\n\
             Fixed front matter keys in project joedocs:\n  JD-1 revision 2\n\
             Not fixed:\n  JD-2: \"legacy\" {not_key} (x_legacy is already set; rename or remove one by hand)\n"
        ));
    cmd(root.path())
        .args(["front-matter", "check"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("1 problem: 0 to fix, 1 skipped"));
    let note =
        std::fs::read_to_string(vault(root.path()).join("joedocs/notes/One/One.md")).unwrap();
    assert!(note.contains("x_legacy: a\n"), "{note}");
}

/// JD-128 AMD01-REQ-07 and REQ-08: the command reports a required key the
/// fix renames away, and skips an `x_` name too long to be a key, with the
/// reason; `--fix` lists both as not fixed and exits 1.
#[test]
fn front_matter_check_reports_keys_the_fix_cannot_leave_right() {
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let long = "k".repeat(64);
    let mut store = unchecked_store(root.path()).unwrap();
    store
        .create(
            &joedocs::store::Actor::new("laptop", "test"),
            joedocs::store::NewDocument {
                project: "joedocs".into(),
                doc_type: Some("issues".into()),
                title: "Huge".into(),
                content: "Body\n".into(),
                front_matter: serde_json::from_value(serde_json::json!({
                    "kind": "bug", "severity": "huge", "repository": "o/r",
                    "found_in": "0.7.0", "reported_by": "user", long.clone(): 1
                }))
                .unwrap(),
                multifile: true,
                ..joedocs::store::NewDocument::default()
            },
        )
        .unwrap();
    drop(store);
    let too_long = format!(
        "x_{long} would not be a key name (up to 64 letters, digits, '_' or '-'); rename it by hand"
    );
    cmd(root.path())
        .args(["front-matter", "check"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "    --fix renames severity to x_severity\n  JD-1: \"severity\" is required for an issues document\n    --fix leaves it: add the key by hand\n",
        ))
        .stdout(predicate::str::contains(format!("    --fix skips it: {too_long}\n")))
        .stdout(predicate::str::contains(
            "3 problems: 1 to fix, 1 skipped, 1 to add by hand.",
        ));
    cmd(root.path())
        .args(["front-matter", "check", "--fix"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "Fixed front matter keys in project joedocs:\n  JD-1 revision 2\nNot fixed:\n",
        ))
        .stdout(predicate::str::contains(
            "  JD-1: \"severity\" is required for an issues document (add the key by hand)\n",
        ))
        .stdout(predicate::str::contains(format!("({too_long})\n")));
}

/// JD-128 AMD01-REQ-10 and REQ-06: a committed server key file left out of
/// the key list is reported for each project it covers and blocks `--fix`
/// there, writing nothing; the closing hint names the same command, with
/// `--fix`, whatever its scope.
#[test]
fn front_matter_check_reports_a_left_out_key_file_and_keeps_its_scope() {
    use joedocs::history::History as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    for (name, key) in [("joedocs", "JD"), ("infra", "IN")] {
        cmd(root.path())
            .args(["project", "add", name, "--key", key])
            .assert()
            .success();
    }
    let mut store = unchecked_store(root.path()).unwrap();
    store
        .create(
            &joedocs::store::Actor::new("laptop", "test"),
            joedocs::store::NewDocument {
                project: "infra".into(),
                doc_type: Some("notes".into()),
                title: "Team".into(),
                content: "Body\n".into(),
                front_matter: serde_json::from_value(serde_json::json!({"owner_team": "ops"}))
                    .unwrap(),
                multifile: true,
                ..joedocs::store::NewDocument::default()
            },
        )
        .unwrap();
    // As an older release could have committed it: it lists the server
    // key `status_changed`, so it no longer merges.
    std::fs::write(
        vault(root.path()).join(".joedocs.toml"),
        "version = 1\n[keys.owner_team]\ndescription = \"The team\"\n\
         [keys.status_changed]\ndescription = \"When\"\n",
    )
    .unwrap();
    let git =
        joedocs::history::GitCli::new(root.path().join("state/history.git"), vault(root.path()));
    git.commit(&joedocs::history::Commit {
        paths: vec![".joedocs.toml".into()],
        author: "admin".into(),
        at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
        message: "Update .joedocs.toml\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n".into(),
    })
    .unwrap();
    store.reindex().unwrap();
    drop(store);
    let left_out = ".joedocs.toml: left out of the key list: ";
    cmd(root.path())
        .args(["front-matter", "check", "-p", "infra"])
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with(format!("Project infra:\n  {left_out}")))
        .stdout(predicate::str::contains(
            "\n    --fix leaves this project unchanged until the key file merges again; fix or rewrite it first\n",
        ))
        .stdout(predicate::str::contains("IN-1").not())
        .stdout(predicate::str::ends_with(
            "1 problem: 0 to fix, 0 skipped, 0 to add by hand, 1 key file left out. \
             Run the same command again with `--fix` to fix them.\n",
        ));
    cmd(root.path())
        .args(["front-matter", "check"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("Project joedocs:\n"))
        .stdout(predicate::str::ends_with(
            "2 problems: 0 to fix, 0 skipped, 0 to add by hand, 2 key files left out. \
             Run the same command again with `--fix` to fix them.\n",
        ));
    let text =
        std::fs::read_to_string(vault(root.path()).join("infra/notes/Team/Team.md")).unwrap();
    cmd(root.path())
        .args(["front-matter", "check", "--fix", "-p", "infra"])
        .assert()
        .code(1)
        .stdout(predicate::str::starts_with(format!(
            "Not fixed:\n  project infra: {left_out}"
        )))
        .stdout(predicate::str::ends_with(
            " (nothing in the project was changed; fix the key file first)\n",
        ));
    assert_eq!(
        std::fs::read_to_string(vault(root.path()).join("infra/notes/Team/Team.md")).unwrap(),
        text
    );
}

/// JD-137 STEP-10: `joedocs comment remove` and `restore`, an
/// administrator's, with exit 65 for the data errors of D-06 and D-07.
#[test]
fn comments_are_removed_and_restored_by_an_administrator() {
    use joedocs::store::{Actor, NewComment, NewDocument};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test").with_key("k1");
    for title in ["Plan", "Old"] {
        store
            .create(
                &actor,
                NewDocument {
                    project: "joedocs".into(),
                    title: title.into(),
                    content: "x".into(),
                    multifile: true,
                    ..NewDocument::default()
                },
            )
            .unwrap();
    }
    for document_id in ["JD-1", "JD-2"] {
        store
            .add_comment(
                &actor,
                &NewComment {
                    document_id,
                    content: "Buy now!",
                    reply_to: None,
                },
            )
            .unwrap();
    }
    store.archive(&actor, "JD-2", "superseded").unwrap();
    drop(store);
    let file = vault(root.path()).join("joedocs/home/Plan/~comments/1.md");
    let before = std::fs::read(&file).unwrap();

    cmd(root.path())
        .args(["comment", "remove", "JD-1-1"])
        .assert()
        .code(2);
    cmd(root.path())
        .args(["comment", "remove", "JD-1-1", "--reason", "spam"])
        .assert()
        .success()
        .stdout("Removed comment JD-1-1 of JD-1: spam\n");
    assert!(!file.exists());
    for (args, message) in [
        (
            &["comment", "remove", "JD-1-1", "--reason", "spam"][..],
            "comment JD-1-1 is removed",
        ),
        (
            &["comment", "remove", "JD-1-9", "--reason", "x"],
            "does not exist",
        ),
        (
            &["comment", "remove", "JD-1", "--reason", "x"],
            "comment_id",
        ),
        (&["comment", "remove", "JD-2-1", "--reason", "x"], "JD-2"),
        (&["comment", "restore", "JD-2-1"], "JD-2"),
    ] {
        cmd(root.path())
            .args(args)
            .assert()
            .code(65)
            .stderr(predicate::str::contains(message));
    }
    cmd(root.path())
        .args(["comment", "restore", "JD-1-1"])
        .assert()
        .success()
        .stdout("Restored comment JD-1-1 of JD-1\n");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    cmd(root.path())
        .args(["comment", "restore", "JD-1-1"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("is not removed"));
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout("No problems found.\n");
}

/// JD-137 AMD01-05 (JD-139 MED-05): `front-matter check` reports a file
/// pattern starting with `~` in a committed key file, while the rest of
/// that file stays in force; `--fix` leaves it, and `front-matter put` of
/// the same text is refused.
#[test]
fn front_matter_check_reports_a_reserved_pattern() {
    use joedocs::history::History as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "infra", "--key", "IN"])
        .assert()
        .success();
    let text =
        "version = 1\n[types.specs.files.\"~drafts/*\".keys.draft_of]\ndescription = \"A draft\"\n";
    let path = vault(root.path()).join("infra/.joedocs.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    let git =
        joedocs::history::GitCli::new(root.path().join("state/history.git"), vault(root.path()));
    git.commit(&joedocs::history::Commit {
        paths: vec!["infra/.joedocs.toml".into()],
        author: "admin".into(),
        at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
        message: "Update infra/.joedocs.toml\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n".into(),
    })
    .unwrap();
    unchecked_store(root.path()).unwrap().reindex().unwrap();
    let note = "infra/.joedocs.toml: file pattern types.specs.files.\"~drafts/*\" left out of the key list: \
                names starting with `~` are reserved for JoeDocs; remove it from the key file";
    cmd(root.path())
        .args(["front-matter", "check", "-p", "infra"])
        .assert()
        .code(1)
        .stdout(format!(
            "Project infra:\n  {note}\n    --fix does not change key files; remove the pattern from the key file (front-matter put)\n\
             1 problem: 0 to fix, 0 skipped, 0 to add by hand, 1 reserved file pattern to remove by hand. \
             Run the same command again with `--fix` to fix them.\n"
        ));
    cmd(root.path())
        .args(["front-matter", "check", "-p", "infra", "--fix"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "Not fixed:\n  project infra: {note} (remove it by hand)\n"
        )));
    let file = root.path().join("keys.toml");
    std::fs::write(&file, text).unwrap();
    cmd(root.path())
        .args([
            "front-matter",
            "put",
            "-p",
            "infra",
            "--expected-revision",
            "1",
        ])
        .arg(&file)
        .assert()
        .failure()
        .stderr(predicate::str::contains("reserved for JoeDocs"));
}

/// JD-137 AMD02-03 (AMD02-REQ-03): `joedocs check` lists a file pattern
/// starting with `~` in a committed key file under its key files, with how
/// to remove it, and exits 1.
#[test]
fn check_reports_a_reserved_key_file_pattern() {
    use joedocs::history::History as _;
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "infra", "--key", "IN"])
        .assert()
        .success();
    let path = vault(root.path()).join("infra/.joedocs.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "version = 1\n[types.specs.files.\"~drafts/*\".keys.draft_of]\ndescription = \"A draft\"\n",
    )
    .unwrap();
    joedocs::history::GitCli::new(root.path().join("state/history.git"), vault(root.path()))
        .commit(&joedocs::history::Commit {
            paths: vec!["infra/.joedocs.toml".into()],
            author: "admin".into(),
            at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
            message: "Update infra/.joedocs.toml\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n"
                .into(),
        })
        .unwrap();
    unchecked_store(root.path()).unwrap().reindex().unwrap();
    cmd(root.path())
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "left out of the key list:\n  infra/.joedocs.toml: file pattern types.specs.files.\"~drafts/*\" \
             left out of the key list: names starting with `~` are reserved for JoeDocs; remove it from the key file\n",
        ))
        .stdout(predicate::str::contains(
            "To remove a file pattern with a part starting with `~`, write its key file again without it",
        ));
}

/// JD-137 AMD01-06 (JD-139 LOW-01): a file the index does not know at a
/// removed comment's path makes `comment restore` exit `70`, as other
/// integrity faults do, and leaves the file's bytes as they are.
#[test]
fn restoring_a_comment_onto_an_unknown_file_exits_70() {
    use joedocs::store::{Actor, NewComment, NewDocument};
    let root = TempDir::new().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let mut store = library_store(root.path()).unwrap();
    let actor = Actor::new("laptop", "test").with_key("k1");
    store
        .create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Plan".into(),
                content: "x".into(),
                multifile: true,
                ..NewDocument::default()
            },
        )
        .unwrap();
    store
        .add_comment(
            &actor,
            &NewComment {
                document_id: "JD-1",
                content: "Buy now!",
                reply_to: None,
            },
        )
        .unwrap();
    store
        .remove_comment(&Actor::new("admin", "cli"), "JD-1-1", "spam")
        .unwrap();
    drop(store);
    let file = vault(root.path()).join("joedocs/home/Plan/~comments/1.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "Someone else's file\n").unwrap();
    cmd(root.path())
        .args(["comment", "restore", "JD-1-1"])
        .assert()
        .code(70);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"Someone else's file\n".to_vec()
    );
}

/// JD-141 D-11: `check` warns about vault paths the group or others may
/// write, listing ten and the count, as problems (exit 1).
#[cfg(unix)]
#[test]
fn check_warns_about_vault_paths_others_may_write() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    cmd(root.path()).arg("init").assert().success();
    cmd(root.path())
        .args(["project", "add", "joedocs", "--key", "JD"])
        .assert()
        .success();
    let home = vault(root.path());
    // As created, with the umask the tests run under, nothing is open.
    let open = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    open(&home, 0o755);
    cmd(root.path())
        .arg("check")
        .assert()
        .success()
        .stdout(predicate::str::contains("No problems found."));

    std::fs::create_dir_all(home.join("joedocs")).unwrap();
    open(&home.join("joedocs"), 0o775);
    let shared = home.join("joedocs/shared");
    std::fs::create_dir(&shared).unwrap();
    open(&shared, 0o777);
    for n in 0..11 {
        let file = shared.join(format!("n{n:02}.md"));
        std::fs::write(&file, "x").unwrap();
        open(&file, 0o664);
    }
    let out = cmd(root.path()).arg("check").assert().code(1);
    let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
    assert!(
        stdout.contains(
            "Vault paths the group or other users may write (13): JoeDocs refuses to write over a change made by hand"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("  joedocs\n  joedocs/shared\n  joedocs/shared/n00.md\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  joedocs/shared/n07.md\n  and 3 more\n"),
        "{stdout}"
    );
    let warning = stdout
        .split_once("may write (13)")
        .map_or("", |(_, rest)| rest);
    assert!(!warning.contains("n08.md"), "{warning}");
    assert!(stdout.contains("chmod -R go-w '"), "{stdout}");
    // The 11 files are unknown to the index too: 13 + 11 problems.
    out.stderr("error: check found 24 problems\n");
}
