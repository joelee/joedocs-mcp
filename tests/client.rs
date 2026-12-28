//! `joedocs` as a client of the remote admin API: `--server`/`client.server`,
//! `login`, `logout`, the session file, re-login prompts and remote
//! commands, against an in-process server on a loopback port.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assert_cmd::Command;
use joedocs::Config;
use joedocs::clock::{Clock as _, FixedClock};
use joedocs::history::GitCli;
use joedocs::mcp::{AdminOptions, ServerOptions, Shared, serve};
use joedocs::store::{Paths, Settings, Store};
use predicates::prelude::*;
use secrecy::ExposeSecret as _;
use tempfile::TempDir;

/// Fills a store: project `joedocs`, JD-1 at revision 2, JD-2 archived,
/// JD-3 a multi-file `notes` document with the file `notes/a b&c` (which
/// has `x_owner`), and an
/// API key `laptop`.
fn seed(store: &mut Store) -> Result<(), Box<dyn std::error::Error>> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let actor = Actor::new("laptop", "test");
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    for title in ["Plan", "Old"] {
        store.create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: title.into(),
                content: "first\n".into(),
                ..NewDocument::default()
            },
        )?;
    }
    store.append(&actor, "JD-1", "second\n", Some(1), None)?;
    store.archive(&actor, "JD-2", "done")?;
    store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            title: "Book".into(),
            doc_type: Some("notes".into()),
            content: "contents of ((JD-3/notes/a b&c))\n".into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &actor,
        &NewFile {
            document_id: "JD-3".into(),
            file: "notes/a b&c".into(),
            content: "one\n".into(),
            front_matter: [("x_owner".to_owned(), serde_json::json!("jo"))]
                .into_iter()
                .collect(),
            ..NewFile::default()
        },
    )?;
    store.add_comment(
        &actor.clone().with_key("k1"),
        &joedocs::store::NewComment {
            document_id: "JD-3",
            content: "A comment.\n",
            reply_to: None,
        },
    )?;
    store.create_key(
        "laptop",
        &["joedocs:write".parse()?],
        &joedocs::auth::OsRandom,
    )?;
    Ok(())
}

/// A server on its own thread and runtime, so the client (which runs its
/// own runtime) can be called from the test thread.
struct Server {
    root: TempDir,
    url: String,
    clock: Arc<FixedClock>,
    token: String,
    secret: Vec<u8>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let root = TempDir::new()?;
        let paths = Paths {
            home: root.path().join("vault"),
            state_dir: root.path().join("state"),
        };
        let git = GitCli::new(paths.git_dir(), &paths.home);
        Store::init(&paths, &git)?;
        let clock = Arc::new(FixedClock::at(1_793_000_000));
        let mut store = Store::open(
            paths,
            Settings::from_config(&Config::default()),
            Box::new(git),
            Arc::clone(&clock) as Arc<dyn joedocs::clock::Clock>,
        )?;
        seed(&mut store)?;
        let created = store.create_admin_token("laptop", &joedocs::auth::OsRandom)?;
        let secret = joedocs::totp::base32_decode(created.totp_secret.expose_secret())
            .ok_or("bad base32")?;
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}", listener.local_addr()?);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Runtime::new() else {
                return;
            };
            runtime.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    return;
                };
                let mut options = ServerOptions::from_config(&Config::default());
                options.admin = Some(AdminOptions {
                    session_hours: 8,
                    config_file: None,
                });
                let _ = serve(listener, Shared::new(store), &options, async {
                    stopped.await.ok();
                })
                .await;
            });
        });
        Ok(Self {
            root,
            url,
            clock,
            token: created.token.expose_secret().to_owned(),
            secret,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    fn code(&self) -> String {
        let step = joedocs::totp::step_at(self.clock.now().as_second());
        joedocs::totp::code(&self.secret, step)
    }

    fn state_home(&self) -> PathBuf {
        self.root.path().join("client-state")
    }

    /// The binary as a client of this server, with the admin token set.
    fn cmd(&self) -> Command {
        let mut cmd = self.bare();
        cmd.args(["--server", &self.url]);
        cmd
    }

    /// The binary with the client environment but no `--server`.
    fn bare(&self) -> Command {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!();
        cmd.env_clear()
            .env("HOME", self.root.path())
            .env("XDG_STATE_HOME", self.state_home())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("JOEDOCS_ADMIN_TOKEN", &self.token)
            .current_dir(self.root.path());
        if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
            cmd.env("LLVM_PROFILE_FILE", profile);
        }
        cmd
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.send(()).ok();
        }
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).map_or(0, |m| m.permissions().mode() & 0o777)
}

#[test]
fn login_status_and_logout_through_the_binary() {
    let server = Server::start().unwrap();
    server
        .cmd()
        .args(["login", "--code", &server.code()])
        .assert()
        .success()
        .stdout(predicate::str::contains("Logged in to"));
    let file = server.state_home().join("joedocs/sessions.toml");
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&server.state_home().join("joedocs")), 0o700);
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(
        saved.contains(&server.url) && saved.contains("jds_"),
        "{saved}"
    );

    server
        .cmd()
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("Projects"))
        .stdout(predicate::str::contains("joedocs"))
        .stdout(predicate::str::contains(format!("server: {}", server.url)))
        .stdout(predicate::str::contains("session expires: "));

    server.cmd().arg("logout").assert().success();
    assert!(
        !std::fs::read_to_string(&file)
            .unwrap()
            .contains(&server.url)
    );
    server
        .cmd()
        .arg("status")
        .assert()
        .code(77)
        .stderr(predicate::str::contains("joedocs login"));
}

#[test]
fn login_failures_exit_77_and_an_unreachable_server_69() {
    let server = Server::start().unwrap();
    server
        .cmd()
        .env_remove("JOEDOCS_ADMIN_TOKEN")
        .args(["login", "--code", &server.code()])
        .assert()
        .code(77)
        .stderr(predicate::str::contains("export JOEDOCS_ADMIN_TOKEN"));
    server
        .cmd()
        .args(["login", "--code", "000000"])
        .assert()
        .code(77)
        .stderr(predicate::str::contains("not valid"));
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    server
        .bare()
        .args([
            "--server",
            &format!("http://127.0.0.1:{port}"),
            "login",
            "--code",
            "123456",
        ])
        .assert()
        .code(69)
        .stderr(predicate::str::contains("cannot reach"));
}

#[test]
fn client_server_must_be_https_or_loopback_http() {
    let server = Server::start().unwrap();
    for bad in [
        "http://example.com",
        "ftp://x",
        "https://",
        "https://host/path",
    ] {
        server
            .bare()
            .args(["--server", bad, "status"])
            .assert()
            .code(78)
            .stderr(predicate::str::contains("client.server"));
    }
    // Accepted, then fails to connect or authenticate, but not as config.
    server
        .bare()
        .args(["--server", "https://127.0.0.1:9", "status"])
        .assert()
        .code(predicate::ne(78));
}

/// A terminal that answers with scripted codes and counts the questions.
struct Scripted {
    interactive: bool,
    codes: std::cell::RefCell<Vec<String>>,
    asked: std::cell::Cell<usize>,
}

impl Scripted {
    fn new(interactive: bool, codes: &[String]) -> Self {
        Self {
            interactive,
            codes: std::cell::RefCell::new(codes.iter().rev().cloned().collect()),
            asked: std::cell::Cell::new(0),
        }
    }
}

impl joedocs::client::Prompt for Scripted {
    fn interactive(&self) -> bool {
        self.interactive
    }
    fn ask(&self, _message: &str) -> std::io::Result<String> {
        self.asked.set(self.asked.get() + 1);
        Ok(self.codes.borrow_mut().pop().unwrap_or_default())
    }
}

impl Server {
    /// Runs `args` through the library with `prompt`, as the binary would.
    fn run(&self, prompt: &Scripted, args: &[&str]) -> Result<String, joedocs::Error> {
        use clap::Parser as _;
        let env = joedocs::env::MapEnv::new()
            .with("HOME", self.root.path().to_str().unwrap_or_default())
            .with(
                "XDG_STATE_HOME",
                self.state_home().to_str().unwrap_or_default(),
            )
            .with("JOEDOCS_ADMIN_TOKEN", self.token.clone());
        let fs = joedocs::fs::MemFs::new();
        let ctx = joedocs::Context {
            app: joedocs::AppId::current(),
            env: &env,
            fs: &fs,
            clock: Arc::new(joedocs::clock::SystemClock),
            random: &joedocs::auth::OsRandom,
            services: &joedocs::systemd::Systemctl,
            prompt,
        };
        let mut full = vec!["joedocs", "--server", self.url.as_str()];
        full.extend_from_slice(args);
        let cli = joedocs::Cli::try_parse_from(full)
            .map_err(|e| joedocs::Error::Output(std::io::Error::other(e.to_string())))?;
        let loaded = joedocs::load(&cli, &ctx)?;
        let mut out = Vec::new();
        joedocs::execute(&cli, &loaded, &ctx, &mut out)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[test]
fn an_expired_session_prompts_for_a_code_and_retries_once() {
    let server = Server::start().unwrap();
    let quiet = Scripted::new(true, &[]);
    server
        .run(&quiet, &["login", "--code", &server.code()])
        .unwrap();
    assert_eq!(quiet.asked.get(), 0);

    server.clock.advance(8 * 3600);
    let terminal = Scripted::new(true, &[server.code()]);
    let text = server.run(&terminal, &["status"]).unwrap();
    assert!(text.contains("Projects"), "{text}");
    assert_eq!(terminal.asked.get(), 1);
    let saved = std::fs::read_to_string(server.state_home().join("joedocs/sessions.toml")).unwrap();
    // A working session again, without another prompt.
    let again = Scripted::new(true, &[]);
    server.run(&again, &["status"]).unwrap();
    assert_eq!(again.asked.get(), 0);
    assert!(saved.contains("jds_"));
}

#[test]
fn a_wrong_code_prompts_again_up_to_three_times() {
    let server = Server::start().unwrap();
    let terminal = Scripted::new(true, &["000000".into(), server.code()]);
    server.run(&terminal, &["status"]).unwrap();
    assert_eq!(terminal.asked.get(), 2);

    server.clock.advance(8 * 3600);
    let terminal = Scripted::new(true, &["000000".into(), "111111".into(), "222222".into()]);
    let err = server.run(&terminal, &["status"]).unwrap_err();
    assert_eq!(terminal.asked.get(), 3);
    assert_eq!(err.exit_code(), 77, "{err}");
}

#[test]
fn no_prompt_without_a_terminal_a_token_or_when_locked() {
    let server = Server::start().unwrap();
    let pipe = Scripted::new(false, &[server.code()]);
    let err = server.run(&pipe, &["status"]).unwrap_err();
    assert_eq!((err.exit_code(), pipe.asked.get()), (77, 0));
    assert!(err.to_string().contains("joedocs login"), "{err}");

    for _ in 0..5 {
        let _ = server.run(&pipe, &["login", "--code", "000000"]);
    }
    let terminal = Scripted::new(true, &[server.code()]);
    let err = server.run(&terminal, &["status"]).unwrap_err();
    assert_eq!((err.exit_code(), terminal.asked.get()), (77, 0));
    assert!(err.to_string().contains("locked"), "{err}");

    let mut cmd = server.cmd();
    cmd.env_remove("JOEDOCS_ADMIN_TOKEN")
        .arg("status")
        .assert()
        .code(77)
        .stderr(predicate::str::contains("JOEDOCS_ADMIN_TOKEN"));
}

/// Replaces what differs between two stores set up alike: timestamps,
/// 12-hex-digit IDs and tokens.
fn normalize(text: &str) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-');
    let classify = |w: &str| -> String {
        let b = w.as_bytes();
        let timestamp = b.len() == 20 && b[4] == b'-' && b[10] == b'T' && b[19] == b'Z';
        if timestamp {
            "<time>".into()
        } else if ["jd_", "jda_", "jds_"].iter().any(|p| w.starts_with(p)) && w.len() > 60 {
            "<token>".into()
        } else if w.len() == 12
            && w.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            "<id>".into()
        } else {
            w.to_owned()
        }
    };
    let mut out = String::new();
    let mut current = String::new();
    for c in text.chars() {
        if word(c) {
            current.push(c);
        } else {
            out.push_str(&classify(&current));
            current.clear();
            out.push(c);
        }
    }
    out.push_str(&classify(&current));
    // Column padding follows the widths of the values replaced above.
    out.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A second store, set up like the server's, run locally.
struct Local {
    dir: TempDir,
}

impl Local {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        let paths = Paths {
            home: dir.path().join("vault"),
            state_dir: dir.path().join("state"),
        };
        let git = GitCli::new(paths.git_dir(), &paths.home);
        Store::init(&paths, &git)?;
        let mut store = Store::open(
            paths,
            Settings::from_config(&Config::default()),
            Box::new(git),
            Arc::new(FixedClock::at(1_793_000_000)),
        )?;
        seed(&mut store)?;
        Ok(Self { dir })
    }

    fn cmd(&self) -> Command {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!();
        cmd.env_clear()
            .env("HOME", self.dir.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("JOEDOCS__STORAGE__HOME", self.dir.path().join("vault"))
            .env("JOEDOCS__STORAGE__STATE_DIR", self.dir.path().join("state"))
            .current_dir(self.dir.path());
        if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
            cmd.env("LLVM_PROFILE_FILE", profile);
        }
        cmd
    }
}

/// `(exit code, normalized stdout, normalized stderr)` of a run.
fn outcome(mut cmd: Command, args: &[&str]) -> std::io::Result<(Option<i32>, String, String)> {
    let output = cmd.args(args).output()?;
    Ok((
        output.status.code(),
        normalize(&String::from_utf8_lossy(&output.stdout)),
        normalize(&String::from_utf8_lossy(&output.stderr)),
    ))
}

/// `get --archive` writes the same archive locally and remotely.
fn same_archive(local: &Local, server: &Server) -> std::io::Result<()> {
    let entries = |path: &Path| -> std::io::Result<Vec<String>> {
        let mut archive =
            tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(path)?));
        archive
            .entries()?
            .map(|e| Ok(e?.path()?.to_string_lossy().into_owned()))
            .collect()
    };
    let local_archive = local.dir.path().join("out.tgz");
    let remote_archive = server.root.path().join("out.tgz");
    local
        .cmd()
        .args([
            "get",
            "JD-1",
            "--archive",
            local_archive.to_str().unwrap_or_default(),
        ])
        .assert()
        .success()
        .stdout("");
    server
        .cmd()
        .args([
            "get",
            "JD-1",
            "--archive",
            remote_archive.to_str().unwrap_or_default(),
        ])
        .assert()
        .success()
        .stdout("");
    assert_eq!(mode(&remote_archive), 0o600);
    assert_eq!(entries(&remote_archive)?, entries(&local_archive)?);
    assert_eq!(entries(&remote_archive)?, ["Plan.md"]);
    Ok(())
}

/// The commands `remote_commands_print_what_local_commands_print` runs both
/// ways, in order: later steps see what earlier ones changed.
fn parity_steps() -> Vec<Vec<&'static str>> {
    let mut steps = vec![
        vec!["project", "list"],
        vec!["project", "add", "other", "--key", "OT", "--title", "Other"],
        vec!["project", "add", "other", "--key", "OT"],
        vec!["project", "list"],
        vec!["key", "list"],
        vec!["key", "create", "ci", "--grant", "joedocs:read"],
        vec!["key", "grant", "ci", "other:write"],
        vec!["key", "ungrant", "ci", "other"],
        vec!["key", "ungrant", "ci", "other"],
        vec!["key", "ungrant", "ci", "nope"],
        vec!["key", "ungrant", "nobody", "joedocs"],
        vec!["key", "grant", "ci", "other:write"],
        vec!["key", "rename", "ci", "ci-2"],
        vec!["key", "rename", "ci-2", "ci"],
        vec!["key", "rename", "nobody", "somebody"],
        vec!["key", "rename", "ci-2", "Bad"],
        vec!["key", "rotate", "ci-2"],
        vec!["key", "revoke", "ci-2"],
        vec!["key", "rename", "ci-2", "ci-3"],
        vec!["key", "reactivate", "ci-2"],
        vec!["key", "reactivate", "ci-2"],
        vec!["key", "revoke", "nobody"],
        vec!["key", "list"],
        vec!["archive", "list"],
        vec!["archive", "list", "--project", "joedocs"],
        vec!["archive", "list", "-t", "home"],
        vec!["archive", "list", "-p", "joedocs", "-t", "notes"],
        vec!["archive", "list", "--type", "nope"],
        vec!["list", "-p", "joedocs"],
        vec!["list", "-p", "joedocs", "--json"],
        vec!["list", "-p", "joedocs", "-n", "1", "--sort", "title"],
        vec!["list", "-p", "joedocs", "-s", "draft", "-t", "home", "-j"],
        vec!["list", "-p", "nope"],
        vec!["list", "-p", "joedocs", "--limit", "0"],
        vec!["list", "-p", "joedocs", "-t", "nope"],
        vec!["search", "first"],
        vec!["search", "first", "second", "--json"],
        vec!["search", "-p", "joedocs", "-F", "status=draft", "-n", "1"],
        vec![
            "search",
            "--filters",
            r#"{"status": {"in": ["draft"]}}"#,
            "-j",
        ],
        vec!["search", "-F", "status"],
        vec!["search", "-s", "draft", "-F", "status=done"],
        vec!["search", "-p", "nope"],
        vec!["search", "-t", "nope"],
        vec!["search", "\"unclosed"],
        vec!["search", "--", "first", "-second"],
        vec!["search", "-p", "joedocs", "--", "-first"],
        vec!["history", "JD-1"],
        vec!["history", "JD-1", "-n", "1"],
        vec!["history", "JD-1", "--json"],
        vec!["history", "JD-99"],
        vec!["history", "JD-2"],
        vec!["history", "JD-3", "-P", "notes/a b&c"],
        vec!["history", "JD-3", "-P", "nope"],
        vec!["diff", "JD-1", "--from", "1"],
        vec!["diff", "JD-1", "--from", "1", "-j"],
        vec!["diff", "JD-1", "--from", "2", "--to", "2"],
        vec!["diff", "JD-1", "--from", "9"],
        vec!["diff", "JD-1", "--from", "1", "--context", "500"],
        vec!["diff", "JD-3", "--from", "1"],
        vec!["diff", "JD-3", "--from", "2", "-P", "notes/a b&c", "-j"],
        // The server's log also holds its own admin API calls, so compare
        // what excludes them.
        vec!["audit", "--tool", "update_document"],
        vec!["audit", "-k", "nobody", "-j"],
        vec!["audit", "--since", "yesterday"],
        vec!["audit", "-n", "0"],
        vec!["audit", "-d", "nope"],
        vec!["get", "JD-1"],
        vec!["get", "JD-1", "--version", "1"],
        vec!["get", "JD-1", "--content-only"],
        vec!["get", "JD-1", "--front-matter-only"],
        vec!["get", "JD-2"],
        vec!["get", "JD-99"],
        vec!["archive", "restore", "JD-2"],
        vec!["archive", "list"],
        vec!["check"],
        vec!["reindex"],
        vec!["document", "convert", "JD-1"],
        vec!["document", "convert", "JD-1"],
        vec!["document", "move-file", "JD-1", "x", "--to", "JD-2"],
        vec!["document", "restore-file", "JD-1", "x", "--version", "1"],
        vec!["document", "restore-file", "JD-1", "x", "--version", "99"],
        vec!["get", "JD-1"],
        vec!["get", "JD-1", "--content-only"],
        vec!["get", "JD-1", "--part", "Plan"],
        vec!["get", "JD-1", "--part", "x y"],
        vec!["get", "JD-2", "--part", "x"],
        vec!["get", "JD-2", "--archive", "x.tgz"],
        vec!["get", "JD-1", "-f", "missing/out.md"],
        vec!["get", "JD-1", "--archive", "missing/out.tgz"],
        // The local binary stamps changes with the real clock and the server
        // with its fixed one, so order by title once documents have changed.
        vec!["list", "-p", "joedocs", "--sort", "title"],
        vec!["list", "-p", "joedocs", "-j", "--sort", "title"],
    ];
    steps.extend(front_matter_steps().into_iter().chain(empty_value_steps()));
    steps.extend(later_search_steps());
    steps
}

/// One document searched, then filters in the text (JD-168).
fn later_search_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec!["search", "first", "-d", "JD-1"],
        vec!["search", "first", "type:home", "project:joedocs", "-j"],
        vec!["search", "first", "type:hom"],
        vec!["search", "project:nope"],
        vec!["search", "first", "-status:done"],
        vec!["search", "--", "first", "-status:done"],
    ]
}

/// The `comment` steps (JD-137): JD-3-1 removed, refused, restored.
fn comment_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec!["comment", "remove", "JD-3-1", "--reason", "spam"],
        vec!["comment", "remove", "JD-3-1", "--reason", "spam"],
        vec!["comment", "remove", "JD-3-9", "--reason", "spam"],
        vec!["comment", "remove", "JD-2-1", "--reason", "spam"],
        vec!["comment", "remove", "JD-3", "--reason", "spam"],
        vec!["comment", "restore", "JD-3-1"],
        vec!["comment", "restore", "JD-3-1"],
        vec!["check"],
    ]
}

/// `document move-file --rewrite-links` (JD-164), once JD-1 is multi-file:
/// JD-3's main file links to the file that moves; then a file no link names.
fn move_steps() -> Vec<Vec<&'static str>> {
    let to_plan = ["--to", "JD-1", "--as", "moved", "--rewrite-links"];
    let back = ["--to", "JD-3", "--as", "back", "--rewrite-links"];
    vec![
        [
            &["document", "move-file", "JD-3", "notes/a b&c"][..],
            &to_plan,
        ]
        .concat(),
        vec!["get", "JD-3", "--content-only"],
        vec!["document", "move-file", "JD-1", "x", "--to", "JD-3"],
        [&["document", "move-file", "JD-1", "moved"][..], &back].concat(),
        vec!["get", "JD-3", "--content-only"],
        vec!["check"],
    ]
}

/// The `front-matter` steps (JD-124): `keys.toml` and `bad.toml` sit in
/// both working directories.
fn front_matter_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec!["front-matter", "get"],
        vec![
            "front-matter",
            "put",
            "keys.toml",
            "--expected-revision",
            "0",
        ],
        vec![
            "front-matter",
            "put",
            "keys.toml",
            "--expected-revision",
            "0",
        ],
        vec![
            "front-matter",
            "put",
            "bad.toml",
            "--expected-revision",
            "1",
        ],
        vec![
            "front-matter",
            "put",
            "missing.toml",
            "--expected-revision",
            "1",
        ],
        vec!["front-matter", "get"],
        vec![
            "front-matter",
            "put",
            "keys.toml",
            "-p",
            "joedocs",
            "--expected-revision",
            "0",
            "--summary",
            "Team key",
        ],
        vec!["front-matter", "get", "-p", "joedocs"],
        vec!["front-matter", "get", "-p", "nope"],
        vec!["front-matter", "show", "-t", "plans", "-p", "joedocs"],
        vec![
            "front-matter",
            "show",
            "-t",
            "plans",
            "--file",
            "builder/log",
        ],
        vec![
            "front-matter",
            "show",
            "-t",
            "plans",
            "--file",
            "elsewhere/x",
        ],
        vec!["front-matter", "show", "-t", "nope"],
        vec!["front-matter", "default"],
        vec![
            "front-matter",
            "rename",
            "x_owner",
            "x_lead",
            "-p",
            "joedocs",
        ],
        vec![
            "front-matter",
            "rename",
            "x_owner",
            "x_lead",
            "-p",
            "joedocs",
        ],
        vec![
            "front-matter",
            "rename",
            "x_lead",
            "colour",
            "-p",
            "joedocs",
        ],
        vec![
            "front-matter",
            "rename",
            "status",
            "x_status",
            "-p",
            "joedocs",
        ],
        vec!["front-matter", "rename", "x_lead", "x_who", "-p", "nope"],
    ]
    .into_iter()
    .chain(front_matter_check_steps())
    .collect()
}

/// The `front-matter check` steps (JD-128 REQ-08).
fn front_matter_check_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec!["front-matter", "check"],
        vec!["front-matter", "check", "-p", "joedocs"],
        vec!["front-matter", "check", "-p", "nope"],
        vec!["front-matter", "check", "--fix"],
        vec!["front-matter", "check", "--fix", "-p", "nope"],
        vec!["front-matter", "check"],
    ]
}

/// `project set` steps (JD-124 REQ-10), on the project `other`.
fn project_set_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec![
            "project",
            "set",
            "other",
            "--git-origin",
            "git@github.com:a/b.git",
            "--agent-profile",
            "Rust",
        ],
        vec!["project", "set", "other", "--clear-agent-profile"],
        vec!["project", "set", "other", "--clear-owner"],
        vec!["project", "set", "other", "--owner", "nobody"],
        vec!["project", "set", "other", "--git-origin", "https://u:t@h/a"],
        vec!["project", "set", "nope", "--clear-owner"],
    ]
}

/// Steps that pass an option as `""`: an empty value is a value, which
/// reaches the store remotely as it does locally.
fn empty_value_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec!["list", "-p", "joedocs", "-t", ""],
        vec!["list", "-p", "joedocs", "-s", ""],
        vec!["list", "-p", ""],
        vec!["history", "JD-1", "-P", ""],
        vec!["diff", "JD-1", "--from", "1", "-P", ""],
        vec!["history", "JD-3", "-P", ""],
        vec!["audit", "-k", ""],
        vec!["audit", "--tool", ""],
        vec!["audit", "--outcome", ""],
        vec!["audit", "-d", ""],
        vec!["archive", "list", "-t", ""],
        vec!["archive", "list", "-p", ""],
        vec!["get", "JD-1", "--part", ""],
        vec!["get", "JD-3", "--part", ""],
    ]
}

#[test]
fn remote_commands_print_what_local_commands_print() {
    let server = Server::start().unwrap();
    let local = Local::new().unwrap();
    server
        .cmd()
        .args(["login", "--code", &server.code()])
        .assert()
        .success();
    for name in ["out-local.md", "out-remote.md"] {
        let _ = std::fs::remove_file(server.root.path().join(name));
    }
    std::fs::write(server.root.path().join("vault/stray.md"), "x").unwrap();
    let keys = "version = 1\n[keys.team]\ndescription = \"The owning team\"\n";
    for dir in [server.root.path(), local.dir.path()] {
        std::fs::write(dir.join("keys.toml"), keys).unwrap();
        std::fs::write(dir.join("bad.toml"), "version = 2\n").unwrap();
    }
    std::fs::write(local.dir.path().join("vault/stray.md"), "x").unwrap();
    let steps = [
        parity_steps(),
        project_set_steps(),
        comment_steps(),
        move_steps(),
    ]
    .concat();
    let mut renamed = None;
    let mut moved = Vec::new();
    for step in &steps {
        let local_run = outcome(local.cmd(), step).unwrap();
        let remote_run = outcome(server.cmd(), step).unwrap();
        assert_eq!(remote_run, local_run, "joedocs {}", step.join(" "));
        if step.starts_with(&["front-matter", "rename", "x_owner"]) && renamed.is_none() {
            renamed = Some(local_run);
        } else if step.contains(&"--rewrite-links") {
            moved.push(local_run);
        } else if step.get(4) == Some(&"git@github.com:a/b.git") {
            assert_eq!(local_run.0, Some(0), "{}", local_run.1);
            assert!(
                local_run
                    .1
                    .contains("Changed git_origin, agent_profile of project other")
            );
        }
    }
    for (code, output, error) in &moved {
        assert_eq!(*code, Some(0), "{error}");
        assert!(
            output.contains("\nRewrote the links to it in JD-3 (now revision "),
            "{output}"
        );
    }
    assert_eq!(moved.len(), 2);
    let (code, output) = renamed.map(|run| (run.0, run.1)).unwrap();
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("Renamed x_owner to x_lead in 1 document of project joedocs:")
            && output.contains("JD-3 revision 3"),
        "{output}"
    );
    assert_eq!(
        outcome(local.cmd(), &["check"]).unwrap().0,
        Some(1),
        "the stray file is a problem"
    );

    same_archive(&local, &server).unwrap();

    // -f writes the same file.
    let local_file = local.dir.path().join("out.md");
    let remote_file = server.root.path().join("out.md");
    local
        .cmd()
        .args(["get", "JD-1", "-f", local_file.to_str().unwrap()])
        .assert()
        .success()
        .stdout("");
    server
        .cmd()
        .args(["get", "JD-1", "-f", remote_file.to_str().unwrap()])
        .assert()
        .success()
        .stdout("");
    assert_eq!(
        normalize(&std::fs::read_to_string(remote_file).unwrap()),
        normalize(&std::fs::read_to_string(local_file).unwrap())
    );

    // A write that fails names its path, as it does locally.
    for (option, path) in [("-f", "missing/out.md"), ("--archive", "missing/out.tgz")] {
        server
            .cmd()
            .args(["get", "JD-1", option, path])
            .assert()
            .code(74)
            .stderr(predicate::str::contains(format!("cannot write {path}: ")));
    }
}

#[test]
fn a_remote_key_works_and_each_call_is_audited() {
    use secrecy::SecretString;
    let server = Server::start().unwrap();
    server
        .cmd()
        .args(["login", "--code", &server.code()])
        .assert()
        .success();
    let audited = || -> usize {
        let conn = rusqlite::Connection::open(server.root.path().join("state/joedocs.db")).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM audit_log WHERE tool LIKE 'admin:%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let before = audited();
    let created = server
        .cmd()
        .args(["key", "create", "ci", "--grant", "joedocs:read"])
        .assert()
        .success();
    let token = String::from_utf8_lossy(&created.get_output().stdout)
        .lines()
        .last()
        .unwrap()
        .to_owned();
    server.cmd().args(["project", "list"]).assert().success();
    // The seed's single-file JD-1 is from before 0.7.0: check names it.
    server
        .cmd()
        .arg("check")
        .assert()
        .code(1)
        .stdout(predicate::str::contains("  JD-1 joedocs/home/Plan.md\n"));
    assert_eq!(audited(), before + 3);

    let store = Store::open(
        Paths {
            home: server.root.path().join("vault"),
            state_dir: server.root.path().join("state"),
        },
        Settings::from_config(&Config::default()),
        Box::new(GitCli::new(
            server.root.path().join("state/history.git"),
            server.root.path().join("vault"),
        )),
        Arc::new(joedocs::clock::SystemClock),
    )
    .unwrap();
    let key = store.authenticate(&SecretString::from(token)).unwrap();
    assert_eq!(key.map(|k| k.name).as_deref(), Some("ci"));
}

#[test]
fn a_remote_backup_downloads_privately_and_restores() {
    let server = Server::start().unwrap();
    server
        .cmd()
        .args(["login", "--code", &server.code()])
        .assert()
        .success();
    let file = server.root.path().join("remote.tgz");
    server
        .cmd()
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("Backed up 2 documents"));
    assert_eq!(mode(&file), 0o600);
    server
        .cmd()
        .args(["backup", file.to_str().unwrap()])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("already exists"));
    let restored = server.root.path().join("restored");
    let local = Local::new().unwrap();
    local
        .cmd()
        .args(["backup", "--restore", "--state-dir"])
        .arg(restored.join("state"))
        .arg("--content-dir")
        .arg(restored.join("vault"))
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::str::contains("No problems found."));
}

#[test]
fn local_only_commands_refuse_a_server() {
    let server = Server::start().unwrap();
    for args in [
        vec!["init"],
        vec!["serve"],
        vec!["systemd", "install", "--dry-run"],
        vec!["admin-token", "list"],
        vec!["agents"],
        vec!["backup", "--restore", "x.tgz"],
    ] {
        server
            .cmd()
            .args(&args)
            .assert()
            .code(65)
            .stderr(predicate::str::contains("runs only on the server"));
    }
    // `config` always describes this machine.
    server.cmd().args(["config", "show"]).assert().success();
}

#[test]
fn commands_retry_after_a_new_code_without_repeating_a_change() {
    let server = Server::start().unwrap();
    let quiet = Scripted::new(true, &[]);
    server
        .run(&quiet, &["login", "--code", &server.code()])
        .unwrap();
    server.clock.advance(8 * 3600);
    let terminal = Scripted::new(true, &[server.code()]);
    let listed = server.run(&terminal, &["project", "list"]).unwrap();
    assert!(listed.contains("joedocs"), "{listed}");
    assert_eq!(terminal.asked.get(), 1);

    server.clock.advance(8 * 3600);
    let terminal = Scripted::new(true, &[server.code()]);
    server
        .run(
            &terminal,
            &["key", "create", "once", "--grant", "joedocs:read"],
        )
        .unwrap();
    assert_eq!(terminal.asked.get(), 1);
    let keys = server
        .run(&Scripted::new(true, &[]), &["key", "list"])
        .unwrap();
    assert_eq!(keys.matches("once").count(), 1, "{keys}");
}

// --- Hardening (JD-10 STEP-02) ---------------------------------------------

/// What a fake server does with each connection, in order.
#[derive(Clone)]
enum Answer {
    /// Send these bytes, then close.
    Send(&'static [u8]),
    /// Send these bytes, then hold the connection open without a word.
    Stall(&'static [u8]),
}

/// A loopback server that records every request and answers from `answers`
/// (the last one repeats).
type Seen = Arc<std::sync::Mutex<Vec<String>>>;

fn fake(answers: Vec<Answer>) -> std::io::Result<(String, Seen)> {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().enumerate() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut byte = [0_u8; 1];
            while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                request.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&request).into_owned();
            let length = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0_u8; length];
            let _ = stream.read_exact(&mut body);
            if let Ok(mut log) = log.lock() {
                log.push(format!("{head}{}", String::from_utf8_lossy(&body)));
            }
            match answers[index.min(answers.len() - 1)].clone() {
                Answer::Send(bytes) => {
                    let _ = stream.write_all(bytes);
                }
                Answer::Stall(bytes) => {
                    let _ = stream.write_all(bytes);
                    std::thread::sleep(std::time::Duration::from_secs(5));
                }
            }
        }
    });
    Ok((url, seen))
}

fn remote<'a>(
    url: &str,
    state: &Path,
    prompt: &'a Scripted,
    timeout_ms: u64,
) -> Result<joedocs::client::Remote<'a>, joedocs::client::Error> {
    let env =
        joedocs::env::MapEnv::new().with("XDG_STATE_HOME", state.to_string_lossy().into_owned());
    let token = secrecy::SecretString::from(format!("jda_{}_{}", "ab".repeat(6), "cd".repeat(32)));
    joedocs::client::Remote::with_timeout(
        url,
        Some(&token),
        &env,
        prompt,
        std::time::Duration::from_millis(timeout_ms),
    )
}

#[test]
fn redirects_are_never_followed() {
    let dir = TempDir::new().unwrap();
    let (other, seen) = fake(vec![Answer::Send(
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{}",
    )])
    .unwrap();
    for status in [
        "302 Found",
        "307 Temporary Redirect",
        "308 Permanent Redirect",
    ] {
        let reply: &'static [u8] = Box::leak(
            format!("HTTP/1.1 {status}\r\nconnection: close\r\nlocation: {other}/admin/v1/status\r\ncontent-length: 0\r\n\r\n")
                .into_bytes()
                .into_boxed_slice(),
        );
        let (url, _) = fake(vec![Answer::Send(reply)]).unwrap();
        let prompt = Scripted::new(false, &[]);
        let client = remote(&url, dir.path(), &prompt, 5000).unwrap();
        for err in [
            client
                .call(&reqwest::Method::GET, "status", None)
                .unwrap_err(),
            client.login(Some("123456")).unwrap_err(),
            client
                .download("backup", &dir.path().join("b.tgz"))
                .unwrap_err(),
        ] {
            assert_eq!(err.exit_code(), 70, "{status}: {err}");
            assert!(err.to_string().contains(&other), "{err}");
        }
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "the other origin was contacted"
    );
    assert!(!dir.path().join("b.tgz").exists());
}

#[test]
fn a_stalled_server_times_out() {
    let dir = TempDir::new().unwrap();
    let prompt = Scripted::new(false, &[]);
    let (silent, _) = fake(vec![Answer::Stall(b"")]).unwrap();
    let started = std::time::Instant::now();
    let err = remote(&silent, dir.path(), &prompt, 300)
        .unwrap()
        .call(&reqwest::Method::GET, "status", None)
        .unwrap_err();
    assert_eq!(err.exit_code(), 69, "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));

    let (half, _) = fake(vec![Answer::Stall(
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/gzip\r\ncontent-length: 1000\r\n\r\npartial",
    )]).unwrap();
    let dest = dir.path().join("out.tgz");
    let err = remote(&half, dir.path(), &prompt, 300)
        .unwrap()
        .download("backup", &dest)
        .unwrap_err();
    assert_eq!(err.exit_code(), 69, "{err}");
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("out.tgz"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// The binary as a client of the fake server at `url`.
fn client_cmd(root: &Path, url: &str) -> Command {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!();
    cmd.env_clear()
        .env("HOME", root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(
            "JOEDOCS_ADMIN_TOKEN",
            format!("jda_{}_{}", "ab".repeat(6), "cd".repeat(32)),
        )
        .current_dir(root)
        .args(["--server", url]);
    if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", profile);
    }
    cmd
}

#[test]
fn remote_audit_lists_the_servers_admin_calls() {
    let server = Server::start().unwrap();
    server
        .cmd()
        .args(["login", "--code", &server.code()])
        .assert()
        .success();
    server.cmd().args(["project", "list"]).assert().success();
    let output = server
        .cmd()
        .args([
            "audit",
            "--tool",
            "admin:*",
            "-k",
            "laptop",
            "--since",
            "2020-01-01",
            "-j",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let tools: Vec<&str> = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["tool"].as_str())
        .collect();
    assert_eq!(tools, ["admin:projects.list", "admin:session.create"]);
    // The call that read the log is audited after it answers.
    server
        .cmd()
        .args(["audit", "--tool", "admin:audit.list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("admin:audit.list"));
}

#[test]
fn an_older_server_without_the_route_says_to_upgrade_it() {
    let dir = TempDir::new().unwrap();
    let body = br#"{"error":{"code":"not_found","message":"no such admin API route"}}"#;
    let reply: &'static [u8] = Box::leak(
        format!(
            "HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
            body.len(),
            String::from_utf8_lossy(body)
        )
        .into_bytes()
        .into_boxed_slice(),
    );
    let (url, seen) = fake(vec![Answer::Send(reply)]).unwrap();
    client_cmd(dir.path(), &url)
        .args(["list", "-p", "a b", "-t", "x&y"])
        .assert()
        .code(65)
        .stdout("")
        .stderr(predicate::str::contains(
            "has no admin API route for `joedocs list`; it may run an older JoeDocs, so upgrade it",
        ));
    client_cmd(dir.path(), &url)
        .args(["key", "ungrant", "ci", "a"])
        .assert()
        .code(65)
        .stderr(predicate::str::contains(
            "has no admin API route for `joedocs key ungrant`",
        ));
    let requests = seen.lock().unwrap().clone();
    assert!(
        requests[1].starts_with("POST /admin/v1/keys/ci/ungrant "),
        "{requests:?}"
    );
    assert!(
        requests[0].starts_with(
            "GET /admin/v1/documents?project=a%20b&type=x%26y&sort=updated_desc&start=1&limit=200 "
        ),
        "{requests:?}"
    );
    // Other not-found replies keep their own message.
    let (url, _) = fake(vec![Answer::Send(
        b"HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: 67\r\n\r\n{\"error\":{\"code\":\"not_found\",\"message\":\"project a does not exist\"}}",
    )])
    .unwrap();
    client_cmd(dir.path(), &url)
        .args(["list", "-p", "a"])
        .assert()
        .code(65)
        .stderr("error: project a does not exist\n");
}

#[test]
fn malformed_success_replies_fail_without_writing() {
    let dir = TempDir::new().unwrap();
    let bodies: [&'static [u8]; 4] = [
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: text/html\r\ncontent-length: 15\r\n\r\n<html>hi</html>",
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: 4\r\n\r\nnull",
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{}",
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: 41\r\n\r\n{\"output\":5,\"markdown\":7,\"session\":false}",
    ];
    let dest = dir.path().join("doc.md");
    for body in bodies {
        let (url, _) = fake(vec![Answer::Send(body)]).unwrap();
        for args in [
            vec!["project", "list"],
            vec!["check"],
            vec!["login", "--code", "123456"],
            vec!["status"],
            vec!["get", "JD-1"],
            vec!["list", "-p", "joedocs"],
            vec!["list", "-p", "joedocs", "--json"],
            vec!["search", "x"],
            vec!["history", "JD-1"],
            vec!["diff", "JD-1", "--from", "1"],
            vec!["audit"],
        ] {
            client_cmd(dir.path(), &url)
                .args(&args)
                .assert()
                .code(70)
                .stdout("");
        }
        std::fs::write(&dest, "keep me").unwrap();
        client_cmd(dir.path(), &url)
            .args(["get", "JD-1", "-f", dest.to_str().unwrap()])
            .assert()
            .code(70);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "keep me");
    }
    // A document with an empty body is still fine.
    let (url, _) = fake(vec![Answer::Send(
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: 35\r\n\r\n{\"markdown\":\"---\\nid: JD-1\\n---\\n\"}",
    )]).unwrap();
    client_cmd(dir.path(), &url)
        .args(["get", "JD-1", "--content-only"])
        .assert()
        .success()
        .stdout("");
    // A backup that is not gzip is refused and removed.
    let (url, _) = fake(vec![Answer::Send(
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: text/html\r\ncontent-length: 5\r\n\r\nhello",
    )]).unwrap();
    let backup = dir.path().join("b.tgz");
    client_cmd(dir.path(), &url)
        .args(["backup", backup.to_str().unwrap()])
        .assert()
        .code(70);
    assert!(!backup.exists());
    let (url, _) = fake(vec![Answer::Send(
        b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/gzip\r\ncontent-length: 5\r\n\r\nhello",
    )]).unwrap();
    client_cmd(dir.path(), &url)
        .args(["backup", backup.to_str().unwrap()])
        .assert()
        .code(70);
    assert!(!backup.exists());
}

#[test]
fn login_codes_never_reach_the_logs() {
    let server = Server::start().unwrap();
    let logs = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || LogSink(Arc::clone(&sink)))
        .finish();
    let good = server.code();
    tracing::subscriber::with_default(subscriber, || {
        let quiet = Scripted::new(false, &[]);
        let _ = server.run(
            &quiet,
            &["--log-level", "trace", "login", "--code", "987654"],
        );
        server
            .run(&quiet, &["--log-level", "trace", "login", "--code", &good])
            .unwrap();
    });
    let text = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(
        text.contains("login"),
        "the command is logged by name:\n{text}"
    );
    assert!(!text.contains("987654") && !text.contains(&good), "{text}");
}

struct LogSink(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogSink {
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

// --- Login asks for the server (JD-12 STEP-02) -----------------------------

impl Server {
    /// Runs `args` through the library without `--server`, with `prompt`,
    /// the real filesystem for the config lookup, and `env` added to the
    /// client environment.
    fn run_bare(
        &self,
        prompt: &Scripted,
        env: &[(&str, String)],
        args: &[&str],
    ) -> Result<String, joedocs::Error> {
        use clap::Parser as _;
        let mut vars = joedocs::env::MapEnv::new()
            .with("HOME", self.root.path().to_str().unwrap_or_default())
            .with(
                "XDG_STATE_HOME",
                self.state_home().to_str().unwrap_or_default(),
            )
            .with("JOEDOCS_ADMIN_TOKEN", self.token.clone());
        for (name, value) in env {
            vars = vars.with(*name, value.clone());
        }
        let ctx = joedocs::Context {
            app: joedocs::AppId::current(),
            env: &vars,
            fs: &joedocs::fs::RealFs,
            clock: Arc::new(joedocs::clock::SystemClock),
            random: &joedocs::auth::OsRandom,
            services: &joedocs::systemd::Systemctl,
            prompt,
        };
        let mut full = vec!["joedocs"];
        full.extend_from_slice(args);
        let cli = joedocs::Cli::try_parse_from(full)
            .map_err(|e| joedocs::Error::Output(std::io::Error::other(e.to_string())))?;
        let loaded = joedocs::load(&cli, &ctx)?;
        let mut out = Vec::new();
        joedocs::execute(&cli, &loaded, &ctx, &mut out)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn home_config(&self) -> PathBuf {
        self.root.path().join(".config/joedocs/config.toml")
    }
}

#[test]
fn login_asks_for_the_server_and_saves_it_in_the_config_file_in_use() {
    let server = Server::start().unwrap();
    let file = server.root.path().join("custom.toml");
    let before =
        "# My JoeDocs settings.\n\n[documents]\n# Keep the index.\nindex_file = true # on\n";
    std::fs::write(&file, before).unwrap();
    let terminal = Scripted::new(true, &[format!("{}/", server.url)]);
    let text = server
        .run_bare(
            &terminal,
            &[],
            &[
                "--config",
                file.to_str().unwrap(),
                "login",
                "--code",
                &server.code(),
            ],
        )
        .unwrap();
    assert_eq!(terminal.asked.get(), 1);
    assert!(
        text.contains(&format!("Saved client.server in {}", file.display())),
        "{text}"
    );
    assert!(text.contains("Logged in to"), "{text}");
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(
        after.starts_with(before),
        "comments and keys kept:\n{after}"
    );
    assert_eq!(
        &after[before.len()..],
        format!("\n[client]\nserver = \"{}\"\n", server.url)
    );
    assert!(
        !server.home_config().exists(),
        "only the file in use is written"
    );

    // Later commands use the saved server without --server.
    let quiet = Scripted::new(true, &[]);
    let status = server
        .run_bare(&quiet, &[], &["--config", file.to_str().unwrap(), "status"])
        .unwrap();
    assert!(
        status.contains(&format!("server: {}", server.url)),
        "{status}"
    );
}

#[test]
fn login_updates_an_existing_client_table() {
    let server = Server::start().unwrap();
    let file = server.root.path().join("custom.toml");
    std::fs::write(&file, "[client]\n# The server.\nserver = \"\"\n").unwrap();
    let terminal = Scripted::new(true, std::slice::from_ref(&server.url));
    server
        .run_bare(
            &terminal,
            &[],
            &[
                "--config",
                file.to_str().unwrap(),
                "login",
                "--code",
                &server.code(),
            ],
        )
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("[client]\n# The server.\nserver = \"{}\"\n", server.url)
    );
}

#[test]
fn login_creates_the_xdg_or_home_config_file_privately() {
    let server = Server::start().unwrap();
    let xdg = server.root.path().join("xdg");
    let terminal = Scripted::new(true, std::slice::from_ref(&server.url));
    server
        .run_bare(
            &terminal,
            &[("XDG_CONFIG_HOME", xdg.to_string_lossy().into_owned())],
            &["login", "--code", &server.code()],
        )
        .unwrap();
    let saved = xdg.join("joedocs/config.toml");
    assert_eq!(
        std::fs::read_to_string(&saved).unwrap(),
        format!("[client]\nserver = \"{}\"\n", server.url)
    );
    assert_eq!(mode(&saved), 0o600);
    assert!(!server.home_config().exists());

    let other = Server::start().unwrap();
    let terminal = Scripted::new(true, std::slice::from_ref(&other.url));
    other
        .run_bare(&terminal, &[], &["login", "--code", &other.code()])
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(other.home_config()).unwrap(),
        format!("[client]\nserver = \"{}\"\n", other.url)
    );
    assert_eq!(mode(&other.home_config()), 0o600);
}

#[test]
fn login_gives_up_after_three_unusable_servers_without_saving() {
    let server = Server::start().unwrap();
    let (redirect, _) = fake(vec![Answer::Send(
        b"HTTP/1.1 302 Found\r\nLocation: https://elsewhere.example/\r\nContent-Length: 0\r\n\r\n",
    )])
    .unwrap();
    let terminal = Scripted::new(
        true,
        &[
            "not a url".into(),
            "http://docs.example.com".into(),
            redirect,
        ],
    );
    let err = server
        .run_bare(&terminal, &[], &["login", "--code", &server.code()])
        .unwrap_err();
    assert_eq!((err.exit_code(), terminal.asked.get()), (65, 3));
    assert!(err.to_string().contains("redirect"), "{err}");
    assert!(!server.home_config().exists());
}

#[test]
fn login_asks_again_after_a_server_that_is_not_joedocs() {
    let server = Server::start().unwrap();
    let (other, _) = fake(vec![Answer::Send(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
    )])
    .unwrap();
    let terminal = Scripted::new(
        true,
        &["ftp://docs.example.com".into(), other, server.url.clone()],
    );
    server
        .run_bare(&terminal, &[], &["login", "--code", &server.code()])
        .unwrap();
    assert_eq!(terminal.asked.get(), 3);
    assert!(
        std::fs::read_to_string(server.home_config())
            .unwrap()
            .contains(&server.url)
    );
}

#[test]
fn login_without_a_terminal_or_with_server_saves_nothing() {
    let server = Server::start().unwrap();
    let pipe = Scripted::new(false, std::slice::from_ref(&server.url));
    let err = server
        .run_bare(&pipe, &[], &["login", "--code", &server.code()])
        .unwrap_err();
    assert_eq!((err.exit_code(), pipe.asked.get()), (65, 0));
    assert!(err.to_string().contains("set client.server"), "{err}");

    let terminal = Scripted::new(true, &[]);
    server
        .run(&terminal, &["login", "--code", &server.code()])
        .unwrap();
    assert_eq!(terminal.asked.get(), 0);
    let logout = Scripted::new(true, std::slice::from_ref(&server.url));
    let err = server.run_bare(&logout, &[], &["logout"]).unwrap_err();
    assert_eq!((err.exit_code(), logout.asked.get()), (65, 0));
    assert!(!server.home_config().exists());
}
