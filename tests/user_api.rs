//! The admin API's user routes (0.5.1): password sign-in with TOTP setup at
//! the first sign-in, device credentials and their renewal, the signed-in
//! user's account and devices, one generic refusal, the per-name lock, and
//! one audit row per call that names the user and never a secret.

use std::sync::Arc;

use joedocs::Config;
use joedocs::auth::OsRandom;
use joedocs::clock::{Clock as _, FixedClock};
use joedocs::history::GitCli;
use joedocs::mcp::{AdminOptions, ServerOptions, Shared, serve};
use joedocs::store::{Paths, Settings, Store};
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// An audit row: tool, outcome, key name, user name.
type AuditRow = (String, String, String, Option<String>);

struct Server {
    dir: TempDir,
    addr: std::net::SocketAddr,
    clock: Arc<FixedClock>,
    /// The one-time password of each user created at start.
    initial: Vec<(String, String)>,
    /// An admin token, to show it gets nothing from the user routes.
    token: String,
    /// A session of that admin token, opened before the server started.
    token_session: String,
    /// An MCP key with write access to project `joedocs`.
    key: String,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

struct Reply {
    status: u16,
    head: String,
    body: String,
    json: Value,
}

async fn start(users: &[&str]) -> TestResult<Server> {
    start_with(users, true).await
}

async fn start_with(users: &[&str], token_login: bool) -> TestResult<Server> {
    start_custom(users, token_login, |_| Ok(())).await
}

/// [`start_with`], then `prepare` on the store before it serves (the
/// users are made by then).
async fn start_custom(
    users: &[&str],
    token_login: bool,
    prepare: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<Server> {
    let dir = TempDir::new()?;
    let paths = Paths {
        home: dir.path().join("vault"),
        state_dir: dir.path().join("state"),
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
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let key = store.create_key("agent", &["joedocs:write".parse()?], &OsRandom)?;
    let token = store.create_admin_token("ops", &OsRandom)?;
    let token_secret =
        joedocs::totp::base32_decode(token.totp_secret.expose_secret()).ok_or("bad base32")?;
    let token_code = joedocs::totp::code(&token_secret, joedocs::totp::step_at(1_793_000_000));
    let token_session = store.admin_login(&token.token, &token_code, 8, &OsRandom)?;
    let mut initial = Vec::new();
    for name in users {
        let password = joedocs::password::initial_password(&OsRandom)?;
        let hash = joedocs::password::hash(&password, &OsRandom)?;
        store.create_user(name, &hash, &OsRandom)?;
        initial.push(((*name).to_owned(), password.expose_secret().to_owned()));
    }
    prepare(&mut store)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut options = ServerOptions::from_config(&Config::default());
    options.token_login = token_login;
    options.admin = Some(AdminOptions {
        session_hours: 8,
        config_file: None,
    });
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        serve(listener, Shared::new(store), &options, async {
            stopped.await.ok();
        })
        .await
    });
    Ok(Server {
        dir,
        addr,
        clock,
        initial,
        token: token.token.expose_secret().to_owned(),
        token_session: token_session.token.expose_secret().to_owned(),
        key: key.token.expose_secret().to_owned(),
        stop: Some(stop),
        task,
    })
}

impl Server {
    fn initial(&self, name: &str) -> String {
        self.initial
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| p.clone())
            .unwrap_or_default()
    }

    fn code(&self, secret: &[u8]) -> String {
        joedocs::totp::code(secret, joedocs::totp::step_at(self.clock.now().as_second()))
    }

    async fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> TestResult<Reply> {
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n{headers}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            self.addr.port(),
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").ok_or("no header end")?;
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        Ok(Reply {
            status,
            head: head.to_owned(),
            body: body.to_owned(),
            json: serde_json::from_str(body).unwrap_or(Value::Null),
        })
    }

    async fn post(&self, path: &str, headers: &str, body: &Value) -> TestResult<Reply> {
        self.send("POST", path, headers, &body.to_string()).await
    }

    /// Takes `name` through the first sign-in: TOTP setup and a new
    /// password. Returns the TOTP secret and the signed-in reply.
    async fn set_up(&self, name: &str, password: &str) -> TestResult<(Vec<u8>, Reply)> {
        let started = self
            .post(
                "/admin/v1/auth/login",
                "",
                &json!({"user": name, "password": self.initial(name), "device": "laptop"}),
            )
            .await?;
        assert_eq!(started.status, 200, "{}", started.body);
        let setup = &started.json["setup"];
        let secret =
            joedocs::totp::base32_decode(setup["totp"]["secret"].as_str().ok_or("no secret")?)
                .ok_or("bad base32")?;
        let uri = setup["totp"]["uri"].as_str().ok_or("no uri")?;
        assert!(
            uri.starts_with(&format!("otpauth://totp/JoeDocs:{name}?")),
            "{uri}"
        );
        assert!(
            started.json.get("session").is_none(),
            "setup gives no session"
        );
        let done = self
            .post(
                "/admin/v1/auth/setup",
                "",
                &json!({
                    "ticket": setup["ticket"],
                    "code": self.code(&secret),
                    "password": password,
                    "device": "laptop",
                }),
            )
            .await?;
        assert_eq!(done.status, 200, "{}", done.body);
        self.clock.advance(30);
        Ok((secret, done))
    }

    fn user_headers(reply: &Reply) -> String {
        format!(
            "Authorization: Bearer {}\r\nJoeDocs-Session: {}\r\n",
            reply.json["device"]["credential"]
                .as_str()
                .unwrap_or_default(),
            reply.json["session"].as_str().unwrap_or_default()
        )
    }

    fn audit(&self) -> TestResult<Vec<AuditRow>> {
        let conn = rusqlite::Connection::open(self.dir.path().join("state/joedocs.db"))?;
        let mut stmt = conn.prepare(
            "SELECT tool, outcome, key_name, user_name FROM audit_log WHERE tool LIKE 'admin:%' ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn database(&self) -> TestResult<Vec<u8>> {
        Ok(std::fs::read(self.dir.path().join("state/joedocs.db"))?)
    }

    /// The bytes of the database's write-ahead log, if it has one.
    fn database_wal(&self) -> TestResult<Vec<u8>> {
        let path = self.dir.path().join("state/joedocs.db-wal");
        Ok(if path.exists() {
            std::fs::read(path)?
        } else {
            Vec::new()
        })
    }

    /// Every text value in every table of the database, read through SQL
    /// (so pages still in the write-ahead log count too).
    fn database_text(&self) -> TestResult<Vec<String>> {
        let conn = rusqlite::Connection::open(self.dir.path().join("state/joedocs.db"))?;
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let mut texts = Vec::new();
        for table in tables {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\""))?;
            let columns = stmt.column_count();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for i in 0..columns {
                    if let rusqlite::types::ValueRef::Text(text) = row.get_ref(i)? {
                        texts.push(String::from_utf8_lossy(text).into_owned());
                    }
                }
            }
        }
        Ok(texts)
    }

    async fn stop(mut self) -> TestResult<()> {
        if let Some(stop) = self.stop.take() {
            stop.send(()).ok();
        }
        (&mut self.task).await??;
        Ok(())
    }
}

const PASSWORD: &str = "a long passphrase of my own";

#[tokio::test]
async fn a_new_user_sets_up_totp_at_the_first_sign_in_then_signs_in_with_a_code() -> TestResult<()>
{
    let server = start(&["alice"]).await?;
    let (secret, done) = server.set_up("alice", PASSWORD).await?;
    assert_eq!(done.json["user"], "alice");
    assert!(
        done.json["session"]
            .as_str()
            .unwrap_or_default()
            .starts_with("jdu_")
    );
    let device = done.json["device"]["credential"]
        .as_str()
        .unwrap_or_default();
    assert!(device.starts_with("jdd_"), "{}", done.body);
    // The session works on the existing routes.
    let headers = Server::user_headers(&done);
    let status = server.send("GET", "/admin/v1/status", &headers, "").await?;
    assert_eq!(status.status, 200, "{}", status.body);
    let me = server.send("GET", "/admin/v1/me", &headers, "").await?;
    assert_eq!(
        (me.json["user"].as_str(), me.json["device"].as_str()),
        (Some("alice"), Some("laptop"))
    );
    // Both of the session's ends (JD-148 REQ-10): a week at the latest,
    // a day if unused.
    let ends = |reply: &serde_json::Value| {
        (
            reply["expires_at"].as_str().unwrap_or_default().to_owned(),
            reply["idle_expires_at"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    };
    let (latest, unused) = ends(&done.json);
    assert!(!unused.is_empty() && unused <= latest, "{}", done.body);
    assert_eq!(ends(&me.json).0, latest, "{}", me.body);
    assert!(ends(&me.json).1 >= unused, "{}", me.body);
    // A later sign-in needs the password and a code.
    let again = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": "alice", "password": PASSWORD, "code": server.code(&secret), "device": "desktop"}),
        )
        .await?;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.json["device"]["name"], "desktop");
    // Renewal with the device needs only a code.
    server.clock.advance(30);
    let renewed = server
        .post(
            "/admin/v1/session",
            &format!("Authorization: Bearer {device}\r\n"),
            &json!({"code": server.code(&secret)}),
        )
        .await?;
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    assert_eq!(renewed.json["name"], "alice");
    let audit = server.audit()?;
    assert!(
        audit.contains(&(
            "admin:auth.login".into(),
            "ok".into(),
            "alice".into(),
            Some("alice".into())
        )),
        "{audit:?}"
    );
    assert!(
        audit.contains(&(
            "admin:auth.setup".into(),
            "ok".into(),
            "alice".into(),
            Some("alice".into())
        )),
        "{audit:?}"
    );
    assert!(
        audit.contains(&(
            "admin:session.create".into(),
            "ok".into(),
            "alice".into(),
            Some("alice".into())
        )),
        "{audit:?}"
    );
    server.stop().await
}

#[tokio::test]
async fn refusals_are_identical_and_never_say_which_part_was_wrong() -> TestResult<()> {
    let server = start(&["alice", "dave"]).await?;
    let (secret, _) = server.set_up("alice", PASSWORD).await?;
    let (dave, _) = server.set_up("dave", "dave's own long password").await?;
    let mut store_dir = server.dir.path().join("state");
    store_dir.push("joedocs.db");
    {
        // Disable dave directly in the database, as `joedocs user disable`
        // would on the server.
        let conn = rusqlite::Connection::open(&store_dir)?;
        conn.execute("UPDATE users SET disabled_at = 't' WHERE name = 'dave'", [])?;
    }
    let code = server.code(&secret);
    let attempts = [
        json!({"user": "nobody", "password": PASSWORD, "code": code}),
        json!({"user": "alice", "password": "not the password at all", "code": code}),
        json!({"user": "alice", "password": PASSWORD, "code": "000000"}),
        json!({"user": "dave", "password": "dave's own long password", "code": server.code(&dave)}),
    ];
    let mut bodies = Vec::new();
    for attempt in &attempts {
        let reply = server.post("/admin/v1/auth/login", "", attempt).await?;
        assert_eq!(reply.status, 401, "{}", reply.body);
        bodies.push(reply.body);
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
    let audit = server.audit()?;
    let refused: Vec<&AuditRow> = audit.iter().filter(|r| r.1 == "unauthorized").collect();
    assert_eq!(refused.len(), 4);
    // The unknown name is never written to the audit log.
    assert_eq!(refused[0].2, "unknown");
    assert!(!audit.iter().any(|r| r.2 == "nobody"));
    server.stop().await
}

#[tokio::test]
async fn five_failures_lock_a_name_without_checking_the_password_and_stop_nothing_else()
-> TestResult<()> {
    let server = start(&["alice"]).await?;
    let (secret, done) = server.set_up("alice", PASSWORD).await?;
    let headers = Server::user_headers(&done);
    for name in ["alice", "nobody"] {
        for _ in 0..5 {
            let wrong =
                json!({"user": name, "password": "a wrong long password", "code": "000000"});
            let reply = server.post("/admin/v1/auth/login", "", &wrong).await?;
            assert_eq!(reply.status, 401);
        }
    }
    let real = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": "alice", "password": PASSWORD, "code": server.code(&secret)}),
        )
        .await?;
    let unknown = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": "nobody", "password": PASSWORD}),
        )
        .await?;
    assert_eq!((real.status, unknown.status), (429, 429));
    assert_eq!(real.body, unknown.body);
    assert!(
        real.head.to_lowercase().contains("retry-after:"),
        "{}",
        real.head
    );
    // The open session and the MCP key keep working.
    let status = server.send("GET", "/admin/v1/status", &headers, "").await?;
    assert_eq!(status.status, 200);
    let mcp = server
        .send(
            "POST",
            "/mcp",
            &format!("Authorization: Bearer {}\r\nAccept: application/json, text/event-stream\r\n", server.key),
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        )
        .await?;
    assert_ne!(mcp.status, 401, "the MCP key still works: {}", mcp.body);
    // And so does renewing the device.
    let device = done.json["device"]["credential"]
        .as_str()
        .unwrap_or_default();
    let renewed = server
        .post(
            "/admin/v1/session",
            &format!("Authorization: Bearer {device}\r\n"),
            &json!({"code": server.code(&secret)}),
        )
        .await?;
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    server.stop().await
}

/// The status, `Retry-After` and body of each of `times` wrong sign-ins of
/// `name`.
async fn wrong_sign_ins(
    server: &Server,
    name: &str,
    times: usize,
) -> TestResult<Vec<(u16, Option<String>, String)>> {
    let mut seen = Vec::new();
    for _ in 0..times {
        let wrong = json!({"user": name, "password": "a wrong long password", "code": "000000"});
        let reply = server.post("/admin/v1/auth/login", "", &wrong).await?;
        let retry = reply.head.lines().find_map(|l| {
            l.to_lowercase()
                .strip_prefix("retry-after:")
                .map(|v| v.trim().to_owned())
        });
        seen.push((reply.status, retry, reply.body));
    }
    Ok(seen)
}

#[tokio::test]
async fn real_and_unknown_names_get_the_same_replies_after_an_idle_wait() -> TestResult<()> {
    let server = start(&["alice"]).await?;
    server.set_up("alice", PASSWORD).await?;
    let mut seen = Vec::new();
    for name in ["alice", "nobody"] {
        let mut replies = wrong_sign_ins(&server, name, 2).await?;
        server.clock.advance(16 * 60);
        replies.extend(wrong_sign_ins(&server, name, 4).await?);
        seen.push(replies);
    }
    assert_eq!(seen[0], seen[1]);
    assert!(
        seen[0].iter().all(|(status, ..)| *status == 401),
        "{:?}",
        seen[0]
    );
    server.stop().await
}

#[tokio::test]
async fn a_password_alone_and_a_pending_setup_open_nothing() -> TestResult<()> {
    let server = start(&["alice", "bob"]).await?;
    // A one-time password gives a setup ticket, never a session.
    let setup = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": "bob", "password": server.initial("bob"), "code": "123456"}),
        )
        .await?;
    assert_eq!(setup.status, 200);
    assert!(setup.json.get("session").is_none() && setup.json.get("device").is_none());
    // The ticket is not a session.
    let ticket = setup.json["setup"]["ticket"].as_str().unwrap_or_default();
    let as_session = server
        .send(
            "GET",
            "/admin/v1/status",
            &format!("Authorization: Bearer {ticket}\r\nJoeDocs-Session: {ticket}\r\n"),
            "",
        )
        .await?;
    assert_eq!(as_session.status, 401);
    // A wrong code confirms nothing; a weak password is refused with the reason.
    let wrong = server
        .post(
            "/admin/v1/auth/setup",
            "",
            &json!({"ticket": ticket, "code": "000000", "password": PASSWORD}),
        )
        .await?;
    assert_eq!(wrong.status, 401);
    let weak = server
        .post(
            "/admin/v1/auth/setup",
            "",
            &json!({"ticket": ticket, "code": "000000", "password": "short"}),
        )
        .await?;
    assert_eq!(weak.status, 400);
    assert!(weak.body.contains("too short"), "{}", weak.body);
    // Set up, then a password with no code is refused.
    server.set_up("alice", PASSWORD).await?;
    let no_code = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": "alice", "password": PASSWORD}),
        )
        .await?;
    assert_eq!(no_code.status, 401);
    server.stop().await
}

#[tokio::test]
async fn admin_tokens_get_nothing_from_the_user_routes() -> TestResult<()> {
    let server = start(&[]).await?;
    let token = format!("Authorization: Bearer {}\r\n", server.token);
    for (method, path) in [
        ("GET", "/admin/v1/me"),
        ("GET", "/admin/v1/me/devices"),
        ("POST", "/admin/v1/me/devices/x/revoke"),
    ] {
        let reply = server.send(method, path, &token, "{}").await?;
        assert_eq!(reply.status, 403, "{path}");
        assert_eq!(reply.json["error"]["code"], "user_required", "{path}");
    }
    let reply = server
        .post(
            "/admin/v1/me/password",
            &token,
            &json!({"password": "x", "code": "1", "new_password": "y"}),
        )
        .await?;
    assert_eq!(reply.json["error"]["code"], "user_required");
    server.stop().await
}

#[tokio::test]
async fn devices_are_listed_and_revoked_and_a_password_change_ends_the_others() -> TestResult<()> {
    let server = start(&["alice"]).await?;
    let (secret, laptop) = server.set_up("alice", PASSWORD).await?;
    let desktop = server
        .post("/admin/v1/auth/login", "", &json!({"user": "alice", "password": PASSWORD, "code": server.code(&secret), "device": "desktop"}))
        .await?;
    server.clock.advance(30);
    let headers = Server::user_headers(&laptop);
    let list = server
        .send("GET", "/admin/v1/me/devices", &headers, "")
        .await?;
    let output = list.json["output"].as_str().unwrap_or_default();
    assert!(
        output.contains("laptop (this one)") && output.contains("desktop"),
        "{output}"
    );
    let changed = server
        .post(
            "/admin/v1/me/password",
            &headers,
            &json!({"password": PASSWORD, "code": server.code(&secret), "new_password": "a brand new passphrase"}),
        )
        .await?;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let desktop_headers = Server::user_headers(&desktop);
    let ended = server
        .send("GET", "/admin/v1/status", &desktop_headers, "")
        .await?;
    assert_eq!(ended.json["error"]["code"], "device_invalid");
    let still = server.send("GET", "/admin/v1/status", &headers, "").await?;
    assert_eq!(still.status, 200);
    let wrong = server
        .post(
            "/admin/v1/me/password",
            &headers,
            &json!({"password": "not my password at all", "code": "000000", "new_password": "another new passphrase"}),
        )
        .await?;
    assert_eq!(wrong.status, 401);
    let revoked = server
        .post("/admin/v1/me/devices/laptop/revoke", &headers, &json!({}))
        .await?;
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    let gone = server.send("GET", "/admin/v1/me", &headers, "").await?;
    assert_eq!(gone.json["error"]["code"], "device_invalid");
    server.stop().await
}

#[tokio::test]
async fn no_password_code_ticket_or_credential_reaches_the_audit_log() -> TestResult<()> {
    let server = start(&["alice"]).await?;
    let (secret, done) = server.set_up("alice", PASSWORD).await?;
    // A password typed into the name field.
    let typo = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": PASSWORD, "password": "x", "code": "000000"}),
        )
        .await?;
    assert_eq!(typo.status, 401);
    let database = String::from_utf8_lossy(&server.database()?).into_owned();
    let audit = format!("{:?}", server.audit()?);
    for secret_text in [
        PASSWORD.to_owned(),
        server.initial("alice"),
        server.code(&secret),
        done.json["device"]["credential"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        done.json["session"].as_str().unwrap_or_default().to_owned(),
    ] {
        assert!(!audit.contains(&secret_text), "{secret_text}");
    }
    assert!(
        !database.contains(PASSWORD),
        "no password in the database file"
    );
    let wal = String::from_utf8_lossy(&server.database_wal()?).into_owned();
    assert!(
        !wal.contains(PASSWORD),
        "no password in the write-ahead log"
    );
    let typed: Vec<_> = server
        .database_text()?
        .into_iter()
        .filter(|text| text.contains(PASSWORD))
        .collect();
    assert_eq!(
        typed,
        Vec::<String>::new(),
        "no column holds the typed name"
    );
    server.stop().await
}

fn last_line(reply: &Reply) -> String {
    reply.json["output"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn signed_in_users_manage_users_with_the_servers_own_output() -> TestResult<()> {
    let server = start(&["alice"]).await?;
    let (_, done) = server.set_up("alice", PASSWORD).await?;
    let headers = Server::user_headers(&done);
    let created = server
        .post("/admin/v1/users", &headers, &json!({"name": "bob"}))
        .await?;
    assert_eq!(created.status, 200, "{}", created.body);
    let output = created.json["output"].as_str().unwrap_or_default();
    assert!(output.starts_with("Created user bob.\n"), "{output}");
    let password = last_line(&created);
    assert_eq!(password.len(), 23, "{password}");
    // The new user can start their setup with it.
    let setup = server
        .post(
            "/admin/v1/auth/login",
            "",
            &json!({"user": "bob", "password": password}),
        )
        .await?;
    assert!(setup.json["setup"]["ticket"].is_string(), "{}", setup.body);
    let list = server.send("GET", "/admin/v1/users", &headers, "").await?;
    let output = list.json["output"].as_str().unwrap_or_default();
    assert!(
        output.contains("alice") && output.contains("bob"),
        "{output}"
    );
    for (action, says) in [
        ("disable", "Disabled user bob"),
        ("enable", "Enabled user bob"),
        ("unlock", "Cleared the sign-in lock on bob"),
        ("reset-password", "Reset the password of bob"),
        ("reset-totp", "Cleared the authenticator of bob"),
    ] {
        let reply = server
            .post(
                &format!("/admin/v1/users/bob/{action}"),
                &headers,
                &json!({}),
            )
            .await?;
        assert_eq!(reply.status, 200, "{action}: {}", reply.body);
        assert!(
            reply.json["output"]
                .as_str()
                .unwrap_or_default()
                .contains(says),
            "{action}"
        );
    }
    let missing = server
        .post("/admin/v1/users/nobody/disable", &headers, &json!({}))
        .await?;
    assert_eq!(missing.json["error"]["code"], "not_found");
    let remove = server
        .post("/admin/v1/users/bob/remove", &headers, &json!({}))
        .await?;
    assert_eq!(
        (remove.status, remove.json["error"]["code"].as_str()),
        (404, Some("not_found"))
    );
    let audit = server.audit()?;
    assert!(audit.contains(&(
        "admin:users.create".into(),
        "ok".into(),
        "alice".into(),
        Some("alice".into())
    )));
    assert!(
        audit
            .iter()
            .any(|r| r.0 == "admin:users.reset_totp" && r.1 == "ok")
    );
    server.stop().await
}

#[tokio::test]
async fn the_last_user_who_can_sign_in_cannot_be_disabled_or_reset_remotely() -> TestResult<()> {
    let server = start(&["alice", "bob"]).await?;
    let (_, done) = server.set_up("alice", PASSWORD).await?;
    let headers = Server::user_headers(&done);
    // Bob has not set up an authenticator, so alice is the only one who can
    // sign in. Disabling herself and resetting her own authenticator are
    // refused first as changes to herself (JD-148 AMD02-D-03).
    for (action, why) in [
        (
            "disable",
            "you cannot disable yourself; another admin must do it",
        ),
        ("reset-password", "last user who can sign in"),
        (
            "reset-totp",
            "you cannot reset your own authenticator; another admin must do it",
        ),
    ] {
        let reply = server
            .post(
                &format!("/admin/v1/users/alice/{action}"),
                &headers,
                &json!({}),
            )
            .await?;
        assert_eq!(reply.status, 400, "{action}");
        assert!(reply.body.contains(why), "{action}: {}", reply.body);
    }
    let still = server.send("GET", "/admin/v1/me", &headers, "").await?;
    assert_eq!(still.status, 200);
    server.stop().await
}

#[tokio::test]
async fn admin_tokens_cannot_manage_users_and_their_replies_are_marked_deprecated() -> TestResult<()>
{
    let server = start(&["alice"]).await?;
    let token = format!(
        "Authorization: Bearer {}\r\nJoeDocs-Session: {}\r\n",
        server.token, server.token_session
    );
    for (method, path) in [
        ("GET", "/admin/v1/users"),
        ("POST", "/admin/v1/users/alice/disable"),
    ] {
        let reply = server.send(method, path, &token, "{}").await?;
        assert_eq!(reply.status, 403, "{path}");
        assert_eq!(reply.json["error"]["code"], "user_required");
    }
    let created = server
        .post("/admin/v1/users", &token, &json!({"name": "eve"}))
        .await?;
    assert_eq!(created.json["error"]["code"], "user_required");
    let status = server.send("GET", "/admin/v1/status", &token, "").await?;
    assert_eq!(status.status, 200);
    let head = status.head.to_lowercase();
    assert!(head.contains("deprecation: @1794441600"), "{head}");
    assert!(head.contains("rel=\"deprecation\""), "{head}");
    let (_, done) = server.set_up("alice", PASSWORD).await?;
    let user = server
        .send("GET", "/admin/v1/status", &Server::user_headers(&done), "")
        .await?;
    assert!(
        !user.head.to_lowercase().contains("deprecation:"),
        "{}",
        user.head
    );
    server.stop().await
}

#[tokio::test]
async fn switching_token_login_off_refuses_every_admin_token_request() -> TestResult<()> {
    let server = start_with(&["alice"], false).await?;
    let token = format!(
        "Authorization: Bearer {}\r\nJoeDocs-Session: {}\r\n",
        server.token, server.token_session
    );
    let status = server.send("GET", "/admin/v1/status", &token, "").await?;
    assert_eq!(status.status, 401);
    assert!(status.body.contains("admin.token_login"), "{}", status.body);
    let login = server
        .post(
            "/admin/v1/session",
            &format!("Authorization: Bearer {}\r\n", server.token),
            &json!({"code": "123456"}),
        )
        .await?;
    assert_eq!(login.status, 401);
    assert!(login.body.contains("admin.token_login"), "{}", login.body);
    // Users are not affected.
    let (_, done) = server.set_up("alice", PASSWORD).await?;
    let user = server
        .send("GET", "/admin/v1/status", &Server::user_headers(&done), "")
        .await?;
    assert_eq!(user.status, 200);
    server.stop().await
}

#[tokio::test]
async fn the_audit_json_names_the_user_of_a_users_calls_only() -> TestResult<()> {
    let server = start(&["alice"]).await?;
    let (_, done) = server.set_up("alice", PASSWORD).await?;
    let headers = Server::user_headers(&done);
    let read = server
        .send("GET", "/admin/v1/audit?limit=100", &headers, "")
        .await?;
    assert_eq!(read.status, 200, "{}", read.body);
    let items = read.json["items"].as_array().ok_or("no items")?;
    let setup = items
        .iter()
        .find(|i| i["tool"] == "admin:auth.setup")
        .ok_or("no setup row")?;
    assert_eq!(setup["user"], "alice");
    let token = format!(
        "Authorization: Bearer {}\r\nJoeDocs-Session: {}\r\n",
        server.token, server.token_session
    );
    server.send("GET", "/admin/v1/status", &token, "").await?;
    let read = server
        .send("GET", "/admin/v1/audit?limit=100", &headers, "")
        .await?;
    let items = read.json["items"].as_array().ok_or("no items")?;
    let by_token = items
        .iter()
        .find(|i| i["tool"] == "admin:status" && i["key_name"] == "ops")
        .ok_or("no token row")?;
    assert!(by_token.get("user").is_none(), "{by_token}");
    server.stop().await
}

// --- JD-148 STEP-06: roles over the admin API ---------------------------------

#[expect(dead_code, reason = "these tests use only the MCP client helpers")]
mod common;

/// Alice, a global admin, and Bob with `bob` as his global role and,
/// when given, `on_joedocs` on project `joedocs`; project `hideaway`
/// (hidden from Bob unless he is an admin) with document HW-1 and an
/// archived HW-2, and JD-1 in `joedocs`. Both are signed in.
async fn start_roles(
    bob: joedocs::store::GlobalRole,
    on_joedocs: Option<joedocs::store::Role>,
) -> TestResult<(Server, String, String)> {
    use joedocs::store::{Actor, NewDocument, Role};
    let server = start_custom(&["alice", "bob"], true, move |store| {
        store.add_project("hideaway", "HW", None)?;
        let actor = Actor::new("agent", "test");
        for (project, title) in [
            ("joedocs", "Rollout"),
            ("hideaway", "Zebra plan"),
            ("hideaway", "Old"),
        ] {
            store.create(
                &actor,
                NewDocument {
                    project: project.into(),
                    doc_type: Some("notes".into()),
                    title: title.into(),
                    content: "Text.\n".into(),
                    ..NewDocument::default()
                },
            )?;
        }
        store.archive(&actor, "HW-2", "done")?;
        store.set_user_role("bob", bob)?;
        if bob != joedocs::store::GlobalRole::Admin {
            store.set_project_role("test", "hideaway", "bob", Some(Role::NoAccess))?;
            if on_joedocs.is_some() {
                store.set_project_role("test", "joedocs", "bob", on_joedocs)?;
            }
        }
        Ok(())
    })
    .await?;
    let (_, alice) = server.set_up("alice", PASSWORD).await?;
    let (_, bob) = server.set_up("bob", PASSWORD).await?;
    Ok((
        server,
        Server::user_headers(&alice),
        Server::user_headers(&bob),
    ))
}

/// The text a text route printed.
fn output(reply: &Reply) -> &str {
    reply.json["output"].as_str().unwrap_or_default()
}

/// Whether `reply` is the refusal for a role (JD-148 D-08).
fn role_required(reply: &Reply) -> bool {
    reply.status == 403
        && reply.json["error"]["code"] == "role_required"
        && reply.json["error"]["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("This needs "))
}

#[tokio::test]
async fn a_readers_reads_leave_out_a_hidden_project_and_its_documents() -> TestResult<()> {
    let (server, _, bob) = start_roles(joedocs::store::GlobalRole::Reader, None).await?;
    let projects = server.send("GET", "/admin/v1/projects", &bob, "").await?;
    assert_eq!(projects.status, 200, "{}", projects.body);
    assert!(output(&projects).contains("joedocs"), "{}", projects.body);
    assert!(!output(&projects).contains("hideaway"), "{}", projects.body);
    let listed = server
        .send("GET", "/admin/v1/documents?project=joedocs", &bob, "")
        .await?;
    assert_eq!(listed.status, 200, "{}", listed.body);
    for path in [
        "/admin/v1/documents?project=hideaway",
        "/admin/v1/documents/HW-1",
        "/admin/v1/documents/HW-1/history",
        "/admin/v1/archive?project=hideaway",
    ] {
        let hidden = server.send("GET", path, &bob, "").await?;
        assert_eq!(
            (hidden.status, hidden.json["error"]["code"].as_str()),
            (404, Some("not_found")),
            "{path}: {}",
            hidden.body
        );
    }
    let found = server
        .post("/admin/v1/search", &bob, &json!({"query": "zebra"}))
        .await?;
    assert_eq!(found.status, 200, "{}", found.body);
    assert_eq!(found.json["total"], 0, "{}", found.body);
    // Nor does a quick link name one (JD-164 D-14), in one project or all.
    for (id, project) in [("HW-1", "*"), ("HW-99", "*"), ("HW-1", "joedocs")] {
        let found = server
            .post(
                "/admin/v1/search",
                &bob,
                &json!({"query": format!("(({id}))"), "project": project}),
            )
            .await?;
        assert_eq!(
            found.json["target"],
            json!({"document_id": id, "missing": format!("No document {id}")}),
            "{}",
            found.body
        );
    }
    // An approval's link says which one (JD-173 AMD01-REQ-12).
    let found = server
        .post("/admin/v1/search", &bob, &json!({"query": "((jd-1-a9))"}))
        .await?;
    assert_eq!(
        found.json["target"],
        json!({"document_id": "JD-1", "approval": "JD-1-A9",
            "missing": "JD-1 has no approval A9"}),
        "{}",
        found.body
    );
    // Nor does a filter in the text (JD-168 D-13): as unknown as none.
    for name in ["hideaway", "nowhere"] {
        let query = json!({"query": format!("zebra project:{name}")});
        let refused = server.post("/admin/v1/search", &bob, &query).await?;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(
            refused.json["error"]["message"],
            json!(format!(
                "invalid query: no project \"{name}\". Projects: joedocs. To search for the \
                 words, put \"project:{name}\" in quotes"
            ))
        );
    }
    let query = json!({"query": "project:joedocs type:home"});
    let found = server.post("/admin/v1/search", &bob, &query).await?;
    assert_eq!(found.status, 200, "{}", found.body);
    let archive = server.send("GET", "/admin/v1/archive", &bob, "").await?;
    assert!(!output(&archive).contains("HW-2"), "{}", archive.body);
    server.stop().await
}

#[tokio::test]
async fn a_role_without_the_capability_is_refused_role_required() -> TestResult<()> {
    let (server, _, bob) = start_roles(joedocs::store::GlobalRole::Writer, None).await?;
    for (method, path, body) in [
        (
            "POST",
            "/admin/v1/projects",
            json!({"name": "more", "key": "MO"}),
        ),
        ("GET", "/admin/v1/users", json!({})),
        (
            "POST",
            "/admin/v1/users/alice/role",
            json!({"role": "reader"}),
        ),
        ("GET", "/admin/v1/keys", json!({})),
        ("POST", "/admin/v1/keys/agent/rotate", json!({})),
        ("GET", "/admin/v1/audit", json!({})),
        ("GET", "/admin/v1/status", json!({})),
        (
            "POST",
            "/admin/v1/projects/joedocs/title",
            json!({"title": "T"}),
        ),
        ("GET", "/admin/v1/projects/joedocs/roles", json!({})),
        ("POST", "/admin/v1/documents/JD-1/convert", json!({})),
        (
            "POST",
            "/admin/v1/keys/agent/grants",
            json!({"grants": ["joedocs:read"]}),
        ),
    ] {
        let reply = server.send(method, path, &bob, &body.to_string()).await?;
        assert!(role_required(&reply), "{method} {path}: {}", reply.body);
    }
    let audit = server.audit()?;
    assert!(
        audit
            .iter()
            .any(|r| r.0 == "admin:projects.add" && r.1 == "role_required"),
        "{audit:?}"
    );
    // A writer reads and restores in their projects.
    let doc = server
        .send("GET", "/admin/v1/documents/JD-1", &bob, "")
        .await?;
    assert_eq!(doc.status, 200, "{}", doc.body);
    server.stop().await
}

/// Bob, an admin of `joedocs` with `on_hideaway` on `hideaway`, and for a
/// file to move JD-2 in `joedocs` and HW-3 in `hideaway`, both multi-file
/// with the file `notes` (HW-4 the same, archived): the server and Bob's
/// headers.
async fn start_moves(on_hideaway: joedocs::store::Role) -> TestResult<(Server, String)> {
    use joedocs::store::{Actor, GlobalRole, NewDocument, NewFile, Role};
    let server = start_custom(&["alice", "bob"], true, move |store| {
        store.add_project("hideaway", "HW", None)?;
        let actor = Actor::new("agent", "test");
        for (project, title, multifile) in [
            ("joedocs", "Rollout", false),
            ("joedocs", "Items", true),
            ("hideaway", "Zebra plan", false),
            ("hideaway", "Old", false),
            ("hideaway", "Zebra items", true),
            ("hideaway", "Old items", true),
        ] {
            let made = store.create(
                &actor,
                NewDocument {
                    project: project.into(),
                    title: title.into(),
                    content: "Text.\n".into(),
                    multifile,
                    ..NewDocument::default()
                },
            )?;
            if multifile {
                store.create_file(
                    &actor,
                    &NewFile {
                        document_id: made.id,
                        file: "notes".into(),
                        content: "Text.\n".into(),
                        ..NewFile::default()
                    },
                )?;
            }
        }
        store.archive(&actor, "HW-2", "done")?;
        store.archive(&actor, "HW-4", "done")?;
        store.set_user_role("bob", GlobalRole::Reader)?;
        store.set_project_role("test", "joedocs", "bob", Some(Role::Admin))?;
        store.set_project_role("test", "hideaway", "bob", Some(on_hideaway))?;
        Ok(())
    })
    .await?;
    let (_, bob) = server.set_up("bob", PASSWORD).await?;
    Ok((server, Server::user_headers(&bob)))
}

#[tokio::test]
async fn a_file_joins_only_a_document_its_mover_may_write_to() -> TestResult<()> {
    use joedocs::store::Role;
    let body = json!({"file": "notes", "to": "HW-3", "as": "moved"});
    for (role, allowed) in [
        (Role::Reader, false),
        (Role::CommentOnly, false),
        (Role::Writer, true),
        (Role::Admin, true),
    ] {
        let (server, bob) = start_moves(role).await?;
        let reply = server
            .post("/admin/v1/documents/JD-2/files/move", &bob, &body)
            .await?;
        if allowed {
            assert_eq!(reply.status, 200, "{role:?}: {}", reply.body);
            assert!(
                output(&reply).starts_with("Moved notes from JD-2 (now revision 3) to HW-3"),
                "{role:?}: {}",
                reply.body
            );
        } else {
            assert!(role_required(&reply), "{role:?}: {}", reply.body);
            assert_eq!(
                reply.json["error"]["message"],
                "This needs the writer role or above on project hideaway."
            );
            // Nothing moved: the same call finds the file where it was.
            let still = server
                .send("GET", "/admin/v1/documents/JD-2?part=notes", &bob, "")
                .await?;
            assert_eq!(still.status, 200, "{role:?}: {}", still.body);
            let audit = server.audit()?;
            assert!(
                audit
                    .iter()
                    .any(|r| r.0 == "admin:document.move_file" && r.1 == "role_required"),
                "{audit:?}"
            );
        }
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_move_answers_for_a_hidden_document_as_for_a_missing_one() -> TestResult<()> {
    let (server, bob) = start_moves(joedocs::store::Role::NoAccess).await?;
    for (source, file, new) in [
        ("JD-2", "notes", "moved"),
        ("JD-2", "notes", "notes"),
        ("JD-2", "notes", "../out"),
        ("JD-2", "none", "moved"),
        ("JD-2", "Items", "moved"),
        ("JD-1", "notes", "moved"),
    ] {
        for links in [false, true] {
            let mut replies = Vec::new();
            for to in ["HW-99", "HW-3", "HW-4", "HW-1", "HW-2"] {
                let body = json!({"file": file, "to": to, "as": new, "rewrite_links": links});
                let path = format!("/admin/v1/documents/{source}/files/move");
                let reply = server.post(&path, &bob, &body).await?;
                replies.push((to, reply.status, reply.body.replace(to, "ID")));
            }
            let (_, status, body) = replies.remove(0);
            assert!(matches!(status, 400 | 404), "{source} {file}: {body}");
            for (to, hidden, text) in replies {
                assert_eq!(
                    (hidden, &text),
                    (status, &body),
                    "{source} {file} as {new} to {to}"
                );
            }
        }
    }
    server.stop().await
}

#[tokio::test]
async fn global_and_project_roles_are_set_over_the_admin_api() -> TestResult<()> {
    let (server, alice, _) = start_roles(joedocs::store::GlobalRole::Reader, None).await?;
    let set = server
        .post(
            "/admin/v1/users/bob/role",
            &alice,
            &json!({"role": "writer"}),
        )
        .await?;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(output(&set), "Set the global role of bob to writer.\n");
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let header = output(&users).lines().next().unwrap_or_default();
    assert_eq!(
        header.split_whitespace().rev().nth(1),
        Some("ROLE"),
        "{header}"
    );
    let created = server
        .post(
            "/admin/v1/users/carl/create",
            &alice,
            &json!({"role": "reader"}),
        )
        .await?;
    assert_eq!(created.status, 200, "{}", created.body);
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let carl = output(&users)
        .lines()
        .find(|l| l.starts_with("carl"))
        .unwrap_or_default();
    assert_eq!(
        carl.split_whitespace().rev().nth(1),
        Some("reader"),
        "{carl}"
    );
    let bad = server
        .post("/admin/v1/users/bob/role", &alice, &json!({"role": "boss"}))
        .await?;
    assert_eq!(
        bad.json["error"]["code"], "invalid_argument",
        "{}",
        bad.body
    );
    // The last active global admin keeps the role.
    let last = server
        .post(
            "/admin/v1/users/alice/role",
            &alice,
            &json!({"role": "reader"}),
        )
        .await?;
    assert_eq!(
        last.json["error"]["code"], "invalid_argument",
        "{}",
        last.body
    );
    let role = server
        .post(
            "/admin/v1/projects/joedocs/roles",
            &alice,
            &json!({"user": "bob", "role": "comment_only"}),
        )
        .await?;
    assert_eq!(role.status, 200, "{}", role.body);
    assert_eq!(
        output(&role),
        "Set the role of bob on joedocs to comment_only.\n"
    );
    let roles = server
        .send("GET", "/admin/v1/projects/joedocs/roles", &alice, "")
        .await?;
    let bob_row = output(&roles)
        .lines()
        .find(|l| l.starts_with("bob"))
        .unwrap_or_default();
    assert!(bob_row.contains("comment_only"), "{}", roles.body);
    assert!(
        !output(&roles).contains("alice"),
        "a global admin is not listed"
    );
    let cleared = server
        .post(
            "/admin/v1/projects/joedocs/roles",
            &alice,
            &json!({"user": "bob", "role": null}),
        )
        .await?;
    assert_eq!(
        output(&cleared),
        "Cleared the role of bob on joedocs; their global role (writer) applies.\n"
    );
    let audit = server.audit()?;
    for tool in [
        "admin:users.role",
        "admin:projects.role",
        "admin:projects.roles",
    ] {
        assert!(audit.iter().any(|r| r.0 == tool && r.1 == "ok"), "{tool}");
    }
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_sets_project_roles_as_a_global_admin() -> TestResult<()> {
    let (server, _, _) = start_roles(joedocs::store::GlobalRole::Reader, None).await?;
    // An admin token is a global admin (REQ-12).
    let token = format!(
        "Authorization: Bearer {}\r\nJoeDocs-Session: {}\r\n",
        server.token, server.token_session
    );
    let by_token = server
        .post(
            "/admin/v1/projects/joedocs/roles",
            &token,
            &json!({"user": "bob", "role": "reader"}),
        )
        .await?;
    assert_eq!(by_token.status, 200, "{}", by_token.body);
    assert_eq!(
        output(&by_token),
        "Set the role of bob on joedocs to reader.\n"
    );
    server.stop().await
}

#[tokio::test]
async fn a_project_admin_grants_keys_on_their_project_only() -> TestResult<()> {
    use joedocs::store::{GlobalRole, Role};
    let (server, _, bob) = start_roles(GlobalRole::Reader, Some(Role::Admin)).await?;
    let keys = server
        .send("GET", "/admin/v1/projects/joedocs/keys", &bob, "")
        .await?;
    assert_eq!(keys.status, 200, "{}", keys.body);
    assert!(
        output(&keys)
            .lines()
            .any(|l| l.starts_with("agent") && l.contains("write")),
        "{}",
        keys.body
    );
    let available = server
        .send(
            "GET",
            "/admin/v1/projects/joedocs/keys?available=true",
            &bob,
            "",
        )
        .await?;
    assert_eq!(
        output(&available),
        "Every live API key has a grant on joedocs.\n"
    );
    let grant = server
        .post(
            "/admin/v1/keys/agent/grants",
            &bob,
            &json!({"grants": ["joedocs:read"]}),
        )
        .await?;
    assert_eq!(grant.status, 200, "{}", grant.body);
    // Another project: hidden from him, so missing; a key's own actions
    // stay the global admin's.
    let other = server
        .post(
            "/admin/v1/keys/agent/grants",
            &bob,
            &json!({"grants": ["hideaway:read"]}),
        )
        .await?;
    assert_eq!(other.json["error"]["code"], "not_found", "{}", other.body);
    for path in ["/admin/v1/keys/agent/rotate", "/admin/v1/keys/agent/revoke"] {
        let refused = server.post(path, &bob, &json!({})).await?;
        assert!(role_required(&refused), "{path}: {}", refused.body);
    }
    let ungrant = server
        .post(
            "/admin/v1/keys/agent/ungrant",
            &bob,
            &json!({"projects": ["joedocs"]}),
        )
        .await?;
    assert_eq!(ungrant.status, 200, "{}", ungrant.body);
    let keys = server
        .send("GET", "/admin/v1/projects/joedocs/keys", &bob, "")
        .await?;
    assert_eq!(output(&keys), "No API key is granted joedocs.\n");
    server.stop().await
}

#[tokio::test]
async fn a_key_made_by_a_user_later_set_to_no_access_still_writes_over_mcp() -> TestResult<()> {
    let (server, alice, bob) = start_roles(joedocs::store::GlobalRole::Admin, None).await?;
    let made = server
        .post(
            "/admin/v1/keys",
            &bob,
            &json!({"name": "bobs-key", "grants": ["joedocs:write"]}),
        )
        .await?;
    assert_eq!(made.status, 200, "{}", made.body);
    let token = last_line(&made);
    let set = server
        .post(
            "/admin/v1/users/bob/role",
            &alice,
            &json!({"role": "no_access"}),
        )
        .await?;
    assert_eq!(set.status, 200, "{}", set.body);
    // Bob sees nothing now; his key is unchanged (REQ-13).
    let projects = server.send("GET", "/admin/v1/projects", &bob, "").await?;
    assert_eq!(output(&projects), "No projects.\n");
    let client = common::connect(&format!("http://{}/mcp", server.addr), &token).await?;
    let created = common::ok(
        &client,
        "new_document",
        json!({"project": "joedocs", "type": "notes", "title": "Written by the key", "content": "Hi.\n"}),
    )
    .await?;
    assert_eq!(created["document_id"], "JD-2", "{created}");
    client.cancel().await?;
    server.stop().await
}

// --- JD-148 amendment 01 ----------------------------------------------------

/// The names `GET /admin/v1/users` lists.
async fn user_names(server: &Server, headers: &str) -> TestResult<Vec<String>> {
    let users = server.send("GET", "/admin/v1/users", headers, "").await?;
    Ok(output(&users)
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
        .collect())
}

#[tokio::test]
async fn a_role_that_is_not_a_global_role_string_creates_and_changes_nobody() -> TestResult<()> {
    let (server, alice, _) = start_roles(joedocs::store::GlobalRole::Reader, None).await?;
    let malformed = [
        json!({"role": null}),
        json!({"role": true}),
        json!({"role": 1}),
        json!({"role": ["reader"]}),
        json!({"role": {"name": "reader"}}),
        json!({"role": "boss"}),
        json!({}),
    ];
    for body in &malformed {
        let refused = server
            .post("/admin/v1/users/carl/create", &alice, body)
            .await?;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert_eq!(refused.json["error"]["code"], "invalid_argument", "{body}");
        assert!(
            !user_names(&server, &alice)
                .await?
                .contains(&"carl".to_owned()),
            "{body} created carl"
        );
        let unchanged = server
            .post("/admin/v1/users/bob/role", &alice, body)
            .await?;
        assert_eq!(unchanged.status, 400, "{body}: {}", unchanged.body);
        assert_eq!(
            unchanged.json["error"]["code"], "invalid_argument",
            "{body}"
        );
    }
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let bob = output(&users)
        .lines()
        .find(|l| l.starts_with("bob"))
        .unwrap_or_default()
        .to_owned();
    assert_eq!(bob.split_whitespace().rev().nth(1), Some("reader"), "{bob}");
    // The old route keeps its meaning (a global admin), and refuses a role.
    let with_role = server
        .post(
            "/admin/v1/users",
            &alice,
            &json!({"name": "dora", "role": "reader"}),
        )
        .await?;
    assert_eq!(with_role.status, 400, "{}", with_role.body);
    assert_eq!(with_role.json["error"]["code"], "invalid_argument");
    assert!(
        with_role.json["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("/admin/v1/users/{name}/create"),
        "{}",
        with_role.body
    );
    assert!(
        !user_names(&server, &alice)
            .await?
            .contains(&"dora".to_owned())
    );
    // A valid role on the new route creates the user with it.
    let created = server
        .post(
            "/admin/v1/users/carl/create",
            &alice,
            &json!({"role": "reader"}),
        )
        .await?;
    assert_eq!(created.status, 200, "{}", created.body);
    assert!(
        output(&created).starts_with("Created user carl."),
        "{}",
        created.body
    );
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let carl = output(&users)
        .lines()
        .find(|l| l.starts_with("carl"))
        .unwrap_or_default()
        .to_owned();
    assert_eq!(
        carl.split_whitespace().rev().nth(1),
        Some("reader"),
        "{carl}"
    );
    let audit = server.audit()?;
    assert!(
        audit
            .iter()
            .any(|r| r.0 == "admin:users.create" && r.1 == "ok"),
        "{audit:?}"
    );
    // Without a role, the old route still makes a global admin (D-02).
    let admin = server
        .post("/admin/v1/users", &alice, &json!({"name": "erin"}))
        .await?;
    assert_eq!(admin.status, 200, "{}", admin.body);
    server.stop().await
}

#[tokio::test]
async fn grant_replies_name_only_the_callers_projects() -> TestResult<()> {
    use joedocs::store::{GlobalRole, Role};
    let (server, alice, bob) = start_roles(GlobalRole::Reader, Some(Role::Admin)).await?;
    // A global admin's reply is unchanged: every grant.
    let all = server
        .post(
            "/admin/v1/keys/agent/grants",
            &alice,
            &json!({"grants": ["hideaway:read"]}),
        )
        .await?;
    assert_eq!(all.status, 200, "{}", all.body);
    assert_eq!(
        output(&all),
        "API key agent grants: hideaway:read, joedocs:write\n"
    );
    let grant = server
        .post(
            "/admin/v1/keys/agent/grants",
            &bob,
            &json!({"grants": ["joedocs:read"]}),
        )
        .await?;
    assert_eq!(grant.status, 200, "{}", grant.body);
    assert_eq!(output(&grant), "API key agent grants: joedocs:read\n");
    let ungrant = server
        .post(
            "/admin/v1/keys/agent/ungrant",
            &bob,
            &json!({"projects": ["joedocs"]}),
        )
        .await?;
    assert_eq!(ungrant.status, 200, "{}", ungrant.body);
    assert_eq!(output(&ungrant), "API key agent grants: none\n");
    assert!(!ungrant.body.contains("hideaway"), "{}", ungrant.body);
    // The hidden project's grant is still there.
    let keys = server.send("GET", "/admin/v1/keys", &alice, "").await?;
    assert!(
        output(&keys)
            .lines()
            .any(|l| l.starts_with("agent") && l.contains("hideaway:read")),
        "{}",
        keys.body
    );
    // A project admin's empty list stays an argument error.
    for (path, body) in [
        ("/admin/v1/keys/agent/grants", json!({"grants": []})),
        ("/admin/v1/keys/agent/ungrant", json!({"projects": []})),
    ] {
        let empty = server.post(path, &bob, &body).await?;
        assert_eq!(empty.status, 400, "{path}: {}", empty.body);
    }
    server.stop().await
}

#[tokio::test]
async fn an_empty_grant_list_from_someone_who_administers_no_project_is_a_role_refusal()
-> TestResult<()> {
    let (server, _, bob) = start_roles(joedocs::store::GlobalRole::Reader, None).await?;
    for (path, body) in [
        ("/admin/v1/keys/agent/grants", json!({"grants": []})),
        ("/admin/v1/keys/agent/grants", json!({})),
        ("/admin/v1/keys/agent/ungrant", json!({"projects": []})),
        ("/admin/v1/keys/agent/ungrant", json!({})),
    ] {
        let refused = server.post(path, &bob, &body).await?;
        assert!(role_required(&refused), "{path} {body}: {}", refused.body);
    }
    server.stop().await
}

#[tokio::test]
async fn a_remote_reset_of_the_last_active_global_admin_waits_for_another() -> TestResult<()> {
    // Alice is the only active global admin; Bob, an enrolled reader, can
    // sign in, so the last-sign-in-user rule does not apply.
    let (server, alice, bob) = start_roles(joedocs::store::GlobalRole::Reader, None).await?;
    // Her own authenticator is refused first as a change to herself
    // (JD-148 AMD02-D-03); her own password is hers to reset, but not as
    // the last active global admin.
    for (action, why) in [
        (
            "reset-password",
            "cannot reset the password of user alice, the last active global admin",
        ),
        (
            "reset-totp",
            "you cannot reset your own authenticator; another admin must do it",
        ),
    ] {
        let refused = server
            .post(
                &format!("/admin/v1/users/alice/{action}"),
                &alice,
                &json!({}),
            )
            .await?;
        assert_eq!(refused.status, 400, "{action}: {}", refused.body);
        assert_eq!(refused.json["error"]["code"], "invalid_argument");
        let message = refused.json["error"]["message"]
            .as_str()
            .unwrap_or_default();
        assert!(message.contains(why), "{action}: {message}");
    }
    // Making Bob a global admin clears his project role on hideaway, and
    // says so.
    let promoted = server
        .post(
            "/admin/v1/users/bob/role",
            &alice,
            &json!({"role": "admin"}),
        )
        .await?;
    assert_eq!(promoted.status, 200, "{}", promoted.body);
    assert_eq!(
        output(&promoted),
        "Set the global role of bob to admin. Cleared their 1 project role: a global admin is an admin of every project.\n"
    );
    // Now another global admin, Bob, resets it.
    let reset = server
        .post("/admin/v1/users/alice/reset-totp", &bob, &json!({}))
        .await?;
    assert_eq!(reset.status, 200, "{}", reset.body);
    server.stop().await
}

#[tokio::test]
async fn a_users_email_is_set_and_cleared_over_the_admin_api_by_global_admins_only()
-> TestResult<()> {
    let (server, alice, bob) = start_roles(joedocs::store::GlobalRole::Writer, None).await?;
    let path = "/admin/v1/users/bob/email";
    let set = server
        .post(path, &alice, &json!({"email": "bob@example.com"}))
        .await?;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(output(&set), "Set the email of bob to bob@example.com.\n");
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let listed = output(&users);
    let header = listed.lines().next().unwrap_or_default();
    assert!(header.trim_end().ends_with("EMAIL"), "{header}");
    let row = listed
        .lines()
        .find(|l| l.starts_with("bob"))
        .unwrap_or_default();
    assert!(row.trim_end().ends_with("bob@example.com"), "{row}");
    let cleared = server.post(path, &alice, &json!({"email": null})).await?;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(output(&cleared), "Cleared the email of bob.\n");
    // Any other shape, and an invalid email, change nothing.
    for body in [
        json!({}),
        json!({"email": 7}),
        json!({"email": ["bob@example.com"]}),
        json!({"mail": "bob@example.com"}),
        json!("bob@example.com"),
        json!({"email": "bob.example.com"}),
    ] {
        let refused = server.post(path, &alice, &body).await?;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert_eq!(refused.json["error"]["code"], "invalid_argument", "{body}");
    }
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let row = output(&users)
        .lines()
        .find(|l| l.starts_with("bob"))
        .unwrap_or_default()
        .to_owned();
    assert!(row.trim_end().ends_with('-'), "{row}");
    // Not a global admin: refused, and audited as the operation.
    let refused = server
        .post(
            "/admin/v1/users/alice/email",
            &bob,
            &json!({"email": "a@example.com"}),
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let audit = server.audit()?;
    assert!(
        audit
            .iter()
            .any(|r| r.0 == "admin:users.email" && r.1 == "ok"),
        "{audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|r| r.0 == "admin:users.email" && r.1 == "role_required"),
        "{audit:?}"
    );
    server.stop().await
}

/// Whether `reply` refuses a change a person may not make to themselves
/// (JD-148 AMD02-D-03).
fn refused_for_self(reply: &Reply, what: &str) -> bool {
    reply.status == 400
        && reply.json["error"]["code"] == "invalid_argument"
        && reply.json["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains(&format!("you cannot {what}; another admin must do it")))
}

#[tokio::test]
async fn a_person_cannot_change_their_own_roles_state_or_authenticator_over_the_admin_api()
-> TestResult<()> {
    // Alice and Bob are both global admins, so no last-admin rule applies.
    let (server, alice, bob) = start_roles(joedocs::store::GlobalRole::Admin, None).await?;
    for (action, body, what) in [
        (
            "role",
            json!({"role": "writer"}),
            "change your own global role",
        ),
        ("disable", json!({}), "disable yourself"),
        ("reset-totp", json!({}), "reset your own authenticator"),
    ] {
        let refused = server
            .post(&format!("/admin/v1/users/alice/{action}"), &alice, &body)
            .await?;
        assert!(
            refused_for_self(&refused, what),
            "{action}: {}",
            refused.body
        );
    }
    // Nothing changed: Alice is still a global admin who can sign in.
    let users = server.send("GET", "/admin/v1/users", &alice, "").await?;
    let row = output(&users)
        .lines()
        .find(|l| l.starts_with("alice"))
        .unwrap_or_default();
    assert!(
        row.contains("active") && row.split_whitespace().rev().nth(1) == Some("admin"),
        "{row}"
    );
    // A project admin may not set their own project role.
    let demoted = server
        .post(
            "/admin/v1/users/bob/role",
            &alice,
            &json!({"role": "writer"}),
        )
        .await?;
    assert_eq!(demoted.status, 200, "{}", demoted.body);
    let made = server
        .post(
            "/admin/v1/projects/joedocs/roles",
            &alice,
            &json!({"user": "bob", "role": "admin"}),
        )
        .await?;
    assert_eq!(made.status, 200, "{}", made.body);
    let refused = server
        .post(
            "/admin/v1/projects/joedocs/roles",
            &bob,
            &json!({"user": "bob", "role": null}),
        )
        .await?;
    assert!(
        refused_for_self(&refused, "change your own project role"),
        "{}",
        refused.body
    );
    // An admin token is not a person: it sets Bob's project role.
    let token = format!(
        "Authorization: Bearer {}\r\nJoeDocs-Session: {}\r\n",
        server.token, server.token_session
    );
    let by_token = server
        .post(
            "/admin/v1/projects/joedocs/roles",
            &token,
            &json!({"user": "bob", "role": "reader"}),
        )
        .await?;
    assert_eq!(by_token.status, 200, "{}", by_token.body);
    // Another user's are allowed.
    for action in ["reset-totp", "disable"] {
        let done = server
            .post(&format!("/admin/v1/users/bob/{action}"), &alice, &json!({}))
            .await?;
        assert_eq!(done.status, 200, "{action}: {}", done.body);
    }
    server.stop().await
}
