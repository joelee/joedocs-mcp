//! The remote admin API (`/admin/v1/`) served by `joedocs serve`: off by
//! default, admin token plus TOTP login, sessions that expire, lockout,
//! `Host`/`Origin` checks and one audit row per call.

use std::path::Path;
use std::sync::{Arc, Mutex};

use joedocs::Config;
use joedocs::clock::{Clock as _, FixedClock};
use joedocs::history::GitCli;
use joedocs::mcp::{AdminOptions, ServerOptions, Shared, serve};
use joedocs::store::{Paths, Settings, Store};
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::oneshot;

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Sends `request` on a new connection and reads the whole reply. The send
/// buffer is small, so a large body is still being written when the server
/// answers, as on a busy network.
///
/// The server refuses an oversized body, or a bad `Host`, without reading
/// the rest of the body, and closes the connection. Writing on then fails
/// with a broken pipe or a reset, and reading may end with a reset, but the
/// reply has already arrived: that is what a client sees, so it is the
/// reply returned here.
async fn exchange(addr: std::net::SocketAddr, request: &[u8]) -> TestResult<Vec<u8>> {
    let closed_early = |e: &std::io::Error| {
        matches!(
            e.kind(),
            std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
        )
    };
    let socket = TcpSocket::new_v4()?;
    socket.set_send_buffer_size(4096)?;
    let mut stream = socket.connect(addr).await?;
    if let Err(e) = stream.write_all(request).await
        && !closed_early(&e)
    {
        return Err(e.into());
    }
    let mut raw = Vec::new();
    if let Err(e) = stream.read_to_end(&mut raw).await
        && (raw.is_empty() || !closed_early(&e))
    {
        return Err(e.into());
    }
    Ok(raw)
}

struct Server {
    dir: TempDir,
    addr: std::net::SocketAddr,
    clock: Arc<FixedClock>,
    token: String,
    secret: Vec<u8>,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn start(admin: bool) -> TestResult<Server> {
    start_with(admin, Config::default()).await
}

async fn start_with(admin: bool, config: Config) -> TestResult<Server> {
    start_seeded(admin, config, |_| Ok(())).await
}

/// [`start_with`], with `seed` run on the store before the server starts.
async fn start_seeded(
    admin: bool,
    config: Config,
    seed: impl FnOnce(&mut Store) -> TestResult<()>,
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
    seed(&mut store)?;
    let created = store.create_admin_token("laptop", &joedocs::auth::OsRandom)?;
    let secret =
        joedocs::totp::base32_decode(created.totp_secret.expose_secret()).ok_or("bad base32")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut options = ServerOptions::from_config(&config);
    if admin {
        options.admin = Some(AdminOptions {
            session_hours: 8,
            config_file: None,
        });
    }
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
        token: created.token.expose_secret().to_owned(),
        secret,
        stop: Some(stop),
        task,
    })
}

struct Response {
    status: u16,
    head: String,
    json: Value,
    /// The body as text, for replies that are not JSON.
    text: String,
}

impl Server {
    fn code(&self) -> String {
        let step = joedocs::totp::step_at(self.clock.now().as_second());
        joedocs::totp::code(&self.secret, step)
    }

    /// Sends `method path` with extra header lines and an optional JSON body.
    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &str,
        body: &str,
    ) -> TestResult<Response> {
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n{headers}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            self.addr.port(),
            body.len()
        );
        let raw = exchange(self.addr, request.as_bytes()).await?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").ok_or("no header end")?;
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        let json = serde_json::from_str(body).unwrap_or(Value::Null);
        Ok(Response {
            status,
            head: head.to_owned(),
            json,
            text: body.to_owned(),
        })
    }

    fn auth(&self, session: Option<&str>) -> String {
        let session = session.map_or_else(String::new, |s| format!("JoeDocs-Session: {s}\r\n"));
        format!("Authorization: Bearer {}\r\n{session}", self.token)
    }

    async fn login(&self) -> TestResult<String> {
        let response = self
            .send(
                "POST",
                "/admin/v1/session",
                &self.auth(None),
                &format!(r#"{{"code":"{}"}}"#, self.code()),
            )
            .await?;
        assert_eq!(response.status, 200, "{:?}", response.json);
        // Both of the session's ends (JD-148 REQ-10).
        let ends = ["expires_at", "idle_expires_at"].map(|k| response.json[k].as_str());
        assert!(
            matches!(ends, [Some(latest), Some(unused)] if unused <= latest),
            "{:?}",
            response.json
        );
        Ok(response.json["session"]
            .as_str()
            .ok_or("no session")?
            .to_owned())
    }

    fn audit(&self) -> TestResult<Vec<(String, String)>> {
        let conn = rusqlite::Connection::open(self.dir.path().join("state/joedocs.db"))?;
        let mut stmt = conn.prepare(
            "SELECT tool, outcome FROM audit_log WHERE tool LIKE 'admin:%' ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    async fn stop(mut self) -> TestResult<()> {
        if let Some(stop) = self.stop.take() {
            stop.send(()).ok();
        }
        (&mut self.task).await??;
        Ok(())
    }
}

/// Captures every log line written while the test runs.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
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

#[tokio::test]
async fn the_admin_api_is_off_by_default() -> TestResult<()> {
    let server = start(false).await?;
    let response = server
        .send("GET", "/admin/v1/status", &server.auth(None), "")
        .await?;
    assert_eq!(response.status, 404);
    let response = server
        .send(
            "POST",
            "/admin/v1/session",
            &server.auth(None),
            &format!(r#"{{"code":"{}"}}"#, server.code()),
        )
        .await?;
    assert_eq!(response.status, 404);
    assert_eq!(server.audit()?, Vec::new());
    server.stop().await
}

#[tokio::test]
async fn check_reads_the_themes_directory_again() -> TestResult<()> {
    let themes = TempDir::new()?;
    let mut config = Config::default();
    config.admin.web_themes_dir = themes.path().to_owned();
    let server = start_with(true, config).await?;
    let session = server.login().await?;
    let check = server
        .send("GET", "/admin/v1/check", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(check.json["problems"], 0, "{}", check.text);
    // A file added after the start would stop the next one.
    std::fs::write(themes.path().join("dim.css"), "color-scheme: dark;\n")?;
    let check = server
        .send("GET", "/admin/v1/check", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(check.json["problems"], 1, "{}", check.text);
    let output = check.json["output"].as_str().unwrap_or_default();
    assert!(
        output.starts_with(&format!(
            "Theme problems (the server does not start):\n  {}: no `--oc-background` colour\n",
            themes.path().join("dim.css").display()
        )),
        "{output}"
    );
    server.stop().await
}

#[tokio::test]
async fn configuration_warnings_are_logged_and_reported_by_check_and_status() -> TestResult<()> {
    let logs = Logs::default();
    let writer = logs.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let mut config = Config::default();
    config.documents.closed_statuses = Vec::new();
    let server = start_with(true, config).await?;
    let warning =
        "documents.closed_statuses: is empty; the default is used: done, rejected, superseded";
    let session = server.login().await?;
    let status = server
        .send("GET", "/admin/v1/status", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(status.status, 200, "{:?}", status.json);
    assert_eq!(status.json["config_warnings"], serde_json::json!([warning]));
    let check = server
        .send("GET", "/admin/v1/check", &server.auth(Some(&session)), "")
        .await?;
    assert!(check.text.contains(warning), "{}", check.text);
    let logged = String::from_utf8(logs.0.lock().map(|l| l.clone()).unwrap_or_default())?;
    assert!(logged.contains(warning), "{logged}");
    server.stop().await?;

    let server = start(true).await?;
    let session = server.login().await?;
    let status = server
        .send("GET", "/admin/v1/status", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(status.json["config_warnings"], serde_json::json!([]));
    server.stop().await
}

#[tokio::test]
async fn a_missing_plantuml_cli_is_logged_and_status_shows_the_mode() -> TestResult<()> {
    let logs = Logs::default();
    let writer = logs.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let mut config = Config::default();
    config.admin.enabled = true;
    config.admin.web_ui = true;
    config.admin.use_plantuml_cli = true;
    let empty = TempDir::new()?;
    let mut options = ServerOptions::from_config(&config);
    options.choose_diagrams(
        &config,
        &joedocs::env::MapEnv::new().with("PATH", empty.path().display().to_string()),
        &joedocs::fs::RealFs,
    );
    assert_eq!(
        options.web.as_ref().map(|w| w.diagrams.clone()),
        Some(joedocs::web::plantuml::Diagrams::Source)
    );
    let logged = String::from_utf8(logs.0.lock().map(|l| l.clone()).unwrap_or_default())?;
    assert!(
        logged.contains("WARN")
            && logged.contains(
                "admin.use_plantuml_cli is on, but no plantuml command is on PATH; PlantUML diagrams are shown as source"
            ),
        "{logged}"
    );

    let server = start_with(true, config).await?;
    let session = server.login().await?;
    let status = server
        .send("GET", "/admin/v1/status", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(
        status.json["diagrams"], "shown as source",
        "{:?}",
        status.json
    );
    server.stop().await
}

#[tokio::test]
async fn login_opens_a_session_that_reads_status_until_it_expires() -> TestResult<()> {
    let logs = Logs::default();
    let writer = logs.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let server = start(true).await?;
    let session = server.login().await?;
    assert!(session.starts_with("jds_"), "{session}");

    let status = server
        .send("GET", "/admin/v1/status", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(status.status, 200, "{:?}", status.json);
    assert_eq!(status.json["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(status.json["store"]["admin_tokens_active"], 1);

    // Without the session, or with only the session, it is refused.
    let missing = server
        .send("GET", "/admin/v1/status", &server.auth(None), "")
        .await?;
    assert_eq!(missing.status, 401);
    assert_eq!(missing.json["error"]["code"], "no_session");
    let no_token = server
        .send(
            "GET",
            "/admin/v1/status",
            &format!("JoeDocs-Session: {session}\r\n"),
            "",
        )
        .await?;
    assert_eq!(no_token.status, 401);
    assert_eq!(no_token.json["error"]["code"], "unauthorized");

    server.clock.advance(8 * 3600);
    let expired = server
        .send("GET", "/admin/v1/status", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(expired.status, 401);
    assert_eq!(expired.json["error"]["code"], "session_expired");

    let fresh = server.login().await?;
    let logout = server
        .send(
            "DELETE",
            "/admin/v1/session",
            &server.auth(Some(&fresh)),
            "",
        )
        .await?;
    assert_eq!(logout.status, 204);
    let after = server
        .send("GET", "/admin/v1/status", &server.auth(Some(&fresh)), "")
        .await?;
    assert_eq!(after.status, 401);

    let audit = server.audit()?;
    let outcomes: Vec<(&str, &str)> = audit
        .iter()
        .map(|(t, o)| (t.as_str(), o.as_str()))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("admin:session.create", "ok"),
            ("admin:status", "ok"),
            ("admin:status", "no_session"),
            ("admin:status", "unauthorized"),
            ("admin:status", "session_expired"),
            ("admin:session.create", "ok"),
            ("admin:session.delete", "ok"),
            ("admin:status", "no_session"),
        ]
    );
    let text = String::from_utf8(logs.0.lock().map(|l| l.clone()).unwrap_or_default())?;
    assert!(!text.contains(&server.token), "the admin token was logged");
    assert!(
        !text.contains(&session) && !text.contains(&fresh),
        "a session was logged"
    );
    server.stop().await
}

#[tokio::test]
async fn wrong_codes_are_refused_and_lock_the_token() -> TestResult<()> {
    let server = start(true).await?;
    for _ in 0..5 {
        let refused = server
            .send(
                "POST",
                "/admin/v1/session",
                &server.auth(None),
                r#"{"code":"000000"}"#,
            )
            .await?;
        assert_eq!(refused.status, 401);
        assert_eq!(refused.json["error"]["code"], "unauthorized");
    }
    let locked = server
        .send(
            "POST",
            "/admin/v1/session",
            &server.auth(None),
            &format!(r#"{{"code":"{}"}}"#, server.code()),
        )
        .await?;
    assert_eq!(locked.status, 429);
    assert_eq!(locked.json["error"]["code"], "locked");
    assert!(
        locked.head.to_ascii_lowercase().contains("retry-after: "),
        "{}",
        locked.head
    );

    let unknown = server
        .send(
            "POST",
            "/admin/v1/session",
            "Authorization: Bearer jda_000000000000_0000\r\n",
            r#"{"code":"123456"}"#,
        )
        .await?;
    assert_eq!(unknown.status, 401);
    let audit = server.audit()?;
    assert_eq!(audit.len(), 7);
    assert_eq!(audit[5].1, "locked");
    assert_eq!(audit[6].1, "unauthorized");
    server.stop().await
}

#[tokio::test]
async fn foreign_hosts_and_origins_are_refused() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let request = format!(
        "GET /admin/v1/status HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n{}\r\n",
        server.auth(Some(&session))
    );
    let raw = exchange(server.addr, request.as_bytes()).await?;
    assert!(
        String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 403"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    let origin = server
        .send(
            "GET",
            "/admin/v1/status",
            &format!(
                "{}Origin: https://evil.example\r\n",
                server.auth(Some(&session))
            ),
            "",
        )
        .await?;
    assert_eq!(origin.status, 403);
    assert_eq!(origin.json["error"]["code"], "forbidden");
    let audit = server.audit()?;
    assert_eq!(audit.last().map(|(_, o)| o.as_str()), Some("forbidden"));
    assert_eq!(audit.len(), 3);
    server.stop().await
}

#[test]
fn the_server_paths_are_where_the_test_expects() {
    // Guards the audit helper above against a renamed database file.
    assert_eq!(
        Paths {
            home: "/v".into(),
            state_dir: "/s".into()
        }
        .db(),
        Path::new("/s/joedocs.db")
    );
}

#[tokio::test]
async fn rejected_requests_are_audited_too() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let before = server.audit()?.len();
    // Over the 64 KiB limit, and over axum's own 2 MB default.
    for size in [70 * 1024, 3 * 1024 * 1024] {
        let big = format!(r#"{{"code":"{}"}}"#, "1".repeat(size));
        let login = server
            .send("POST", "/admin/v1/session", &server.auth(None), &big)
            .await?;
        assert_eq!(login.status, 413, "{size}");
        assert_eq!(login.json["error"]["code"], "payload_too_large");
        let add = server
            .send(
                "POST",
                "/admin/v1/projects",
                &server.auth(Some(&session)),
                &big,
            )
            .await?;
        assert_eq!(add.status, 413);
    }
    // A bad Host is refused first, even with a huge body.
    let big = "1".repeat(70 * 1024);
    let request = format!(
        "POST /admin/v1/session HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n{}content-length: {}\r\n\r\n{big}",
        server.auth(None),
        big.len()
    );
    let raw = exchange(server.addr, request.as_bytes()).await?;
    assert!(String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 403"));
    let unknown = server
        .send("GET", "/admin/v1/nope", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.json["error"]["code"], "not_found");
    let wrong_method = server
        .send("PUT", "/admin/v1/status", &server.auth(Some(&session)), "")
        .await?;
    assert_eq!(wrong_method.status, 404);

    let audit = server.audit()?;
    let new: Vec<&str> = audit[before..].iter().map(|(_, o)| o.as_str()).collect();
    assert_eq!(
        new,
        [
            "payload_too_large",
            "payload_too_large",
            "payload_too_large",
            "payload_too_large",
            "forbidden",
            "not_found",
            "not_found",
        ]
    );
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let leaked: i64 = conn.query_row(
        "SELECT COUNT(*) FROM audit_log WHERE key_name LIKE '%jd%' OR client LIKE '%jda_%' OR client LIKE '%jds_%' OR tool LIKE '%jd%_%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(leaked, 0);
    server.stop().await
}

#[tokio::test]
async fn document_routes_are_audited_by_operation() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let convert = server
        .send("POST", "/admin/v1/documents/JD-1/convert", &auth, "")
        .await?;
    assert_eq!(convert.status, 404, "{:?}", convert.json);
    let no_file = server
        .send(
            "POST",
            "/admin/v1/documents/JD-1/files/move",
            &auth,
            r#"{"to":"JD-2"}"#,
        )
        .await?;
    assert_eq!(no_file.status, 400);
    assert!(
        no_file.json["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("`file` is required")
    );
    let bad_option = server
        .send(
            "POST",
            "/admin/v1/documents/JD-1/files/move",
            &auth,
            r#"{"file":"a","to":"JD-2","rewrite_links":"yes"}"#,
        )
        .await?;
    assert_eq!(bad_option.status, 400, "{:?}", bad_option.json);
    assert_eq!(
        bad_option.json["error"]["message"],
        "`rewrite_links` must be true or false"
    );
    let no_version = server
        .send(
            "POST",
            "/admin/v1/documents/JD-1/files/restore",
            &auth,
            r#"{"file":"a","version":"two"}"#,
        )
        .await?;
    assert_eq!(no_version.status, 400);
    assert!(
        no_version.json["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("`version`")
    );
    let audit = server.audit()?;
    assert_eq!(
        audit[audit.len() - 4..],
        [
            ("admin:document.convert".to_owned(), "not_found".to_owned()),
            (
                "admin:document.move_file".to_owned(),
                "invalid_argument".to_owned()
            ),
            (
                "admin:document.move_file".to_owned(),
                "invalid_argument".to_owned()
            ),
            (
                "admin:document.restore_file".to_owned(),
                "invalid_argument".to_owned()
            ),
        ]
    );
    server.stop().await
}

/// JD-179 D-23, over the admin API: a file that was archived, came back and
/// was renamed gets its old name back, with no second file.
#[tokio::test]
async fn the_restore_route_takes_a_renamed_file_back() -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let server = start_seeded(true, Config::default(), |store| {
        let actor = Actor::new("laptop", "test");
        store.add_project("joedocs", "JD", None)?;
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
    })
    .await?;
    let session = server.login().await?;
    let restored = server
        .send(
            "POST",
            "/admin/v1/documents/JD-1/files/restore",
            &server.auth(Some(&session)),
            r#"{"file":"a","version":2}"#,
        )
        .await?;
    assert_eq!(restored.status, 200, "{:?}", restored.json);
    assert_eq!(
        restored.json["output"],
        "Restored a of JD-1 as it was at revision 2, now revision 6: joedocs/home/Plan/a.md\n"
    );
    let folder = server.dir.path().join("vault/joedocs/home/Plan");
    assert!(folder.join("a.md").exists() && !folder.join("b.md").exists());
    server.stop().await
}

#[tokio::test]
async fn the_documents_list_route_returns_json_and_is_audited() -> TestResult<()> {
    let server = start(true).await?;
    let no_session = server
        .send(
            "GET",
            "/admin/v1/documents?project=p",
            &server.auth(None),
            "",
        )
        .await?;
    assert_eq!(no_session.status, 401, "{:?}", no_session.json);
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let added = server
        .send(
            "POST",
            "/admin/v1/projects",
            &auth,
            r#"{"name":"p","key":"P"}"#,
        )
        .await?;
    assert_eq!(added.status, 200, "{:?}", added.json);
    let listed = server
        .send(
            "GET",
            "/admin/v1/documents?project=p&sort=title&limit=5",
            &auth,
            "",
        )
        .await?;
    assert_eq!(listed.status, 200, "{:?}", listed.json);
    assert!(listed.head.contains("application/json"), "{}", listed.head);
    assert_eq!(
        listed.json,
        serde_json::json!({"items": [], "total": 0, "next_start": null})
    );
    for (path, needle) in [
        ("/admin/v1/documents", "`project` is required"),
        (
            "/admin/v1/documents?project=p&limit=many",
            "`limit` must be a number",
        ),
        (
            "/admin/v1/documents?project=p&sort=newest",
            "`sort` cannot be",
        ),
        ("/admin/v1/documents?project=p&type=nope", "is not one of"),
    ] {
        let bad = server.send("GET", path, &auth, "").await?;
        assert_eq!(bad.status, 400, "{path}: {:?}", bad.json);
        assert_eq!(bad.json["error"]["code"], "invalid_argument");
        assert!(
            bad.json["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains(needle),
            "{path}: {:?}",
            bad.json
        );
    }
    let unknown = server
        .send("GET", "/admin/v1/documents?project=nope", &auth, "")
        .await?;
    assert_eq!(unknown.status, 404);
    let audit = server.audit()?;
    let listing: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:documents.list")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(
        listing,
        [
            "no_session",
            "ok",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "not_found"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_search_route_takes_a_json_body_and_is_audited() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let added = server
        .send(
            "POST",
            "/admin/v1/projects",
            &auth,
            r#"{"name":"p","key":"P"}"#,
        )
        .await?;
    assert_eq!(added.status, 200, "{:?}", added.json);
    for body in ["", r#"{"query":"nothing","project":"*","limit":5}"#] {
        let found = server.send("POST", "/admin/v1/search", &auth, body).await?;
        assert_eq!(found.status, 200, "{body}: {:?}", found.json);
        assert_eq!(
            found.json,
            serde_json::json!({"items": [], "total": 0, "next_start": null})
        );
    }
    for (body, needle) in [
        (r#"{"nope":1}"#, "unknown field"),
        (r#"{"filters":{"k":{"near":1}}}"#, "invalid filters"),
        ("[1", "invalid JSON"),
        (r#"{"limit":"many"}"#, "invalid search"),
    ] {
        let bad = server.send("POST", "/admin/v1/search", &auth, body).await?;
        assert_eq!(bad.status, 400, "{body}: {:?}", bad.json);
        assert!(
            bad.json["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains(needle),
            "{body}: {:?}",
            bad.json
        );
    }
    let audit = server.audit()?;
    let outcomes: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:documents.search")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(
        outcomes,
        [
            "ok",
            "ok",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn history_and_diff_routes_check_their_arguments_and_are_audited() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    for (path, status, needle) in [
        ("/admin/v1/documents/JD-1/history", 404, "does not exist"),
        (
            "/admin/v1/documents/JD-1/history?limit=x",
            400,
            "`limit` must be a number",
        ),
        ("/admin/v1/documents/JD-1/diff", 400, "`from` is required"),
        (
            "/admin/v1/documents/JD-1/diff?from=1&context=99999999999",
            400,
            "`context` cannot be",
        ),
        (
            "/admin/v1/documents/JD-1/diff?from=1",
            404,
            "does not exist",
        ),
    ] {
        let reply = server.send("GET", path, &auth, "").await?;
        assert_eq!(reply.status, status, "{path}: {:?}", reply.json);
        assert!(
            reply.json["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains(needle),
            "{path}: {:?}",
            reply.json
        );
    }
    let audit = server.audit()?;
    assert_eq!(
        audit[audit.len() - 5..],
        [
            ("admin:documents.history".to_owned(), "not_found".to_owned()),
            (
                "admin:documents.history".to_owned(),
                "invalid_argument".to_owned()
            ),
            (
                "admin:documents.diff".to_owned(),
                "invalid_argument".to_owned()
            ),
            (
                "admin:documents.diff".to_owned(),
                "invalid_argument".to_owned()
            ),
            ("admin:documents.diff".to_owned(), "not_found".to_owned()),
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_audit_route_reads_the_log_and_is_audited() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let read = server
        .send(
            "GET",
            "/admin/v1/audit?tool=admin%3A%2A&key=laptop",
            &auth,
            "",
        )
        .await?;
    assert_eq!(read.status, 200, "{:?}", read.json);
    assert_eq!(read.json["total"], 1);
    assert_eq!(read.json["items"][0]["tool"], "admin:session.create");
    assert_eq!(read.json["items"][0]["outcome"], "ok");
    for path in [
        "/admin/v1/audit?since=yesterday",
        "/admin/v1/audit?limit=0",
        "/admin/v1/audit?start=x",
    ] {
        let bad = server.send("GET", path, &auth, "").await?;
        assert_eq!(bad.status, 400, "{path}: {:?}", bad.json);
    }
    let audit = server.audit()?;
    assert_eq!(
        audit[audit.len() - 4..],
        [
            ("admin:audit.list".to_owned(), "ok".to_owned()),
            ("admin:audit.list".to_owned(), "invalid_argument".to_owned()),
            ("admin:audit.list".to_owned(), "invalid_argument".to_owned()),
            ("admin:audit.list".to_owned(), "invalid_argument".to_owned()),
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_ungrant_route_needs_a_list_of_projects() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    for (method, path, body) in [
        ("POST", "/admin/v1/projects", r#"{"name":"p","key":"P"}"#),
        (
            "POST",
            "/admin/v1/keys",
            r#"{"name":"ci","grants":["p:read"]}"#,
        ),
    ] {
        let reply = server.send(method, path, &auth, body).await?;
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json);
    }
    for body in [
        "",
        r#"{"projects":[]}"#,
        r#"{"projects":"p"}"#,
        r#"{"projects":[1]}"#,
    ] {
        let bad = server
            .send("POST", "/admin/v1/keys/ci/ungrant", &auth, body)
            .await?;
        assert_eq!(bad.status, 400, "{body}: {:?}", bad.json);
    }
    let done = server
        .send(
            "POST",
            "/admin/v1/keys/ci/ungrant",
            &auth,
            r#"{"projects":["p"]}"#,
        )
        .await?;
    assert_eq!(done.status, 200, "{:?}", done.json);
    assert_eq!(done.json["output"], "API key ci grants: none\n");
    let again = server
        .send(
            "POST",
            "/admin/v1/keys/ci/ungrant",
            &auth,
            r#"{"projects":["p"]}"#,
        )
        .await?;
    assert_eq!(again.status, 400, "{:?}", again.json);
    let audit = server.audit()?;
    let outcomes: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:keys.ungrant")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(
        outcomes,
        [
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "ok",
            "invalid_argument"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_rename_route_renames_a_key_and_key_actions_name_their_target() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    for (path, body) in [
        ("/admin/v1/projects", r#"{"name":"p","key":"P"}"#),
        ("/admin/v1/keys", r#"{"name":"ci","grants":["p:read"]}"#),
        ("/admin/v1/keys", r#"{"name":"other","grants":[]}"#),
        ("/admin/v1/keys/ci/grants", r#"{"grants":["p:write"]}"#),
        ("/admin/v1/keys/ci/ungrant", r#"{"projects":["p"]}"#),
        ("/admin/v1/keys/ci/rotate", ""),
    ] {
        let reply = server.send("POST", path, &auth, body).await?;
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json);
    }
    let id: String = {
        let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
        conn.query_row("SELECT id FROM api_keys WHERE name = 'ci'", [], |r| {
            r.get(0)
        })?
    };

    let renamed = server
        .send(
            "POST",
            "/admin/v1/keys/ci/rename",
            &auth,
            r#"{"name":"ci-2"}"#,
        )
        .await?;
    assert_eq!(renamed.status, 200, "{:?}", renamed.json);
    assert_eq!(
        renamed.json["output"],
        format!("Renamed API key ci to ci-2 (id {id}).\n")
    );
    for (body, status, code) in [
        (r#"{"name":"other"}"#, 409, "already_exists"),
        (r#"{"name":"ci"}"#, 409, "already_exists"),
        (r#"{"name":"Bad Name"}"#, 400, "invalid_argument"),
        ("{}", 400, "invalid_argument"),
    ] {
        let refused = server
            .send("POST", "/admin/v1/keys/ci-2/rename", &auth, body)
            .await?;
        assert_eq!(refused.status, status, "{body}: {:?}", refused.json);
        assert_eq!(refused.json["error"]["code"], code, "{body}");
    }
    let missing = server
        .send("POST", "/admin/v1/keys/ci/rename", &auth, r#"{"name":"x"}"#)
        .await?;
    let rotate_missing = server
        .send("POST", "/admin/v1/keys/nobody/rotate", &auth, "")
        .await?;
    assert_eq!(missing.status, rotate_missing.status);
    assert_eq!(
        missing.json["error"]["code"],
        rotate_missing.json["error"]["code"]
    );
    server
        .send("POST", "/admin/v1/keys/ci-2/revoke", &auth, "")
        .await?;

    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let mut stmt = conn
        .prepare("SELECT tool, outcome FROM audit_log WHERE target_key_id = ?1 ORDER BY rowid")?;
    let targeted: Vec<(String, String)> = stmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let tools: Vec<&str> = targeted.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(
        tools,
        [
            "admin:keys.grant",
            "admin:keys.ungrant",
            "admin:keys.rotate",
            "admin:keys.rename",
            "admin:keys.rename",
            "admin:keys.rename",
            "admin:keys.rename",
            "admin:keys.rename",
            "admin:keys.revoke",
        ]
    );
    assert_eq!(targeted[3].1, "ok");
    let untargeted: i64 = conn.query_row(
        "SELECT count(*) FROM audit_log WHERE tool IN ('admin:keys.create', 'admin:projects.add')
             AND target_key_id IS NULL",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(untargeted, 3);
    server.stop().await
}

#[tokio::test]
async fn the_reactivate_route_gives_a_revoked_key_a_new_token() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    for (path, body) in [
        ("/admin/v1/projects", r#"{"name":"p","key":"P"}"#),
        ("/admin/v1/keys", r#"{"name":"ci","grants":["p:write"]}"#),
    ] {
        let reply = server.send("POST", path, &auth, body).await?;
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json);
    }
    let id: String = {
        let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
        conn.query_row("SELECT id FROM api_keys WHERE name = 'ci'", [], |r| {
            r.get(0)
        })?
    };

    // An active key is refused, with the code rotate gives a revoked one.
    let active = server
        .send("POST", "/admin/v1/keys/ci/reactivate", &auth, "")
        .await?;
    let revoked = server
        .send("POST", "/admin/v1/keys/ci/revoke", &auth, "")
        .await?;
    assert_eq!(revoked.status, 200, "{:?}", revoked.json);
    let rotate_revoked = server
        .send("POST", "/admin/v1/keys/ci/rotate", &auth, "")
        .await?;
    assert_eq!(active.status, rotate_revoked.status, "{:?}", active.json);
    assert_eq!(
        active.json["error"]["code"],
        rotate_revoked.json["error"]["code"]
    );
    assert!(
        active.json["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("is not revoked; rotate it to get a new token"),
        "{:?}",
        active.json
    );

    let back = server
        .send("POST", "/admin/v1/keys/ci/reactivate", &auth, "")
        .await?;
    assert_eq!(back.status, 200, "{:?}", back.json);
    let output = back.json["output"].as_str().unwrap_or_default();
    assert!(
        output.starts_with(&format!("Reactivated API key ci (id {id})")),
        "{output}"
    );
    let token = output.lines().last().unwrap_or_default();
    assert!(token.starts_with("jd_"), "{output}");
    assert_eq!(token.len(), 80);

    let missing = server
        .send("POST", "/admin/v1/keys/nobody/reactivate", &auth, "")
        .await?;
    let rotate_missing = server
        .send("POST", "/admin/v1/keys/nobody/rotate", &auth, "")
        .await?;
    assert_eq!(missing.status, rotate_missing.status);
    assert_eq!(
        missing.json["error"]["code"],
        rotate_missing.json["error"]["code"]
    );

    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let mut stmt = conn
        .prepare("SELECT tool, outcome FROM audit_log WHERE target_key_id = ?1 ORDER BY rowid")?;
    let targeted: Vec<(String, String)> = stmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert_eq!(
        targeted,
        [
            (
                "admin:keys.reactivate".to_owned(),
                "invalid_argument".to_owned()
            ),
            ("admin:keys.revoke".to_owned(), "ok".to_owned()),
            (
                "admin:keys.rotate".to_owned(),
                "invalid_argument".to_owned()
            ),
            ("admin:keys.reactivate".to_owned(), "ok".to_owned()),
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_title_route_changes_a_projects_title() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let added = server
        .send(
            "POST",
            "/admin/v1/projects",
            &auth,
            r#"{"name":"p","key":"P"}"#,
        )
        .await?;
    assert_eq!(added.status, 200, "{:?}", added.json);
    let changed = server
        .send(
            "POST",
            "/admin/v1/projects/p/title",
            &auth,
            r#"{"title":"Pea"}"#,
        )
        .await?;
    assert_eq!(changed.status, 200, "{:?}", changed.json);
    assert_eq!(
        changed.json["output"],
        "Changed the title of project p to: Pea\n"
    );
    for (path, body, status) in [
        ("/admin/v1/projects/p/title", "", 400),
        ("/admin/v1/projects/p/title", r#"{"title":""}"#, 400),
        ("/admin/v1/projects/p/title", r#"{"title":1}"#, 400),
        ("/admin/v1/projects/nowhere/title", r#"{"title":"X"}"#, 404),
    ] {
        let refused = server.send("POST", path, &auth, body).await?;
        assert_eq!(refused.status, status, "{path} {body}: {:?}", refused.json);
    }
    let listed = server.send("GET", "/admin/v1/projects", &auth, "").await?;
    assert!(
        listed.json["output"]
            .as_str()
            .unwrap_or_default()
            .contains("Pea"),
        "{:?}",
        listed.json
    );
    let audit = server.audit()?;
    let outcomes: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:projects.title")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(
        outcomes,
        [
            "ok",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "not_found"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn empty_query_values_are_values_not_omissions() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let added = server
        .send(
            "POST",
            "/admin/v1/projects",
            &auth,
            r#"{"name":"p","key":"P"}"#,
        )
        .await?;
    assert_eq!(added.status, 200, "{:?}", added.json);
    for (path, status) in [
        ("/admin/v1/documents?project=p&type=", 400),
        ("/admin/v1/documents?project=p&status=", 400),
        ("/admin/v1/documents?project=p&limit=", 400),
        ("/admin/v1/documents?project=", 404),
        ("/admin/v1/documents?project=p", 200),
        ("/admin/v1/archive?type=", 400),
        ("/admin/v1/archive?project=", 404),
        ("/admin/v1/audit?document=", 400),
        ("/admin/v1/audit?start=", 400),
    ] {
        let reply = server.send("GET", path, &auth, "").await?;
        assert_eq!(reply.status, status, "{path}: {:?}", reply.json);
    }
    // The log holds entries, but none has an empty key, tool or outcome.
    for path in [
        "/admin/v1/audit?key=",
        "/admin/v1/audit?tool=",
        "/admin/v1/audit?outcome=",
    ] {
        let reply = server.send("GET", path, &auth, "").await?;
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.json);
        assert_eq!(reply.json["total"], 0, "{path}: {:?}", reply.json);
    }
    let all = server.send("GET", "/admin/v1/audit", &auth, "").await?;
    assert!(
        all.json["total"].as_u64().unwrap_or(0) > 0,
        "{:?}",
        all.json
    );
    server.stop().await
}

/// JD-124 REQ-03: the key files through the admin API, as the CLI prints
/// them; a stale revision is a conflict, a bad file is refused; each call
/// is audited.
#[tokio::test]
async fn the_front_matter_routes_read_and_write_key_files() -> TestResult<()> {
    let server = start(true).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let added = server
        .send(
            "POST",
            "/admin/v1/projects",
            &auth,
            r#"{"name":"p","key":"P"}"#,
        )
        .await?;
    assert_eq!(added.status, 200, "{:?}", added.json);
    let empty = server
        .send("GET", "/admin/v1/front-matter", &auth, "")
        .await?;
    assert_eq!(empty.status, 200, "{:?}", empty.json);
    assert_eq!(empty.json["output"], "");
    let file = "version = 1\n[keys.team]\ndescription = \"The owning team\"\n";
    let body = json!({"content": file, "expected_revision": 0, "summary": "Add team"}).to_string();
    let put = server
        .send("PUT", "/admin/v1/front-matter", &auth, &body)
        .await?;
    assert_eq!(put.status, 200, "{:?}", put.json);
    assert_eq!(
        put.json["output"],
        "Wrote the server key file: revision 1\n"
    );
    let stale = server
        .send("PUT", "/admin/v1/front-matter", &auth, &body)
        .await?;
    assert_eq!(stale.status, 409, "{:?}", stale.json);
    let bad =
        json!({"content": "version = 1\n[keys.x_mine]\n", "expected_revision": 1}).to_string();
    let refused = server
        .send("PUT", "/admin/v1/front-matter", &auth, &bad)
        .await?;
    assert_eq!(refused.status, 400, "{:?}", refused.json);
    let got = server
        .send("GET", "/admin/v1/front-matter", &auth, "")
        .await?;
    assert_eq!(got.json["output"], file);

    project_key_file_routes(&server, &auth).await?;
    let audit = server.audit()?;
    let puts: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:front_matter.put")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(
        puts,
        [
            "ok",
            "conflict",
            "invalid_argument",
            "ok",
            "invalid_argument",
            "invalid_argument"
        ]
    );
    assert!(
        audit
            .iter()
            .any(|(tool, _)| tool == "admin:front_matter.show")
    );
    assert!(
        audit
            .iter()
            .any(|(tool, _)| tool == "admin:front_matter.get")
    );
    server.stop().await
}

/// The project key file through the admin API, `show`, and refusals.
async fn project_key_file_routes(server: &Server, auth: &str) -> TestResult<()> {
    let project =
        json!({"content": "version = 1\n[keys.team]\nrequired = true\n", "expected_revision": 0})
            .to_string();
    let put = server
        .send("PUT", "/admin/v1/projects/p/front-matter", auth, &project)
        .await?;
    assert_eq!(put.status, 200, "{:?}", put.json);
    assert_eq!(
        put.json["output"],
        "Wrote the key file of project p: project revision 1\n"
    );
    let shown = server
        .send(
            "GET",
            "/admin/v1/front-matter/keys?type=plans&project=p",
            auth,
            "",
        )
        .await?;
    let output = shown.json["output"].as_str().unwrap_or_default();
    assert!(
        output.contains("Keys for plans documents in project p"),
        "{output}"
    );
    assert!(
        output.contains("Project key file: project revision 1"),
        "{output}"
    );
    // Short forms of quick links, as fields and in the text (JD-164 REQ-10).
    assert_eq!(
        shown.json["short_forms"],
        json!([{"pattern": "amendments/*", "form": "AMD{n}", "file": "{n}-*"}])
    );
    let form = output
        .lines()
        .find(|l| l.starts_with("amendments/* "))
        .map(|l| l.split_whitespace().collect::<Vec<_>>());
    assert_eq!(form, Some(vec!["amendments/*", "AMD{n}", "{n}-*"]));
    let team = output
        .lines()
        .find(|l| l.starts_with("team "))
        .unwrap_or_default();
    assert!(team.contains("project") && team.contains("yes"), "{team}");
    // Required of agents only (JD-156 AMD01-REQ-06).
    let required = |key: &str| {
        let row = output.lines().find(|l| l.starts_with(key));
        row.and_then(|l| l.split_whitespace().nth(3)).unwrap_or("")
    };
    assert_eq!(required("planner_model "), "agents", "{output}");
    assert_eq!(required("builder_model "), "no", "{output}");
    for (method, path, body, status) in [
        ("GET", "/admin/v1/front-matter/keys", "", 400),
        ("GET", "/admin/v1/front-matter/keys?type=nope", "", 400),
        ("GET", "/admin/v1/projects/nowhere/front-matter", "", 404),
        ("PUT", "/admin/v1/front-matter", r#"{"content":"x"}"#, 400),
        (
            "PUT",
            "/admin/v1/front-matter",
            r#"{"expected_revision":1}"#,
            400,
        ),
    ] {
        let refused = server.send(method, path, auth, body).await?;
        assert_eq!(
            refused.status, status,
            "{method} {path}: {:?}",
            refused.json
        );
    }
    Ok(())
}

/// JD-124 REQ-08: `POST /admin/v1/projects/{name}/front-matter/rename`
/// renames a key in the project's documents, as the signed-in
/// administrator; a refusal is `invalid_argument` and changes nothing.
#[tokio::test]
async fn the_rename_route_renames_a_key_across_a_project() -> TestResult<()> {
    let server = start_seeded(true, Config::default(), |store| {
        store.add_project("p", "P", None)?;
        for title in ["One", "Two"] {
            store.create(
                &joedocs::store::Actor::new("laptop", "test"),
                joedocs::store::NewDocument {
                    project: "p".into(),
                    doc_type: Some("plans".into()),
                    title: title.into(),
                    content: "Body\n".into(),
                    front_matter: serde_json::from_value(json!({"x_plans": ["P-9"]}))?,
                    ..joedocs::store::NewDocument::default()
                },
            )?;
        }
        Ok(())
    })
    .await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let path = "/admin/v1/projects/p/front-matter/rename";
    let refused = server
        .send("POST", path, &auth, r#"{"old":"x_plans","new":"colour"}"#)
        .await?;
    assert_eq!(refused.status, 400, "{:?}", refused.json);
    assert_eq!(refused.json["error"]["code"], "invalid_argument");
    let renamed = server
        .send(
            "POST",
            path,
            &auth,
            r#"{"old":"x_plans","new":"related_plans"}"#,
        )
        .await?;
    assert_eq!(renamed.status, 200, "{:?}", renamed.json);
    assert_eq!(
        renamed.json["output"],
        "Renamed x_plans to related_plans in 2 documents of project p:\n  P-1 revision 2\n  P-2 revision 2\n"
    );
    let missing = server
        .send("POST", path, &auth, r#"{"old":"x_plans"}"#)
        .await?;
    assert_eq!(missing.status, 400, "{:?}", missing.json);
    let audit = server.audit()?;
    let outcomes: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:front_matter.rename")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(outcomes, ["invalid_argument", "ok", "invalid_argument"]);
    let log = std::process::Command::new("git")
        .args(["log", "-1", "--format=%an%n%B"])
        .current_dir(server.dir.path().join("vault"))
        .env("GIT_DIR", server.dir.path().join("state/history.git"))
        .output()?;
    let log = String::from_utf8(log.stdout)?;
    assert!(log.starts_with("laptop\nRename front matter key"), "{log}");
    server.stop().await
}

/// JD-124 REQ-10: `POST /admin/v1/projects/{name}/fields` sets and clears
/// a project's fields, refuses a URL with a token, an unknown user and an
/// unknown field, and audits each call as `admin:projects.fields`.
#[tokio::test]
async fn the_fields_route_sets_and_clears_project_fields() -> TestResult<()> {
    let server = start_seeded(true, Config::default(), |store| {
        store.add_project("p", "P", None)?;
        store.create_user("alice", "$argon2id$one-time", &joedocs::auth::OsRandom)?;
        Ok(())
    })
    .await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let set = server
        .send(
            "POST",
            "/admin/v1/projects/p/fields",
            &auth,
            r#"{"git_origin":"https://github.com/a/b","owner":"alice"}"#,
        )
        .await?;
    assert_eq!(set.status, 200, "{:?}", set.json);
    assert_eq!(
        set.json["output"],
        "Changed git_origin, owner of project p (project revision 1):\n  git_origin     https://github.com/a/b\n  agent_profile  (unset)\n  owner          alice\n"
    );
    let cleared = server
        .send(
            "POST",
            "/admin/v1/projects/p/fields",
            &auth,
            r#"{"owner":null}"#,
        )
        .await?;
    assert_eq!(cleared.status, 200, "{:?}", cleared.json);
    assert!(
        cleared.json["output"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Changed owner of project p:\n"),
        "{:?}",
        cleared.json
    );
    for (path, body, status) in [
        (
            "/admin/v1/projects/p/fields",
            r#"{"git_origin":"https://me:ghp_x@github.com/a/b"}"#,
            400,
        ),
        ("/admin/v1/projects/p/fields", r#"{"owner":"nobody"}"#, 404),
        ("/admin/v1/projects/p/fields", r#"{"colour":"red"}"#, 400),
        ("/admin/v1/projects/p/fields", r#"{"owner":1}"#, 400),
        ("/admin/v1/projects/p/fields", "{}", 400),
        (
            "/admin/v1/projects/nowhere/fields",
            r#"{"owner":null}"#,
            404,
        ),
    ] {
        let refused = server.send("POST", path, &auth, body).await?;
        assert_eq!(refused.status, status, "{path} {body}: {:?}", refused.json);
    }
    let audit = server.audit()?;
    let outcomes: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool == "admin:projects.fields")
        .map(|(_, outcome)| outcome.as_str())
        .collect();
    assert_eq!(
        outcomes,
        [
            "ok",
            "ok",
            "invalid_argument",
            "not_found",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "not_found"
        ]
    );
    server.stop().await
}

/// JD-128 REQ-08: `GET /admin/v1/front-matter/check` (with `?project=`)
/// and `POST /admin/v1/front-matter/fix` (with `{"project"?}`) give
/// `front-matter check` and `--fix`'s output and problem count, audited
/// as `admin:front_matter.check` and `admin:front_matter.fix`.
#[tokio::test]
async fn the_check_and_fix_routes_report_and_fix_key_problems() -> TestResult<()> {
    // The server's key file lists `colour` while the documents are
    // written, then leaves it out, so the documents break the key list.
    let server = start_seeded(true, Config::default(), |store| {
        let admin = joedocs::store::Actor::new("laptop", "test");
        let scope = joedocs::store::KeyScope::Server;
        let with = "version = 1\n[keys.colour]\ndescription = \"A colour\"\n";
        let written = store.write_key_file(&admin, scope, with, 0, None)?;
        store.add_project("p", "P", None)?;
        store.add_project("q", "Q", None)?;
        for project in ["p", "q"] {
            store.create(
                &joedocs::store::Actor::new("laptop", "test"),
                joedocs::store::NewDocument {
                    project: project.into(),
                    doc_type: Some("notes".into()),
                    title: "One".into(),
                    content: "Body\n".into(),
                    front_matter: serde_json::from_value(json!({"colour": "red"}))?,
                    multifile: true,
                    ..joedocs::store::NewDocument::default()
                },
            )?;
        }
        store.write_key_file(&admin, scope, "version = 1\n", written.revision, None)?;
        Ok(())
    })
    .await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let check = server
        .send("GET", "/admin/v1/front-matter/check?project=p", &auth, "")
        .await?;
    assert_eq!(check.status, 200, "{:?}", check.json);
    assert_eq!(check.json["problems"], 1);
    let output = check.json["output"].as_str().unwrap_or_default();
    assert!(
        output.starts_with("Project p:\n  P-1: \"colour\""),
        "{output}"
    );
    let missing = server
        .send(
            "GET",
            "/admin/v1/front-matter/check?project=nope",
            &auth,
            "",
        )
        .await?;
    assert_eq!(missing.status, 404, "{:?}", missing.json);
    let fixed = server
        .send(
            "POST",
            "/admin/v1/front-matter/fix",
            &auth,
            r#"{"project":"p"}"#,
        )
        .await?;
    assert_eq!(fixed.status, 200, "{:?}", fixed.json);
    assert_eq!(fixed.json["problems"], 0);
    assert_eq!(
        fixed.json["output"],
        "Fixed front matter keys in project p:\n  P-1 revision 2\n"
    );
    let all = server
        .send("POST", "/admin/v1/front-matter/fix", &auth, "{}")
        .await?;
    assert_eq!(
        all.json["output"],
        "Fixed front matter keys in project q:\n  Q-1 revision 2\n"
    );
    let none = server
        .send("GET", "/admin/v1/front-matter/check", &auth, "")
        .await?;
    assert_eq!(none.json["output"], "No front matter key problems.\n");
    let audit = server.audit()?;
    let tools: Vec<&str> = audit
        .iter()
        .filter(|(tool, _)| tool.starts_with("admin:front_matter."))
        .map(|(tool, _)| tool.as_str())
        .collect();
    assert_eq!(
        tools,
        [
            "admin:front_matter.check",
            "admin:front_matter.check",
            "admin:front_matter.fix",
            "admin:front_matter.fix",
            "admin:front_matter.check"
        ]
    );
    let log = std::process::Command::new("git")
        .args(["log", "-1", "--format=%an%n%B"])
        .current_dir(server.dir.path().join("vault"))
        .env("GIT_DIR", server.dir.path().join("state/history.git"))
        .output()?;
    let log = String::from_utf8(log.stdout)?;
    assert!(
        log.starts_with("laptop\nFix front matter keys in project q"),
        "{log}"
    );
    server.stop().await
}

/// Projects `p` and `q`, each with one document whose `colour` the server's
/// key file listed when it was written and leaves out now.
fn two_projects_to_fix(store: &mut joedocs::store::Store) -> TestResult<()> {
    let admin = joedocs::store::Actor::new("laptop", "test");
    let scope = joedocs::store::KeyScope::Server;
    let with = "version = 1\n[keys.colour]\ndescription = \"A colour\"\n";
    let written = store.write_key_file(&admin, scope, with, 0, None)?;
    for (project, key) in [("p", "P"), ("q", "Q")] {
        store.add_project(project, key, None)?;
        store.create(
            &admin,
            joedocs::store::NewDocument {
                project: project.into(),
                doc_type: Some("notes".into()),
                title: "One".into(),
                content: "Body\n".into(),
                front_matter: serde_json::from_value(json!({"colour": "red"}))?,
                multifile: true,
                ..joedocs::store::NewDocument::default()
            },
        )?;
    }
    store.write_key_file(&admin, scope, "version = 1\n", written.revision, None)?;
    Ok(())
}

/// JD-128 AMD01-REQ-01 (JD-129 MAJ-01): the fix route reads a strict body.
/// A `project` that is not a string or null, an unknown key, or a body
/// that is not an object is refused and fixes nothing; a string fixes only
/// that project and null every project.
/// JD-128 AMD02-REQ-01 (JD-129 round 2 MAJ-01): the fix route needs an
/// explicit body. An empty body and a repeated `project` are refused with
/// `400 invalid_argument` and fix nothing; `{}` still fixes every project.
#[tokio::test]
async fn the_fix_route_needs_one_explicit_body() -> TestResult<()> {
    let server = start_seeded(true, Config::default(), two_projects_to_fix).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let path = "/admin/v1/front-matter/fix";
    for (body, names) in [
        ("", "empty"),
        ("  \n", "empty"),
        (
            r#"{"project":"p","project":"q"}"#,
            "duplicate field `project`",
        ),
        (
            r#"{"project":null,"project":"p"}"#,
            "duplicate field `project`",
        ),
    ] {
        let refused = server.send("POST", path, &auth, body).await?;
        assert_eq!(refused.status, 400, "{body:?}: {:?}", refused.json);
        assert_eq!(
            refused.json["error"]["code"], "invalid_argument",
            "{body:?}"
        );
        let message = refused.json["error"]["message"]
            .as_str()
            .unwrap_or_default();
        assert!(message.contains(names), "{body:?}: {message}");
    }
    let check = server
        .send("GET", "/admin/v1/front-matter/check", &auth, "")
        .await?;
    assert_eq!(
        check.json["problems"], 2,
        "nothing was fixed: {:?}",
        check.json
    );
    let all = server.send("POST", path, &auth, "{}").await?;
    assert_eq!(all.status, 200, "{:?}", all.json);
    assert_eq!(
        all.json["output"],
        "Fixed front matter keys in project p:\n  P-1 revision 2\n\
         Fixed front matter keys in project q:\n  Q-1 revision 2\n"
    );
    server.stop().await
}

#[tokio::test]
async fn the_fix_route_refuses_a_body_it_does_not_understand() -> TestResult<()> {
    let server = start_seeded(true, Config::default(), two_projects_to_fix).await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let path = "/admin/v1/front-matter/fix";
    for (body, names) in [
        (r#"{"project":["p"]}"#, "`project`"),
        (r#"{"project":1}"#, "`project`"),
        (r#"{"projet":"p"}"#, "`projet`"),
        ("[]", "object"),
    ] {
        let refused = server.send("POST", path, &auth, body).await?;
        assert_eq!(refused.status, 400, "{body}: {:?}", refused.json);
        assert_eq!(refused.json["error"]["code"], "invalid_argument", "{body}");
        let message = refused.json["error"]["message"]
            .as_str()
            .unwrap_or_default();
        assert!(message.contains(names), "{body}: {message}");
    }
    let check = server
        .send("GET", "/admin/v1/front-matter/check", &auth, "")
        .await?;
    assert_eq!(
        check.json["problems"], 2,
        "nothing was fixed: {:?}",
        check.json
    );
    let one = server
        .send("POST", path, &auth, r#"{"project":"p"}"#)
        .await?;
    assert_eq!(
        one.json["output"],
        "Fixed front matter keys in project p:\n  P-1 revision 2\n"
    );
    let rest = server
        .send("POST", path, &auth, r#"{"project":null}"#)
        .await?;
    assert_eq!(
        rest.json["output"],
        "Fixed front matter keys in project q:\n  Q-1 revision 2\n"
    );
    server.stop().await
}

/// JD-137 STEP-10: the comment routes remove and restore a comment, are
/// audited with the document's ID, and refuse an MCP key.
#[tokio::test]
async fn the_comment_routes_remove_and_restore_a_comment() -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument};
    let mut key = String::new();
    let server = start_seeded(true, Config::default(), |store| {
        let actor = Actor::new("laptop", "test").with_key("k1");
        store.add_project("joedocs", "JD", None)?;
        store.create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                title: "Plan".into(),
                content: "x".into(),
                multifile: true,
                ..NewDocument::default()
            },
        )?;
        store.add_comment(
            &actor,
            &NewComment {
                document_id: "JD-1",
                content: "Buy now!",
                reply_to: None,
            },
        )?;
        let created = store.create_key(
            "laptop",
            &["joedocs:write".parse()?],
            &joedocs::auth::OsRandom,
        )?;
        key = created.token.expose_secret().to_owned();
        Ok(())
    })
    .await?;
    let session = server.login().await?;
    let auth = server.auth(Some(&session));
    let remove = "/admin/v1/comments/JD-1-1/remove";
    let restore = "/admin/v1/comments/JD-1-1/restore";
    let mcp_key = format!("Authorization: Bearer {key}\r\n");
    let refused = server
        .send("POST", remove, &mcp_key, r#"{"reason":"spam"}"#)
        .await?;
    assert_eq!(refused.status, 401, "{:?}", refused.json);

    let steps = [
        (remove, "{}", 400, "invalid_argument"),
        (remove, r#"{"reason":"spam"}"#, 200, ""),
        (remove, r#"{"reason":"spam"}"#, 409, "archived"),
        (restore, "", 200, ""),
        (restore, "", 400, "invalid_argument"),
        ("/admin/v1/comments/JD-1-9/restore", "", 404, "not_found"),
    ];
    for (path, body, status, code) in steps {
        let response = server.send("POST", path, &auth, body).await?;
        assert_eq!(response.status, status, "{path} {body}: {}", response.text);
        assert_eq!(response.json["error"]["code"].as_str().unwrap_or(""), code);
    }
    let removed = server
        .send("POST", remove, &auth, r#"{"reason":"spam"}"#)
        .await?;
    assert_eq!(
        removed.json["output"],
        "Removed comment JD-1-1 of JD-1: spam\n"
    );
    let restored = server.send("POST", restore, &auth, "").await?;
    assert_eq!(restored.json["output"], "Restored comment JD-1-1 of JD-1\n");

    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let mut stmt = conn.prepare(
        "SELECT tool, coalesce(document_id, '-'), outcome, key_name FROM audit_log \
         WHERE tool LIKE 'admin:comments.%' ORDER BY rowid",
    )?;
    let rows: Vec<(String, String, String, String)> = stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let outcomes: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|(tool, document, outcome, _)| (tool.as_str(), document.as_str(), outcome.as_str()))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("admin:comments.remove", "JD-1", "unauthorized"),
            ("admin:comments.remove", "JD-1", "invalid_argument"),
            ("admin:comments.remove", "JD-1", "ok"),
            ("admin:comments.remove", "JD-1", "archived"),
            ("admin:comments.restore", "JD-1", "ok"),
            ("admin:comments.restore", "JD-1", "invalid_argument"),
            ("admin:comments.restore", "JD-1", "not_found"),
            ("admin:comments.remove", "JD-1", "ok"),
            ("admin:comments.restore", "JD-1", "ok"),
        ]
    );
    assert!(rows[1..].iter().all(|row| row.3 == "laptop"), "{rows:?}");
    drop(stmt);
    drop(conn);
    server.stop().await
}
