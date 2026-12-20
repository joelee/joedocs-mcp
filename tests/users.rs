//! End-to-end tests of `joedocs user ...` on the server, run through the
//! compiled binary against a temporary vault and real git (JD-37 STEP-06).

use std::path::Path;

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

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn initialised() -> TestResult<TempDir> {
    let root = TempDir::new()?;
    cmd(root.path()).arg("init").assert().success();
    Ok(root)
}

fn stdout(root: &Path, args: &[&str]) -> TestResult<String> {
    let out = cmd(root).args(args).assert().success().get_output().clone();
    Ok(String::from_utf8(out.stdout)?)
}

/// The last line of `text`: where a one-time password is printed.
fn last_line(text: &str) -> &str {
    text.lines().last().unwrap_or_default()
}

fn list_row(root: &Path, name: &str) -> TestResult<String> {
    Ok(stdout(root, &["user", "list"])?
        .lines()
        .find(|l| l.starts_with(&format!("{name} ")))
        .unwrap_or_default()
        .to_owned())
}

#[test]
fn users_are_created_with_a_one_time_password_alone_on_the_last_line() {
    let root = initialised().unwrap();
    let out = stdout(root.path(), &["user", "create", "alice"]).unwrap();
    assert!(out.starts_with("Created user alice.\n"), "{out}");
    assert!(out.contains("72 hours"), "{out}");
    let password = last_line(&out);
    assert_eq!(password.len(), 23, "{password}");
    assert!(
        password
            .chars()
            .all(|c| c == '-' || c.is_ascii_uppercase() || c.is_ascii_digit()),
        "{password}"
    );
    let second = stdout(root.path(), &["user", "create", "bob"]).unwrap();
    assert_ne!(last_line(&second), password);
    let row = list_row(root.path(), "alice").unwrap();
    assert!(row.contains("setup-pending until"), "{row}");
    assert!(
        !stdout(root.path(), &["user", "list"])
            .unwrap()
            .contains(password)
    );
}

#[test]
fn bad_and_taken_names_are_refused() {
    let root = initialised().unwrap();
    cmd(root.path())
        .args(["user", "create", "Alice"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("lower-case"));
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    cmd(root.path())
        .args(["user", "create", "alice"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("already exists"));
    cmd(root.path())
        .args(["user", "disable", "nobody"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("user nobody"));
}

#[test]
fn users_are_listed_with_their_state_and_never_a_secret() {
    let root = initialised().unwrap();
    assert_eq!(
        stdout(root.path(), &["user", "list"]).unwrap(),
        "No users.\n"
    );
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    let list = stdout(root.path(), &["user", "list"]).unwrap();
    let header = list.lines().next().unwrap();
    for column in ["NAME", "STATE", "TOTP", "LAST LOGIN", "DEVICES", "CREATED"] {
        assert!(header.contains(column), "{header}");
    }
    let row = list_row(root.path(), "alice").unwrap();
    assert!(row.contains(" - "), "no authenticator yet: {row}");
    assert!(row.contains("never"), "{row}");
    assert!(!list.contains("argon2"), "{list}");
}

#[test]
fn disable_enable_and_unlock_change_the_state() {
    let root = initialised().unwrap();
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    let out = stdout(root.path(), &["user", "disable", "alice"]).unwrap();
    assert!(out.contains("Disabled user alice"), "{out}");
    assert!(list_row(root.path(), "alice").unwrap().contains("disabled"));
    let out = stdout(root.path(), &["user", "enable", "alice"]).unwrap();
    assert!(out.contains("Enabled user alice"), "{out}");
    assert!(!list_row(root.path(), "alice").unwrap().contains("disabled"));
    let out = stdout(root.path(), &["user", "unlock", "alice"]).unwrap();
    assert!(out.contains("alice"), "{out}");
}

#[test]
fn resets_print_a_new_one_time_password() {
    let root = initialised().unwrap();
    let first = stdout(root.path(), &["user", "create", "alice"]).unwrap();
    let out = stdout(root.path(), &["user", "reset-password", "alice"]).unwrap();
    assert!(out.contains("alice"), "{out}");
    let reset = last_line(&out);
    assert_eq!(reset.len(), 23);
    assert_ne!(reset, last_line(&first));
    let out = stdout(root.path(), &["user", "reset-totp", "alice"]).unwrap();
    assert!(out.contains("authenticator"), "{out}");
    assert_eq!(last_line(&out).len(), 23);
    assert!(
        list_row(root.path(), "alice")
            .unwrap()
            .contains("setup-pending")
    );
}

#[test]
fn removed_users_keep_their_name_taken() {
    let root = initialised().unwrap();
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    let out = stdout(root.path(), &["user", "remove", "alice"]).unwrap();
    assert!(out.contains("Removed user alice"), "{out}");
    assert!(list_row(root.path(), "alice").unwrap().contains("removed"));
    cmd(root.path())
        .args(["user", "create", "alice"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("already exists"));
    cmd(root.path())
        .args(["user", "enable", "alice"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("removed"));
}

// --- JD-148 STEP-06: roles on the command line --------------------------------

#[test]
fn users_get_a_global_role_admin_unless_named_and_it_is_listed_last() {
    let root = initialised().unwrap();
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    stdout(root.path(), &["user", "create", "bob", "--role", "reader"]).unwrap();
    let list = stdout(root.path(), &["user", "list"]).unwrap();
    let header = list.lines().next().unwrap_or_default();
    // ROLE comes after the earlier columns; EMAIL follows it (AMD01-D-07).
    assert_eq!(
        header.split_whitespace().rev().take(2).collect::<Vec<_>>(),
        ["EMAIL", "ROLE"],
        "{header}"
    );
    assert_eq!(
        list_row(root.path(), "alice")
            .unwrap()
            .split_whitespace()
            .rev()
            .nth(1),
        Some("admin")
    );
    assert_eq!(
        list_row(root.path(), "bob")
            .unwrap()
            .split_whitespace()
            .rev()
            .nth(1),
        Some("reader")
    );
    let out = stdout(root.path(), &["user", "role", "bob", "writer"]).unwrap();
    assert_eq!(out, "Set the global role of bob to writer.\n");
    assert_eq!(
        list_row(root.path(), "bob")
            .unwrap()
            .split_whitespace()
            .rev()
            .nth(1),
        Some("writer")
    );
    cmd(root.path())
        .args(["user", "create", "carl", "--role", "boss"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("not a global role"));
}

#[test]
fn project_roles_are_listed_set_and_cleared() {
    let root = initialised().unwrap();
    stdout(root.path(), &["project", "add", "joedocs", "--key", "JD"]).unwrap();
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    stdout(root.path(), &["user", "create", "rita", "--role", "reader"]).unwrap();
    let out = stdout(
        root.path(),
        &["project", "role", "joedocs", "rita", "writer"],
    )
    .unwrap();
    assert_eq!(out, "Set the role of rita on joedocs to writer.\n");
    let roles = stdout(root.path(), &["project", "roles", "joedocs"]).unwrap();
    assert!(roles.starts_with("USER"), "{roles}");
    let rita = roles
        .lines()
        .find(|l| l.starts_with("rita"))
        .unwrap_or_default();
    assert!(
        rita.split_whitespace().collect::<Vec<_>>() == ["rita", "writer", "reader", "writer"],
        "{roles}"
    );
    assert!(
        !roles.contains("alice"),
        "a global admin is not listed: {roles}"
    );
    let out = stdout(
        root.path(),
        &["project", "role", "joedocs", "rita", "--clear"],
    )
    .unwrap();
    assert_eq!(
        out,
        "Cleared the role of rita on joedocs; their global role (reader) applies.\n"
    );
    cmd(root.path())
        .args(["project", "role", "joedocs", "alice", "reader"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("global admin"));
    cmd(root.path())
        .args(["project", "role", "joedocs", "rita"])
        .assert()
        .code(2);
}

/// The commands on the server are not a person, so the self-change rule
/// of the web interface and the admin API does not apply to them: they
/// still set any user's global and project role, disable them and reset
/// their authenticator (JD-148 AMD02-D-03).
#[test]
fn the_local_commands_still_change_any_users_roles_state_and_authenticator() {
    let root = initialised().unwrap();
    stdout(root.path(), &["project", "add", "joedocs", "--key", "JD"]).unwrap();
    stdout(root.path(), &["user", "create", "alice"]).unwrap();
    stdout(root.path(), &["user", "create", "bob"]).unwrap();
    for (args, said) in [
        (
            &["user", "role", "alice", "writer"][..],
            "Set the global role of alice to writer.",
        ),
        (
            &["project", "role", "joedocs", "alice", "admin"][..],
            "Set the role of alice on joedocs to admin.",
        ),
        (&["user", "reset-totp", "alice"][..], "authenticator"),
        (&["user", "disable", "alice"][..], "Disabled user alice"),
    ] {
        let out = stdout(root.path(), args).unwrap();
        assert!(out.contains(said), "{args:?}: {out}");
    }
    assert!(list_row(root.path(), "alice").unwrap().contains("disabled"));
}

#[test]
fn a_projects_keys_are_listed_and_the_others_named() {
    let root = initialised().unwrap();
    stdout(root.path(), &["project", "add", "joedocs", "--key", "JD"]).unwrap();
    stdout(
        root.path(),
        &["key", "create", "ci", "--grant", "joedocs:write"],
    )
    .unwrap();
    stdout(root.path(), &["key", "create", "spare"]).unwrap();
    let keys = stdout(root.path(), &["project", "keys", "joedocs"]).unwrap();
    assert_eq!(
        keys.lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        [vec!["KEY", "PERMISSION"], vec!["ci", "write"]],
        "{keys}"
    );
    let available = stdout(root.path(), &["project", "keys", "joedocs", "--available"]).unwrap();
    assert_eq!(available, "spare\n");
}

// --- JD-148 amendment 01: a user's email ------------------------------------

#[test]
fn a_users_email_is_set_listed_last_and_cleared() {
    let root = initialised().unwrap();
    stdout(root.path(), &["user", "create", "bob", "--role", "reader"]).unwrap();
    let header = stdout(root.path(), &["user", "list"]).unwrap();
    let header = header.lines().next().unwrap_or_default().to_owned();
    assert_eq!(
        header.split_whitespace().rev().take(2).collect::<Vec<_>>(),
        ["EMAIL", "ROLE"],
        "{header}"
    );
    let row = list_row(root.path(), "bob").unwrap();
    assert_eq!(
        row.split_whitespace().rev().take(2).collect::<Vec<_>>(),
        ["-", "reader"],
        "{row}"
    );
    let out = stdout(root.path(), &["user", "email", "bob", " bob@example.com "]).unwrap();
    assert_eq!(out, "Set the email of bob to bob@example.com.\n");
    let row = list_row(root.path(), "bob").unwrap();
    assert_eq!(
        row.split_whitespace().rev().take(2).collect::<Vec<_>>(),
        ["bob@example.com", "reader"],
        "{row}"
    );
    cmd(root.path())
        .args(["user", "email", "bob", "bob.example.com"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("email"));
    let out = stdout(root.path(), &["user", "email", "bob", "--clear"]).unwrap();
    assert_eq!(out, "Cleared the email of bob.\n");
    assert!(
        list_row(root.path(), "bob")
            .unwrap()
            .trim_end()
            .ends_with('-')
    );
    // One of EMAIL and --clear, never both nor neither.
    for args in [
        &["user", "email", "bob"][..],
        &["user", "email", "bob", "a@example.com", "--clear"][..],
    ] {
        cmd(root.path()).args(args).assert().code(2);
    }
    cmd(root.path())
        .args(["user", "email", "nobody", "a@example.com"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("nobody"));
}
