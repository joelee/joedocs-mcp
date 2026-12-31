//! The admin web interface (`/admin/`) served by `joedocs serve`: off by
//! default, a login page that opens a web-only session in a cookie, CSRF and
//! same-origin checks on every `POST`, security headers, hashed static
//! files, and one audit row per request.

use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::{Clock as _, FixedClock};
use joedocs::history::GitCli;
use joedocs::mcp::{ServerOptions, Shared, serve};
use joedocs::store::{Paths, Settings, Store};
use secrecy::ExposeSecret as _;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

#[path = "web/answer_cards.rs"]
mod answer_cards;
#[path = "web/answering.rs"]
mod answering;
#[path = "web/answers.rs"]
mod answers;
#[path = "web/approvals.rs"]
mod approvals;
#[path = "common/codes.rs"]
mod codes;
#[path = "web/lights.rs"]
mod lights;
#[path = "common/mistakes.rs"]
mod mistakes;
#[path = "common/old_text.rs"]
mod old_text;
#[path = "web/on_this_page.rs"]
mod on_this_page;
#[path = "web/questions.rs"]
mod questions;

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The Content-Security-Policy every page sends when no `PlantUML` server is
/// set.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

struct Server {
    dir: TempDir,
    addr: std::net::SocketAddr,
    clock: Arc<FixedClock>,
    token: String,
    secret: Vec<u8>,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

/// Starts a server with `edit` applied to a configuration that has the admin
/// API and the web interface on.
async fn start_with(edit: impl FnOnce(&mut Config)) -> TestResult<Server> {
    start_full(edit, |_| Ok(())).await
}

/// As [`start_with`], with `setup` run on the store before it is served.
async fn start_full(
    edit: impl FnOnce(&mut Config),
    setup: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<Server> {
    start_options(edit, |_| {}, setup).await
}

/// As [`start_full`], with `options` changing the server options built
/// from the configuration (for settings with no key, such as timings).
async fn start_options(
    edit: impl FnOnce(&mut Config),
    options: impl FnOnce(&mut ServerOptions),
    setup: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<Server> {
    let mut config = Config::default();
    config.admin.enabled = true;
    config.admin.web_ui = true;
    edit(&mut config);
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
        Settings::from_config(&config),
        Box::new(git),
        Arc::clone(&clock) as Arc<dyn joedocs::clock::Clock>,
    )?;
    let created = store.create_admin_token("laptop", &joedocs::auth::OsRandom)?;
    setup(&mut store)?;
    let secret =
        joedocs::totp::base32_decode(created.totp_secret.expose_secret()).ok_or("bad base32")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut server_options = ServerOptions::from_config(&config);
    options(&mut server_options);
    let options = server_options;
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

async fn start() -> TestResult<Server> {
    start_with(|_| {}).await
}

struct Reply {
    status: u16,
    head: String,
    body: String,
    /// The body as sent, for downloads.
    bytes: Vec<u8>,
}

impl Reply {
    /// The value of the first `name` header, compared without case.
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then_some(value.trim())
        })
    }

    /// Every `Set-Cookie` value.
    fn cookies(&self) -> Vec<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(key, _)| key.trim().eq_ignore_ascii_case("set-cookie"))
            .map(|(_, value)| value.trim())
            .collect()
    }

    /// The value of the hidden form field `name`.
    fn field(&self, name: &str) -> Option<String> {
        let marker = format!("name=\"{name}\" value=\"");
        let start = self.body.find(&marker)? + marker.len();
        let end = self.body[start..].find('"')?;
        Some(self.body[start..start + end].replace("&#x2f;", "/"))
    }
}

/// A `Transfer-Encoding: chunked` body without its chunk framing.
fn dechunk(mut raw: &[u8]) -> TestResult<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = raw
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("no chunk size")?;
        let size_text = std::str::from_utf8(&raw[..line_end])?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)?;
        raw = &raw[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        body.extend_from_slice(raw.get(..size).ok_or("short chunk")?);
        raw = raw.get(size + 2..).ok_or("no chunk end")?;
    }
}

/// Encodes `pairs` as a form body.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut out = form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        out.append_pair(key, value);
    }
    out.finish()
}

impl Server {
    fn code(&self) -> String {
        let step = joedocs::totp::step_at(self.clock.now().as_second());
        joedocs::totp::code(&self.secret, step)
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.addr.port())
    }

    fn origin(&self) -> String {
        format!("http://{}", self.host())
    }

    /// Sends `method path` with `Host: host`, extra header lines and a form
    /// body, and reads the whole reply.
    async fn send_to(
        &self,
        host: &str,
        method: &str,
        path: &str,
        headers: &str,
        body: &str,
    ) -> TestResult<Reply> {
        let form_type = if headers.to_ascii_lowercase().contains("content-type:") {
            ""
        } else {
            "content-type: application/x-www-form-urlencoded\r\n"
        };
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{headers}{form_type}content-length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        let end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("no header end")?;
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let mut bytes = raw[end + 4..].to_vec();
        if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            bytes = dechunk(&bytes)?;
        }
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        Ok(Reply {
            status,
            head,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            bytes,
        })
    }

    async fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> TestResult<Reply> {
        self.send_to(&self.host(), method, path, headers, body)
            .await
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> TestResult<Reply> {
        let headers = cookie.map_or_else(String::new, |c| format!("Cookie: {c}\r\n"));
        self.send("GET", path, &headers, "").await
    }

    /// Posts the login form from this server's own origin.
    async fn post_login(&self, code: &str, next: &str) -> TestResult<Reply> {
        let body = form(&[("token", &self.token), ("code", code), ("next", next)]);
        let headers = format!(
            "Origin: {}\r\nSec-Fetch-Site: same-origin\r\n",
            self.origin()
        );
        self.send("POST", "/admin/login", &headers, &body).await
    }

    /// Logs in and returns the `name=value` cookie.
    async fn login(&self) -> TestResult<String> {
        let reply = self.post_login(&self.code(), "/admin/").await?;
        assert_eq!(reply.status, 303, "{}", reply.body);
        let cookie = reply.cookies().first().ok_or("no cookie")?.to_owned();
        Ok(cookie.split(';').next().ok_or("empty cookie")?.to_owned())
    }

    /// The CSRF token on the home page for `cookie`.
    async fn csrf(&self, cookie: &str) -> TestResult<String> {
        let page = self.get("/admin/", Some(cookie)).await?;
        assert_eq!(page.status, 200, "{}", page.body);
        Ok(page.field("csrf").ok_or("no csrf field")?)
    }

    /// `(tool, client, outcome)` of every audit row, oldest first.
    fn audit(&self) -> TestResult<Vec<(String, String, String)>> {
        let conn = rusqlite::Connection::open(self.dir.path().join("state/joedocs.db"))?;
        let mut stmt =
            conn.prepare("SELECT tool, client, outcome FROM audit_log ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The `(user name, document)` of every `viewed` mark, newest first.
    fn views(&self) -> TestResult<Vec<(String, String)>> {
        let conn = rusqlite::Connection::open(self.dir.path().join("state/joedocs.db"))?;
        let mut stmt = conn.prepare(
            "SELECT u.name, m.document_id FROM user_marks m JOIN users u ON u.id = m.user_id
                 WHERE m.mark = 'viewed' ORDER BY m.set_at DESC, m.document_id",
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

#[tokio::test]
async fn the_web_interface_is_absent_when_switched_off() -> TestResult<()> {
    let server = start_with(|c| c.admin.web_ui = false).await?;
    let unknown = server.get("/no-such-path", None).await?;
    assert_eq!(unknown.status, 401, "0.4.3 answers unknown paths with 401");
    for path in ["/", "/admin", "/admin/", "/admin/login"] {
        let reply = server.get(path, None).await?;
        assert_eq!(reply.status, unknown.status, "{path}");
        assert_eq!(reply.body, unknown.body, "{path}");
    }
    let api = server.get("/admin/v1/status", None).await?;
    assert_eq!(api.status, 401);
    assert!(api.body.contains("\"unauthorized\""), "{}", api.body);
    server.stop().await?;

    // With the admin API off as well, the pages still answer as an unknown
    // path does, and only the admin API's own paths answer 404.
    let server = start_with(|c| {
        c.admin.enabled = false;
        c.admin.web_ui = false;
    })
    .await?;
    let unknown = server.get("/no-such-path", None).await?;
    assert_eq!(unknown.status, 401);
    for path in ["/admin/", "/admin/login"] {
        let reply = server.get(path, None).await?;
        assert_eq!(reply.status, unknown.status, "{path}");
        assert_eq!(reply.body, unknown.body, "{path}");
    }
    assert_eq!(server.get("/admin/v1/status", None).await?.status, 404);
    server.stop().await
}

#[tokio::test]
async fn pages_need_a_session_and_next_stays_under_admin() -> TestResult<()> {
    let server = start().await?;
    let root = server.get("/", None).await?;
    assert_eq!(root.status, 303);
    assert_eq!(root.header("location"), Some("/admin/"));
    let home = server.get("/admin/", None).await?;
    assert_eq!(home.status, 303);
    assert_eq!(
        home.header("location"),
        Some("/admin/login?next=%2Fadmin%2F")
    );
    let page = server
        .get("/admin/login?next=%2Fadmin%2Fdocuments", None)
        .await?;
    assert_eq!(page.status, 200);
    assert_eq!(page.field("next").as_deref(), Some("/admin/documents"));
    for evil in [
        "https://evil.example/",
        "//evil.example/admin/",
        "/admin/../x",
        "/other",
    ] {
        let path = format!(
            "/admin/login?next={}",
            form(&[("x", evil)]).trim_start_matches("x=")
        );
        let page = server.get(&path, None).await?;
        assert_eq!(page.field("next").as_deref(), Some("/admin/"), "{evil}");
    }
    server.stop().await
}

#[tokio::test]
async fn login_sets_a_web_session_cookie_and_never_returns_the_token() -> TestResult<()> {
    let server = start().await?;
    let reply = server.post_login(&server.code(), "/admin/").await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(reply.header("location"), Some("/admin/"));
    let cookies = reply.cookies();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    let cookie = cookies[0];
    assert!(cookie.starts_with("joedocs_session=jdw_"), "{cookie}");
    // The cookie lives for the session's lifetime, a week by default
    // (JD-148 D-06).
    for part in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=604800"] {
        assert!(cookie.contains(part), "{part} in {cookie}");
    }
    assert!(!cookie.contains("Secure"), "plain loopback HTTP: {cookie}");
    assert!(!reply.head.contains(&server.token) && !reply.body.contains(&server.token));
    let session = cookie.split(';').next().ok_or("empty")?;
    let home = server.get("/admin/", Some(session)).await?;
    assert_eq!(home.status, 200, "{}", home.body);
    assert!(home.body.contains("laptop"), "{}", home.body);
    assert!(!home.body.contains(&server.token));

    // Over HTTPS (here, an https Origin naming this host), the cookie is
    // Secure and has the __Host- prefix.
    server.clock.advance(60);
    let body = form(&[("token", &server.token), ("code", &server.code())]);
    let headers = format!("Origin: https://{}\r\n", server.host());
    let reply = server.send("POST", "/admin/login", &headers, &body).await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let cookie = reply.cookies()[0].to_owned();
    assert!(
        cookie.starts_with("__Host-joedocs_session=jdw_"),
        "{cookie}"
    );
    assert!(cookie.contains("Secure"), "{cookie}");
    let session = cookie.split(';').next().ok_or("empty")?;
    assert_eq!(server.get("/admin/", Some(session)).await?.status, 200);
    server.stop().await
}

#[tokio::test]
async fn login_over_plain_http_is_refused_off_loopback() -> TestResult<()> {
    let server = start_with(|c| c.server.allowed_hosts.push("docs.example.net".into())).await?;
    let body = form(&[("token", &server.token), ("code", &server.code())]);
    let reply = server
        .send_to(
            "docs.example.net",
            "POST",
            "/admin/login",
            "Origin: http://docs.example.net\r\n",
            &body,
        )
        .await?;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert_eq!(reply.cookies(), Vec::<&str>::new());
    assert!(reply.body.contains("HTTPS"), "{}", reply.body);
    server.stop().await
}

#[tokio::test]
async fn wrong_codes_show_the_error_then_the_lock() -> TestResult<()> {
    let server = start().await?;
    for _ in 0..5 {
        let reply = server.post_login("000000", "/admin/").await?;
        assert_eq!(reply.status, 401, "{}", reply.body);
        assert!(reply.body.contains("not valid"), "{}", reply.body);
        assert_eq!(reply.cookies(), Vec::<&str>::new());
    }
    let reply = server.post_login(&server.code(), "/admin/").await?;
    assert_eq!(reply.status, 429, "{}", reply.body);
    assert!(reply.body.contains("locked"), "{}", reply.body);
    assert!(reply.body.contains("try again after"), "{}", reply.body);
    assert!(reply.header("retry-after").is_some());
    server.stop().await
}

#[tokio::test]
async fn posts_need_the_csrf_token_and_the_same_origin() -> TestResult<()> {
    let server = start_with(|c| {
        c.server
            .allowed_origins
            .push("https://proxy.example.net".into());
    })
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let own = server.origin();
    let refused = [
        (format!("Origin: {own}\r\n"), String::new()),
        (format!("Origin: {own}\r\n"), "csrf=wrong".to_owned()),
        (
            format!("Origin: {own}\r\nSec-Fetch-Site: cross-site\r\n"),
            format!("csrf={csrf}"),
        ),
        (
            "Origin: https://evil.example\r\n".to_owned(),
            format!("csrf={csrf}"),
        ),
        ("Origin: null\r\n".to_owned(), format!("csrf={csrf}")),
    ];
    for (origin, body) in &refused {
        let headers = format!("Cookie: {cookie}\r\n{origin}");
        let reply = server.send("POST", "/admin/logout", &headers, body).await?;
        assert_eq!(reply.status, 403, "{origin} {body}: {}", reply.body);
        // Nothing changed: the session still works.
        assert_eq!(server.get("/admin/", Some(&cookie)).await?.status, 200);
    }
    // An Origin listed in server.allowed_origins is accepted (a proxy that
    // rewrites Host).
    let headers = format!("Cookie: {cookie}\r\nOrigin: https://proxy.example.net\r\n");
    let reply = server
        .send("POST", "/admin/logout", &headers, &format!("csrf={csrf}"))
        .await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    server.stop().await
}

#[tokio::test]
async fn a_host_outside_allowed_hosts_is_refused() -> TestResult<()> {
    let server = start().await?;
    let reply = server
        .send_to("evil.example", "GET", "/admin/login", "", "")
        .await?;
    assert_eq!(reply.status, 403);
    let asset = server
        .send_to("evil.example", "GET", "/admin/assets/0/app.css", "", "")
        .await?;
    assert_eq!(asset.status, 403);
    server.stop().await
}

#[tokio::test]
async fn replies_carry_the_security_headers_and_assets_are_cached() -> TestResult<()> {
    let server = start().await?;
    let page = server.get("/admin/login", None).await?;
    assert_eq!(page.status, 200);
    assert_eq!(page.header("content-security-policy"), Some(CSP));
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.header("referrer-policy"), Some("same-origin"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    assert!(
        page.header("content-type")
            .is_some_and(|t| t.starts_with("text/html")),
        "{:?}",
        page.header("content-type")
    );
    assert!(page.body.contains("<html lang=\"en\""), "{}", page.body);
    assert!(!page.body.contains("<script>"), "no inline script");
    assert!(!page.body.contains("hx-on"), "no hx-on");
    for (name, kind) in [
        ("app.css", "text/css"),
        ("app.js", "text/javascript"),
        ("htmx.min.js", "text/javascript"),
    ] {
        let marker = "/admin/assets/";
        let at = page
            .body
            .find(&format!("/{name}\""))
            .ok_or(format!("{name} not linked"))?;
        let start = page.body[..at].rfind(marker).ok_or("no asset path")?;
        let path = &page.body[start..=(at + name.len())];
        let asset = server.get(path, None).await?;
        assert_eq!(asset.status, 200, "{path}");
        assert!(
            asset
                .header("content-type")
                .is_some_and(|t| t.starts_with(kind)),
            "{path}: {:?}",
            asset.header("content-type")
        );
        assert_eq!(
            asset.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
        assert_eq!(asset.header("x-content-type-options"), Some("nosniff"));
        let stale = server
            .get(&format!("/admin/assets/0000000000000000/{name}"), None)
            .await?;
        assert_eq!(stale.status, 404, "{name} with a wrong hash");
    }
    server.stop().await
}

/// The `data-light` and `data-dark` names on a page's `<html>`, each
/// `None` when the attribute is missing.
fn slots(body: &str) -> (Option<String>, Option<String>) {
    let tag = body
        .find("<html")
        .and_then(|start| Some(&body[start..start + body[start..].find('>')?]))
        .unwrap_or_default();
    let attr = |name: &str| {
        let key = format!(" {name}=\"");
        let at = tag.find(&key)? + key.len();
        Some(tag[at..at + tag[at..].find('"')?].to_owned())
    };
    (attr("data-light"), attr("data-dark"))
}

/// The page's link to `name` under `/admin/assets/`, and where it is in
/// the page.
fn asset_link(body: &str, name: &str) -> Option<(usize, String)> {
    let at = body.find(&format!("/{name}\""))?;
    let start = body[..at].rfind("/admin/assets/")?;
    Some((start, body[start..=(at + name.len())].to_owned()))
}

/// Every page kind's slots, with the server's defaults `light` and `dark`.
async fn assert_every_page_has(
    server: &Server,
    initial: &str,
    light: &str,
    dark: &str,
) -> TestResult<()> {
    let want = (Some(light.to_owned()), Some(dark.to_owned()));
    let login = server.get("/admin/login", None).await?;
    assert_eq!(slots(&login.body), want, "the sign-in page");
    let token = server.login().await?;
    for path in [
        "/admin/",
        "/admin/board",
        "/admin/documents/JD-1",
        "/admin/documents/JD-999",
    ] {
        let page = server.get(path, Some(&token)).await?;
        assert_eq!(slots(&page.body), want, "{path} with an admin token");
    }
    let missing = server.get("/admin/documents/JD-999", Some(&token)).await?;
    assert_eq!(missing.status, 404, "an error page");
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[("user", "alice"), ("password", initial)],
        )
        .await?;
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    let setup = server.get("/admin/setup", Some(&ticket)).await?;
    assert_eq!(slots(&setup.body), want, "the set-up page");
    let (user, _, _) = signed_in_user(server, initial).await?;
    for path in ["/admin/", "/admin/account", "/admin/documents/JD-1"] {
        let page = server.get(path, Some(&user)).await?;
        assert_eq!(page.status, 200, "{path}");
        assert_eq!(slots(&page.body), want, "{path} for a user");
    }
    let print = server
        .get("/admin/documents/JD-1/print", Some(&user))
        .await?;
    assert_eq!(print.status, 200);
    assert_eq!(
        slots(&print.body),
        (None, None),
        "the print page has no slots"
    );
    assert!(
        print.body.contains("data-theme=\"light\""),
        "{}",
        print.body
    );
    Ok(())
}

/// A server with the documents of [`fixture`] and the user `alice`, whose
/// one-time password it returns.
async fn start_themed(edit: impl FnOnce(&mut Config)) -> TestResult<(Server, String)> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(edit, move |store| {
        fixture(store)?;
        let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
        let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
        store.create_user("alice", &hash, &joedocs::auth::OsRandom)?;
        if let Ok(mut slot) = keep.lock() {
            password.expose_secret().clone_into(&mut slot);
        }
        Ok(())
    })
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    Ok((server, password))
}

#[tokio::test]
async fn every_page_carries_the_server_default_themes() -> TestResult<()> {
    let (server, initial) = start_themed(|_| {}).await?;
    assert_every_page_has(&server, &initial, "joedocs", "joedocs").await?;
    server.stop().await?;
    let (server, initial) = start_themed(|config| {
        config.admin.web_theme_light = "catppuccin-latte".to_owned();
        config.admin.web_theme_dark = "tokyo-night".to_owned();
    })
    .await?;
    assert_every_page_has(&server, &initial, "catppuccin-latte", "tokyo-night").await?;
    server.stop().await
}

#[tokio::test]
async fn themes_css_follows_app_css_and_holds_each_bundled_theme() -> TestResult<()> {
    let server = start().await?;
    let page = server.get("/admin/login", None).await?;
    let (app_at, _) = asset_link(&page.body, "app.css").ok_or("app.css not linked")?;
    let (themes_at, path) = asset_link(&page.body, "themes.css").ok_or("themes.css not linked")?;
    assert!(app_at < themes_at, "themes.css comes after app.css");
    assert!(
        page.body
            .contains(&format!("<link rel=\"stylesheet\" href=\"{path}\">")),
        "{}",
        page.body
    );
    let css = server.get(&path, None).await?;
    assert_eq!(css.status, 200, "{path}");
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    assert_eq!(
        css.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(css.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(css.header("content-security-policy"), Some(CSP));
    assert!(
        css.body
            .contains(":root[data-dark=\"nord\"] {\n  --d-bg: #2e3440;\n"),
        "{}",
        css.body
    );
    assert!(
        css.body
            .contains(":root[data-light=\"catppuccin-latte\"] {\n  --l-bg: #eff1f5;\n"),
        "{}",
        css.body
    );
    assert!(!css.body.contains("joedocs\""), "no block for joedocs");
    assert!(
        !css.body.contains("data-light=\"nord\""),
        "nord is dark only"
    );
    let stale = server
        .get("/admin/assets/0000000000000000/themes.css", None)
        .await?;
    assert_eq!(stale.status, 404);
    server.stop().await
}

/// The options of the select `id` on a page: `(value, label, selected)`.
fn select_options(body: &str, id: &str) -> Vec<(String, String, bool)> {
    let Some(start) = body.find(&format!("<select id=\"{id}\"")) else {
        return Vec::new();
    };
    let end = start + body[start..].find("</select>").unwrap_or(0);
    body[start..end]
        .split("<option ")
        .skip(1)
        .filter_map(|option| {
            let value = option
                .split("value=\"")
                .nth(1)?
                .split('"')
                .next()?
                .to_owned();
            let label = option.split('>').nth(1)?.split('<').next()?.to_owned();
            Some((value, label, option.contains(" selected")))
        })
        .collect()
}

/// The Appearance tab saves and applies a theme as it is chosen (JD-108
/// amendment 01, AMD01-REQ-08): no Save button; each select names the
/// server's default theme of its mode, which "Server default" applies; and
/// a status line says what was saved, or an alert why not.
#[tokio::test]
async fn the_appearance_tab_saves_as_you_choose() -> TestResult<()> {
    let (server, initial) = start_themed(|config| {
        config.admin.web_theme_dark = "tokyo-night".to_owned();
    })
    .await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server
        .get("/admin/account?tab=appearance", Some(&cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let form = page
        .body
        .split("data-theme-form")
        .nth(1)
        .and_then(|rest| rest.split("</form>").next())
        .ok_or("no theme form")?;
    assert!(!form.contains("type=\"submit\""), "{form}");
    assert!(!form.contains(">Save<"), "{form}");
    let select = |id: &str| -> TestResult<String> {
        let tag = form
            .split(&format!("<select id=\"{id}\""))
            .nth(1)
            .and_then(|rest| rest.split('>').next())
            .ok_or(format!("no {id}"))?;
        Ok(tag.to_owned())
    };
    assert!(select("theme-light")?.contains("data-default=\"joedocs\""));
    assert!(select("theme-dark")?.contains("data-default=\"tokyo-night\""));
    assert!(
        form.contains("role=\"status\"") && form.contains("data-theme-status"),
        "{form}"
    );
    assert!(form.contains("data-theme-error"), "{form}");
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn the_appearance_tab_lists_the_themes_of_each_mode() -> TestResult<()> {
    let (server, initial) = start_themed(|config| {
        config.admin.web_theme_dark = "tokyo-night".to_owned();
    })
    .await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server
        .get("/admin/account?tab=appearance", Some(&cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let tabs = page
        .body
        .split("<nav class=\"tabs\"")
        .nth(1)
        .ok_or("no tabs")?;
    let tabs = &tabs[..tabs.find("</nav>").ok_or("no end")?];
    assert_eq!(
        tabs.matches("<a ").count(),
        3,
        "Project Sets, Security, Appearance: {tabs}"
    );
    let sets = tabs.find(">Project Sets<").ok_or("no Project Sets")?;
    let security = tabs.find(">Security<").ok_or("no Security")?;
    let appearance = tabs
        .find("<a href=\"/admin/account?tab=appearance\" aria-current=\"page\">Appearance</a>")
        .ok_or(format!("Appearance is not current: {tabs}"))?;
    assert!(sets < security && security < appearance);
    assert_eq!(tabs.matches("aria-current").count(), 1);
    assert!(
        page.body
            .contains("<label for=\"theme-light\">Light theme</label>")
    );
    assert!(
        page.body
            .contains("<label for=\"theme-dark\">Dark theme</label>")
    );
    let light = select_options(&page.body, "theme-light");
    let as_pairs = |options: &[(String, String, bool)]| {
        options
            .iter()
            .map(|(v, l, s)| (v.clone(), l.clone(), *s))
            .collect::<Vec<_>>()
    };
    let own =
        |value: &str, label: &str, selected: bool| (value.to_owned(), label.to_owned(), selected);
    assert_eq!(
        as_pairs(&light),
        [
            own("", "Server default (JoeDocs)", true),
            own("joedocs", "JoeDocs", false),
            own("catppuccin-latte", "Catppuccin Latte", false),
            own("flexoki-light", "Flexoki Light", false),
            own("lupine", "Lupine", false),
            own("rose-pine", "Rosé Pine Dawn", false),
            own("white", "White", false),
        ]
    );
    let dark = select_options(&page.body, "theme-dark");
    assert_eq!(
        as_pairs(&dark),
        [
            own("", "Server default (Tokyo Night)", true),
            own("joedocs", "JoeDocs", false),
            own("catppuccin", "Catppuccin", false),
            own("gruvbox-material", "Gruvbox Material", false),
            own("jade-horse", "Jade Horse", false),
            own("nord", "Nord", false),
            own("tokyo-night", "Tokyo Night", false),
        ]
    );
    assert!(page.body.contains("action=\"/admin/account/theme\""));
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    // The other tabs leave Appearance unmarked.
    let sets_tab = server.get("/admin/account", Some(&cookie)).await?;
    assert!(
        sets_tab
            .body
            .contains("<a href=\"/admin/account?tab=appearance\">Appearance</a>")
    );
    server.stop().await
}

#[tokio::test]
async fn a_refused_form_keeps_the_users_themes() -> TestResult<()> {
    let (server, initial) = start_themed(|_| {}).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let saved = server
        .post_form(
            "/admin/account/theme",
            &cookie,
            Some(&csrf),
            &[("light", "rose-pine"), ("dark", "nord")],
        )
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    let mine = (Some("rose-pine".to_owned()), Some("nord".to_owned()));
    let own = server.origin();
    for (origin, body) in [
        (format!("Origin: {own}\r\n"), "csrf=wrong".to_owned()),
        (
            "Origin: https://evil.example\r\n".to_owned(),
            format!("csrf={csrf}"),
        ),
    ] {
        let headers = format!("Cookie: {cookie}\r\n{origin}");
        let reply = server
            .send("POST", "/admin/account/theme", &headers, &body)
            .await?;
        assert_eq!(reply.status, 403, "{origin} {body}: {}", reply.body);
        assert_eq!(slots(&reply.body), mine, "{origin} {body}");
    }
    let nobody = server
        .send(
            "POST",
            "/admin/account/theme",
            &format!("Origin: {own}\r\n"),
            "csrf=wrong",
        )
        .await?;
    // With no session there is no page to dress: the browser is sent to
    // sign in, as before.
    assert_eq!(nobody.status, 303, "{}", nobody.body);
    assert!(
        nobody
            .header("location")
            .is_some_and(|to| to.starts_with("/admin/login")),
        "{:?}",
        nobody.header("location")
    );
    server.stop().await
}

#[tokio::test]
async fn a_user_saves_their_own_themes() -> TestResult<()> {
    let (server, initial) = start_themed(|_| {}).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let audited = server.audit()?.len();
    let saved = server
        .post_form(
            "/admin/account/theme",
            &cookie,
            Some(&csrf),
            &[("light", ""), ("dark", "nord")],
        )
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    assert_eq!(
        saved.header("location"),
        Some("/admin/account?tab=appearance&saved_themes=1")
    );
    assert_eq!(server.audit()?.len(), audited, "a save is not audited");
    let page = server
        .get(
            "/admin/account?tab=appearance&saved_themes=1",
            Some(&cookie),
        )
        .await?;
    assert_eq!(
        slots(&page.body),
        (Some("joedocs".to_owned()), Some("nord".to_owned()))
    );
    assert!(
        page.body
            .contains("<p class=\"notice ok\" role=\"status\">Saved your themes.</p>"),
        "{}",
        page.body
    );
    let dark = select_options(&page.body, "theme-dark");
    assert!(dark.iter().any(|(v, _, s)| v == "nord" && *s), "{dark:?}");
    for path in [
        "/admin/",
        "/admin/documents/JD-1",
        "/admin/documents/JD-999",
    ] {
        let other = server.get(path, Some(&cookie)).await?;
        assert_eq!(slots(&other.body).1.as_deref(), Some("nord"), "{path}");
    }
    // An admin token's pages keep the server's default.
    let token = server.login().await?;
    let theirs = server.get("/admin/", Some(&token)).await?;
    assert_eq!(slots(&theirs.body).1.as_deref(), Some("joedocs"));
    server.stop().await
}

/// A server with `alice` signed in and her dark theme saved as `nord`:
/// the server, her cookie and her CSRF token.
async fn with_nord_saved() -> TestResult<(Server, String, String)> {
    let (server, initial) = start_themed(|_| {}).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let saved = server
        .post_form(
            "/admin/account/theme",
            &cookie,
            Some(&csrf),
            &[("light", ""), ("dark", "nord")],
        )
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    Ok((server, cookie, csrf))
}

#[tokio::test]
async fn a_theme_save_that_breaks_a_rule_saves_nothing_and_is_audited() -> TestResult<()> {
    let (server, cookie, csrf) = with_nord_saved().await?;
    let token = server.login().await?;
    let wrong = server
        .post_form(
            "/admin/account/theme",
            &cookie,
            Some(&csrf),
            &[("light", "nord"), ("dark", "")],
        )
        .await?;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    assert!(
        wrong
            .body
            .contains("role=\"alert\">There is no light theme named nord."),
        "{}",
        wrong.body
    );
    let unknown = server
        .post_form(
            "/admin/account/theme",
            &cookie,
            Some(&csrf),
            &[("light", ""), ("dark", "arctic")],
        )
        .await?;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    let no_csrf = server
        .post_form("/admin/account/theme", &cookie, None, &[("dark", "")])
        .await?;
    assert_eq!(no_csrf.status, 403);
    let token_csrf = server.csrf(&token).await?;
    let by_token = server
        .post_form(
            "/admin/account/theme",
            &token,
            Some(&token_csrf),
            &[("dark", "nord")],
        )
        .await?;
    assert_eq!(by_token.status, 403, "{}", by_token.body);
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(
        slots(&page.body),
        (Some("joedocs".to_owned()), Some("nord".to_owned()))
    );
    let refusals: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:me.theme")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(
        refusals,
        [
            "invalid_argument",
            "invalid_argument",
            "forbidden",
            "user_required"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn a_stored_theme_the_server_lacks_shows_the_default() -> TestResult<()> {
    let (server, cookie, _) = with_nord_saved().await?;
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    conn.execute(
        "UPDATE users SET web_ui_config = json_set(web_ui_config, '$.theme_dark', 'arctic', '$.theme_light', 7)",
        [],
    )?;
    drop(conn);
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(
        slots(&page.body),
        (Some("joedocs".to_owned()), Some("joedocs".to_owned()))
    );
    let tab = server
        .get("/admin/account?tab=appearance", Some(&cookie))
        .await?;
    assert!(
        select_options(&tab.body, "theme-dark")
            .iter()
            .any(|(v, _, s)| v.is_empty() && *s),
        "an unknown stored theme selects the server default"
    );
    server.stop().await
}

#[tokio::test]
async fn logout_ends_the_session_and_an_expired_one_returns_to_login() -> TestResult<()> {
    let server = start_with(|c| {
        c.admin.auth_session_lifetime_expiry = 1;
        c.admin.auth_session_idle_expiry = 1;
    })
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let headers = format!("Cookie: {cookie}\r\nOrigin: {}\r\n", server.origin());
    let reply = server
        .send("POST", "/admin/logout", &headers, &format!("csrf={csrf}"))
        .await?;
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("location"), Some("/admin/login"));
    assert!(
        reply.cookies().iter().all(|c| c.contains("Max-Age=0")),
        "{:?}",
        reply.cookies()
    );
    let after = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(after.status, 303);

    server.clock.advance(60);
    let cookie = server.login().await?;
    server.clock.advance(3600);
    let expired = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(expired.status, 303);
    assert_eq!(
        expired.header("location"),
        Some("/admin/login?next=%2Fadmin%2F")
    );
    let headers = format!("Cookie: {cookie}\r\nHX-Request: true\r\n");
    let htmx = server.send("GET", "/admin/", &headers, "").await?;
    assert_eq!(
        htmx.header("hx-redirect"),
        Some("/admin/login?next=%2Fadmin%2F")
    );
    server.stop().await
}

#[tokio::test]
async fn web_requests_are_audited_with_the_web_client() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let headers = format!("Cookie: {cookie}\r\nOrigin: {}\r\n", server.origin());
    let refused = server.send("POST", "/admin/logout", &headers, "").await?;
    assert_eq!(refused.status, 403);
    let reply = server
        .send("POST", "/admin/logout", &headers, &format!("csrf={csrf}"))
        .await?;
    assert_eq!(reply.status, 303);
    // Static files are not audited.
    let page = server.get("/admin/login", None).await?;
    let css = page.body.find("/app.css\"").ok_or("no css")?;
    let start = page.body[..css].rfind("/admin/assets/").ok_or("no asset")?;
    server.get(&page.body[start..css + 8], None).await?;

    let rows = server.audit()?;
    let web: Vec<_> = rows
        .iter()
        .filter(|(_, client, _)| client == "joedocs-web")
        .map(|(tool, _, outcome)| (tool.as_str(), outcome.as_str()))
        .collect();
    assert_eq!(rows.len(), web.len(), "every row is from the web: {rows:?}");
    assert_eq!(
        web,
        [
            ("admin:session.create", "ok"),
            ("admin:status", "ok"),
            ("admin:session.delete", "forbidden"),
            ("admin:session.delete", "ok"),
            ("admin:web.login_page", "ok"),
        ]
    );
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let names: Vec<String> = conn
        .prepare("SELECT key_name FROM audit_log ORDER BY rowid")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(names[..4], ["laptop", "laptop", "laptop", "laptop"]);
    server.stop().await
}

// --- STEP-04: shell, design system and Overview -------------------------------

/// The pages every signed-in page links to, with their navigation labels.
const NAVIGATION: [(&str, &str); 9] = [
    ("/admin/", "Overview"),
    ("/admin/board", "Board"),
    ("/admin/documents", "Documents"),
    ("/admin/projects", "Projects"),
    ("/admin/keys", "API keys"),
    ("/admin/skills", "Skills"),
    ("/admin/audit", "Audit"),
    ("/admin/archive", "Archive"),
    ("/admin/maintenance", "Maintenance"),
];

#[tokio::test]
async fn the_overview_shows_the_server_its_projects_and_recent_activity() -> TestResult<()> {
    let server = start_full(
        |_| {},
        |store| {
            store.add_project("joedocs", "JD", Some("JoeDocs"))?;
            store.add_project("notes", "NT", None)?;
            // Clients name themselves; their names reach the page escaped.
            store.audit(
                "k1",
                &joedocs::store::Actor::new("laptop-key", "<script>alert(1)</script>"),
                "new_document",
                Some("JD-1"),
                "ok",
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    // 0.6.0 retired INDEX.md, so the Index card no longer speaks of it
    // (JD-88 REQ-05).
    assert!(!page.body.contains("INDEX.md"), "{}", page.body);
    for expected in [
        concat!("JoeDocs ", env!("CARGO_PKG_VERSION")),
        "joedocs",
        "JD",
        "notes",
        "NT",
        "Index",
        "new_document",
        "laptop-key",
        "Signed in as",
    ] {
        assert!(page.body.contains(expected), "{expected} in {}", page.body);
    }
    assert!(
        !page.body.contains("<script>alert"),
        "escaped: {}",
        page.body
    );
    assert!(
        page.body.contains("&#60;script&#62;alert(1)"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("href=\"/admin/projects/joedocs\""),
        "a project links to its page (JD-89 REQ-08)"
    );
    assert!(
        page.body.contains("href=\"/admin/documents/JD-1\""),
        "an audit row links to its document"
    );
    for (href, label) in NAVIGATION {
        let link = format!("href=\"{href}\"");
        assert!(page.body.contains(&link), "{link} in the navigation");
        assert!(page.body.contains(label), "{label}");
    }
    assert!(page.body.contains("aria-current=\"page\""));
    assert!(
        page.body.contains("action=\"/admin/search\""),
        "search form"
    );
    assert!(
        page.body.contains("action=\"/admin/logout\""),
        "sign out form"
    );
    // The page's links all stay inside the interface or on this site.
    for (at, _) in page.body.match_indices("href=\"") {
        let rest = &page.body[at + 6..];
        assert!(
            rest.starts_with('/') || rest.starts_with('#'),
            "{}",
            &rest[..40.min(rest.len())]
        );
    }
    server.stop().await
}

#[test]
fn serve_prints_the_web_interface_url_only_when_it_is_on() {
    use std::io::{BufRead as _, BufReader};
    use std::process::{Command, Stdio};

    let dir = TempDir::new().unwrap();
    let binary = env!("CARGO_BIN_EXE_joedocs");
    let command = |web: bool| {
        let mut cmd = Command::new(binary);
        cmd.env_clear()
            .env("HOME", dir.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("JOEDOCS__STORAGE__HOME", dir.path().join("vault"))
            .env("JOEDOCS__STORAGE__STATE_DIR", dir.path().join("state"))
            .env("JOEDOCS__SERVER__BIND", "127.0.0.1:0")
            .env("JOEDOCS__ADMIN__ENABLED", "true")
            .env("JOEDOCS__ADMIN__WEB_UI", web.to_string())
            .current_dir(dir.path());
        if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
            cmd.env("LLVM_PROFILE_FILE", profile);
        }
        cmd
    };
    assert!(
        command(false)
            .arg("init")
            .output()
            .unwrap()
            .status
            .success()
    );
    for web in [true, false] {
        let mut child = command(web)
            .arg("serve")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut lines = Vec::new();
        for _ in 0..if web { 3 } else { 2 } {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            lines.push(line.trim().to_owned());
        }
        assert!(
            lines[0].starts_with("JoeDocs MCP endpoint: http://127.0.0.1:"),
            "{lines:?}"
        );
        assert!(
            lines[1].starts_with("JoeDocs admin API: http://127.0.0.1:"),
            "{lines:?}"
        );
        if web {
            assert!(
                lines[2].starts_with("JoeDocs web interface: http://127.0.0.1:"),
                "{lines:?}"
            );
            assert!(lines[2].ends_with("/admin/"), "{lines:?}");
        }
        // Stopped as soon as it has said where it listens: the signal is
        // caught by then, so it shuts down instead of being killed.
        let killed = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut reader, &mut rest).unwrap();
        assert!(!rest.contains("web interface"), "{rest}");
        assert!(child.wait().unwrap().success());
    }
}

// --- STEP-06: document library and document view ------------------------------

const PLAN_BODY: &str = "# Rollout\n\n> [!warning] Mind the gap\n> Check [[Second doc]] and [[Missing doc]] first.\n\n| Step | Owner |\n|---|---|\n| One | Ana |\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n```plantuml\n@startuml\nBob -> Alice : hello\n@enduml\n```\n";

/// A vault with a plan (two revisions), a second document, a multi-file
/// document and an archived one.
/// [`fixture`] after the 0.7.0 conversion, so `check` finds no
/// single-file documents (JD-124 REQ-12).
fn converted_fixture(store: &mut Store) -> TestResult<()> {
    fixture(store)?;
    store.convert_all(&joedocs::store::Actor::new("admin", "test"))?;
    Ok(())
}

fn fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile, Update};
    let actor = Actor::new("laptop-key", "claude-code");
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.add_project("notes", "NT", None)?;
    let fields = |value: serde_json::Value| match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => joedocs::document::front_matter::Fields::new(),
    };
    let plan = store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("plans".into()),
            title: "Rollout plan".into(),
            content: "First draft.\n".into(),
            front_matter: fields(serde_json::json!({
                "tags": ["release", "web"],
                "related": ["JD-2"],
                "sources": ["https://example.net/brief"],
                "steps_count": 3,
            })),
            ..NewDocument::default()
        },
    )?;
    store.update(
        &actor,
        Update {
            id: plan.id,
            content: PLAN_BODY.into(),
            expected_revision: 1,
            front_matter: joedocs::document::front_matter::Fields::new(),
            summary: Some("Second draft".into()),
        },
    )?;
    store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            status: Some("approved".into()),
            title: "Second doc".into(),
            content: "No diagrams here.\n".into(),
            ..NewDocument::default()
        },
    )?;
    let backlog = store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Backlog".into(),
            content: "The backlog.\n".into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &actor,
        &NewFile {
            document_id: backlog.id,
            file: "items/one".into(),
            content: "Item one body.\n".into(),
            front_matter: fields(serde_json::json!({"state": "planned"})),
            expected_revision: None,
            summary: None,
        },
    )?;
    let old = store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Old note".into(),
            content: "Gone.\n".into(),
            ..NewDocument::default()
        },
    )?;
    store.archive(&actor, &old.id, "obsolete")?;
    Ok(())
}

#[tokio::test]
async fn the_library_lists_filters_sorts_and_pages_documents() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let all = server
        .get("/admin/documents?project=joedocs", Some(&cookie))
        .await?;
    assert_eq!(all.status, 200, "{}", all.body);
    for expected in [
        "JD-1",
        "Rollout plan",
        "JD-2",
        "Second doc",
        "JD-3",
        "Backlog",
    ] {
        assert!(all.body.contains(expected), "{expected}");
    }
    assert!(
        !all.body.contains("Old note"),
        "archived documents are not listed"
    );
    assert!(all.body.contains("href=\"/admin/documents/JD-1\""));
    // The bare page lists every project (JD-81), and the picker lists
    // them all.
    let default = server.get("/admin/documents", Some(&cookie)).await?;
    assert!(default.body.contains("Rollout plan"), "{}", default.body);
    assert!(
        default
            .body
            .contains("type=\"checkbox\" name=\"project\" value=\"notes\""),
        "{}",
        default.body
    );

    let approved = server
        .get(
            "/admin/documents?project=joedocs&status=approved",
            Some(&cookie),
        )
        .await?;
    assert!(approved.body.contains("Second doc"));
    assert!(!approved.body.contains("Rollout plan"));
    let notes = server
        .get(
            "/admin/documents?project=joedocs&type=notes&sort=title",
            Some(&cookie),
        )
        .await?;
    let backlog = notes.body.find("Backlog").ok_or("no Backlog")?;
    let second = notes.body.find("Second doc").ok_or("no Second doc")?;
    assert!(backlog < second, "sorted by title");
    assert!(!notes.body.contains("Rollout plan"));

    let page = server
        .get(
            "/admin/documents?project=joedocs&sort=title&limit=1",
            Some(&cookie),
        )
        .await?;
    assert!(page.body.contains("Backlog"));
    assert!(!page.body.contains("Second doc"));
    assert!(
        page.body.contains(
            "href=\"/admin/documents?project=joedocs&#38;sort=title&#38;start=2&#38;limit=1\""
        ),
        "the next page keeps the filters: {}",
        page.body
    );

    let unknown = server
        .get("/admin/documents?project=nope", Some(&cookie))
        .await?;
    assert_eq!(unknown.status, 400, "refused as the Board refuses (JD-81)");
    assert!(unknown.body.contains("nope"), "{}", unknown.body);
    let bad_sort = server
        .get(
            "/admin/documents?project=joedocs&sort=sideways",
            Some(&cookie),
        )
        .await?;
    assert_eq!(bad_sort.status, 400);
    server.stop().await
}

/// JD-84 REQ-05, REQ-06: the Actions menu is a popover opened from the
/// breadcrumb's line, and on a file of a multi-file document the
/// breadcrumb's ID opens the main file.
#[tokio::test]
async fn the_actions_menu_is_a_popover_and_the_crumb_links_the_main_file() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let main = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert_eq!(main.status, 200, "{}", main.body);
    assert!(
        !main.body.contains("<details class=\"actions-menu\">"),
        "{}",
        main.body
    );
    let line = main
        .body
        .split("<div class=\"doc-crumbline\">")
        .nth(1)
        .and_then(|rest| rest.split("</div>").next())
        .ok_or("no crumb line")?;
    assert!(line.contains("popovertarget=\"doc-actions\""), "{line}");
    assert!(line.contains("aria-haspopup=\"menu\""), "{line}");
    assert!(
        main.body
            .contains("id=\"doc-actions\" popover role=\"menu\" aria-label=\"Document actions\""),
        "{}",
        main.body
    );
    assert!(
        main.body
            .contains("role=\"menuitem\" commandfor=\"archive-dialog\""),
        "{}",
        main.body
    );
    // On the main file the ID is not a link.
    assert!(line.contains("/ <code>JD-3</code>"), "{line}");
    // The project's name opens the project's page (JD-89 STEP-09), on
    // the document's page, its history and its diffs.
    let crumb = "<p class=\"crumbs\"><a href=\"/admin/projects/joedocs\">joedocs</a>";
    assert!(line.contains(crumb), "{line}");
    for path in [
        "/admin/documents/JD-1/history",
        "/admin/documents/JD-1/diff?from=1",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert!(page.body.contains(crumb), "{path}: {}", page.body);
    }

    let file = server
        .get("/admin/documents/JD-3?file=items%2Fone", Some(&cookie))
        .await?;
    assert_eq!(file.status, 200, "{}", file.body);
    assert!(
        file.body
            .contains("<a href=\"/admin/documents/JD-3\"><code>JD-3</code></a> / items/one"),
        "{}",
        file.body
    );
    server.stop().await
}

/// JD-108 AMD02-REQ-03: the main file's own name as `file` sends the page
/// to the main file's address, keeping the revision and the view, so the
/// page never takes the main file for a sub-file.
#[tokio::test]
async fn the_main_files_name_as_file_redirects_to_its_address() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    for (asked, to) in [
        (
            "/admin/documents/JD-3?file=Backlog",
            "/admin/documents/JD-3",
        ),
        (
            "/admin/documents/JD-3?file=backlog.md",
            "/admin/documents/JD-3",
        ),
        (
            "/admin/documents/JD-3?file=BACKLOG.MD&version=1&view=source",
            "/admin/documents/JD-3?version=1&view=source",
        ),
        (
            "/admin/documents/JD-3?file=Backlog.Md&version=1&view=source",
            "/admin/documents/JD-3?version=1&view=source",
        ),
        (
            "/admin/documents/JD-3?file=backlog.mD&version=1",
            "/admin/documents/JD-3?version=1",
        ),
    ] {
        let reply = server.get(asked, Some(&cookie)).await?;
        assert_eq!(reply.status, 303, "{asked}: {}", reply.body);
        assert_eq!(reply.header("location"), Some(to), "{asked}");
        let page = server.get(to, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{to}: {}", page.body);
    }
    let sub = server
        .get("/admin/documents/JD-3?file=items%2Fone", Some(&cookie))
        .await?;
    assert_eq!(sub.status, 200, "{}", sub.body);
    server.stop().await
}

/// JD-84 REQ-07, REQ-08: Print opens a light page of the shown revision
/// and file; the Actions menu also has the downloads.
#[tokio::test]
async fn print_opens_a_light_page_and_the_menu_has_the_downloads() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    for needle in [
        "role=\"menuitem\" href=\"/admin/documents/JD-1/print?version=2\" target=\"_blank\" rel=\"noopener\"",
        "role=\"menuitem\" href=\"/admin/documents/JD-1/download?version=2\" download",
    ] {
        assert!(page.body.contains(needle), "{needle}: {}", page.body);
    }
    // Downloads stay in the side panel too (D-03).
    assert!(page.body.contains("id=\"downloads-heading\""));
    let multi = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert!(
        multi.body.contains(
            "role=\"menuitem\" href=\"/admin/documents/JD-3/download?archive=true&#38;version=2\" download"
        ),
        "{}",
        multi.body
    );
    // An older revision still has the menu: Print and Download.
    let old = server
        .get("/admin/documents/JD-1?version=1", Some(&cookie))
        .await?;
    assert!(
        old.body
            .contains("href=\"/admin/documents/JD-1/print?version=1\""),
        "{}",
        old.body
    );

    let print = server
        .get("/admin/documents/JD-1/print", Some(&cookie))
        .await?;
    assert_eq!(print.status, 200, "{}", print.body);
    assert!(
        print
            .body
            .contains("<html lang=\"en\" data-theme=\"light\" data-print>"),
        "{}",
        print.body
    );
    assert!(
        print
            .body
            .contains("<meta name=\"color-scheme\" content=\"light\">")
    );
    assert!(print.body.contains("Rollout plan"));
    assert!(print.body.contains("<code>JD-1</code>"));
    assert!(print.body.contains("data-print-button"));
    assert!(
        print.body.contains("callout callout-warning"),
        "rendered body"
    );
    assert!(print.body.contains("/pele.global.js\""), "Mermaid drawn");
    for absent in ["class=\"doc-side\"", "class=\"topbar\"", "data-menu"] {
        assert!(!print.body.contains(absent), "{absent}: {}", print.body);
    }
    let file = server
        .get(
            "/admin/documents/JD-3/print?file=items%2Fone",
            Some(&cookie),
        )
        .await?;
    assert_eq!(file.status, 200, "{}", file.body);
    assert!(file.body.contains("Item one body."), "{}", file.body);
    assert!(file.body.contains("items/one"));
    let unsigned = server.get("/admin/documents/JD-1/print", None).await?;
    assert_ne!(unsigned.status, 200);
    server.stop().await
}

/// JD-84 REQ-10: each section of the side panel folds by its heading, and
/// the panel has Expand all and Collapse all.
#[tokio::test]
async fn the_side_panel_sections_fold() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for (fold, heading, label) in [
        ("properties", "props-heading", "Properties"),
        ("files", "files-heading", "Files"),
        ("downloads", "downloads-heading", "Download"),
        ("revisions", "revisions-heading", "Revisions"),
    ] {
        let needle = format!(
            "<details class=\"side-fold\" data-fold=\"{fold}\" open><summary><h2 id=\"{heading}\">{label}</h2></summary>"
        );
        assert!(page.body.contains(&needle), "{needle}: {}", page.body);
    }
    let rollout = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert!(
        rollout.body.contains(
            "data-fold=\"toc\" open><summary><h2 id=\"toc-heading\">On this page</h2></summary>"
        ),
        "{}",
        rollout.body
    );
    for button in [
        "<button type=\"button\" class=\"link\" data-folds=\"open\">Expand all</button>",
        "<button type=\"button\" class=\"link\" data-folds=\"close\">Collapse all</button>",
    ] {
        assert!(page.body.contains(button), "{button}");
    }
    server.stop().await
}

#[tokio::test]
async fn the_document_view_renders_files_revisions_and_properties() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    assert!(view.body.contains("callout callout-warning"), "rendered");
    assert!(
        view.body
            .contains("href=\"/admin/documents/JD-2\">Second doc</a>"),
        "wiki link"
    );
    assert!(
        view.body.contains("wikilink unresolved"),
        "missing link marked"
    );
    assert!(view.body.contains("<div class=\"table-wrap\"><table>"));
    // Properties: tags as chips, a document ID linked, a URL linked out.
    assert!(view.body.contains("class=\"properties\""), "{}", view.body);
    assert!(
        view.body.contains("<span class=\"chip\">release</span>"),
        "{}",
        view.body
    );
    assert!(
        view.body
            .contains("href=\"/admin/documents/JD-2\">JD-2</a>"),
        "{}",
        view.body
    );
    assert!(
        view.body
            .contains("href=\"https://example.net/brief\" rel=\"noopener noreferrer\""),
        "{}",
        view.body
    );
    assert!(view.body.contains("steps_count"), "custom keys");
    assert!(view.body.contains("badge-status-draft"), "status badge");
    assert!(
        !view.body.contains("tags:\n"),
        "front matter is not shown as text"
    );
    // Mermaid needs Pele; without a PlantUML server the diagram is source.
    assert!(view.body.contains("/pele.global.js\""), "{}", view.body);
    assert!(!view.body.contains("<img"), "{}", view.body);
    assert!(view.body.contains("PlantUML diagram (source)"));
    // The contents list and the revision picker.
    assert!(view.body.contains("href=\"#h-rollout\""), "on this page");
    assert!(
        view.body
            .contains("href=\"/admin/documents/JD-1?version=1\""),
        "{}",
        view.body
    );
    // Pele sets `style` attributes on its SVG: only a page that loads it
    // allows them, and nothing else is loosened.
    let csp = view.header("content-security-policy").ok_or("no policy")?;
    assert_eq!(csp, format!("{CSP}; style-src-attr 'unsafe-inline'"));
    let second = server.get("/admin/documents/JD-2", Some(&cookie)).await?;
    assert!(
        !second.body.contains("pele.global.js"),
        "no Mermaid, no Pele"
    );
    assert_eq!(second.header("content-security-policy"), Some(CSP));
    server.stop().await
}

#[tokio::test]
async fn the_document_view_shows_the_source_old_revisions_files_and_refusals() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let source = server
        .get("/admin/documents/JD-1?view=source", Some(&cookie))
        .await?;
    assert!(
        source.body.contains("tags:"),
        "the stored file: {}",
        source.body
    );
    assert!(
        source.body.contains("&#62; [!warning] Mind the gap"),
        "escaped"
    );
    let first = server
        .get("/admin/documents/JD-1?version=1", Some(&cookie))
        .await?;
    assert!(first.body.contains("First draft."));
    assert!(!first.body.contains("Mind the gap"));
    assert!(first.body.contains("revision 1"), "{}", first.body);

    let multi = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert!(
        multi
            .body
            .contains("href=\"/admin/documents/JD-3?file=items%2Fone\""),
        "{}",
        multi.body
    );
    let file = server
        .get("/admin/documents/JD-3?file=items/one", Some(&cookie))
        .await?;
    assert_eq!(file.status, 200, "{}", file.body);
    assert!(file.body.contains("Item one body."));
    assert!(file.body.contains("planned"), "the file's own keys");
    assert!(!file.body.contains("The backlog."));

    let archived = server.get("/admin/documents/JD-4", Some(&cookie)).await?;
    assert_eq!(archived.status, 409, "{}", archived.body);
    assert!(archived.body.contains("archived"), "{}", archived.body);
    assert!(
        archived.body.contains("href=\"/admin/archive"),
        "{}",
        archived.body
    );
    let missing = server.get("/admin/documents/JD-99", Some(&cookie)).await?;
    assert_eq!(missing.status, 404);

    let tools: Vec<String> = server
        .audit()?
        .into_iter()
        .map(|(tool, _, _)| tool)
        .collect();
    assert!(
        tools.iter().any(|t| t == "admin:documents.get"),
        "{tools:?}"
    );
    server.stop().await
}

#[tokio::test]
async fn plantuml_diagrams_come_from_the_configured_server_only() -> TestResult<()> {
    let server = start_full(
        |c| c.admin.web_plantuml_url = "https://plantuml.example.net/plantuml".into(),
        fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert!(
        view.body
            .contains("<img src=\"https://plantuml.example.net/plantuml/svg/"),
        "{}",
        view.body
    );
    let csp = view.header("content-security-policy").ok_or("no policy")?;
    assert!(
        csp.contains("img-src 'self' data: https://plantuml.example.net;"),
        "{csp}"
    );
    let list = server
        .get("/admin/documents?project=joedocs", Some(&cookie))
        .await?;
    let tools: Vec<String> = server
        .audit()?
        .into_iter()
        .map(|(tool, _, _)| tool)
        .collect();
    assert!(
        tools.iter().any(|t| t == "admin:documents.list"),
        "{tools:?}"
    );
    assert_eq!(list.status, 200);
    server.stop().await
}

#[tokio::test]
async fn with_the_plantuml_cli_no_diagram_goes_to_the_server() -> TestResult<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = TempDir::new()?;
    let tool = bin.path().join("plantuml");
    std::fs::write(&tool, "#!/bin/sh\n")?;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755))?;
    let path = bin.path().display().to_string();
    let server = start_options(
        |c| {
            c.admin.web_plantuml_url = "https://plantuml.example.net/plantuml".into();
            c.admin.use_plantuml_cli = true;
        },
        |options| {
            let mut config = Config::default();
            config.admin.web_plantuml_url = "https://plantuml.example.net/plantuml".into();
            config.admin.use_plantuml_cli = true;
            options.choose_diagrams(
                &config,
                &joedocs::env::MapEnv::new().with("PATH", path),
                &joedocs::fs::RealFs,
            );
            assert_eq!(
                options.web.as_ref().map(|w| w.diagrams.clone()),
                Some(joedocs::web::plantuml::Diagrams::Cli(tool.clone()))
            );
        },
        fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(view.status, 200);
    assert!(!view.body.contains("plantuml.example.net"), "{}", view.body);
    let csp = view.header("content-security-policy").ok_or("no policy")?;
    assert!(csp.contains("img-src 'self' data:;"), "{csp}");
    server.stop().await
}

/// A fake `plantuml` in its own directory: it records its arguments,
/// environment and stdin, counts its runs in `runs`, tracks how many run at
/// once in `most`, then prints `<svg>` (or runs `extra` first).
fn fake_plantuml(extra: &str) -> TestResult<(TempDir, std::path::PathBuf)> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new()?;
    let d = dir.path().display();
    let script = format!(
        "#!/bin/sh\necho \"$@\" > '{d}/args'\nenv > '{d}/env'\ncat > '{d}/stdin'\nmkdir -p '{d}/active'\ntouch \"{d}/active/$$\"\nls '{d}/active' | wc -l >> '{d}/most'\necho run >> '{d}/runs'\n{extra}\nrm -f \"{d}/active/$$\"\nprintf '<svg xmlns=\"http://www.w3.org/2000/svg\"><text>drawn</text></svg>'\n"
    );
    let tool = dir.path().join("plantuml");
    std::fs::write(&tool, script)?;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755))?;
    Ok((dir, tool))
}

fn runs(tool_dir: &std::path::Path) -> usize {
    std::fs::read_to_string(tool_dir.join("runs")).map_or(0, |text| text.lines().count())
}

/// A document JD-1 with `blocks` `PlantUML` diagrams (`A -> B1`, ...).
fn diagram_fixture(blocks: usize) -> impl FnOnce(&mut Store) -> TestResult<()> {
    move |store: &mut Store| {
        use joedocs::store::{Actor, NewDocument};
        store.add_project("joedocs", "JD", None)?;
        let mut body = String::new();
        for n in 1..=blocks {
            body.push_str("```plantuml\nA -> B");
            body.push_str(&n.to_string());
            body.push_str("\n```\n\n");
        }
        store.create(
            &Actor::new("laptop-key", "claude-code"),
            NewDocument {
                project: "joedocs".into(),
                title: "Diagrams".into(),
                content: body,
                ..NewDocument::default()
            },
        )?;
        Ok(())
    }
}

async fn start_drawing(
    tool: &std::path::Path,
    timeout: std::time::Duration,
    setup: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<Server> {
    let tool = tool.to_path_buf();
    start_options(
        |c| c.admin.use_plantuml_cli = true,
        move |options| {
            if let Some(web) = options.web.as_mut() {
                web.diagrams = joedocs::web::plantuml::Diagrams::Cli(tool);
                web.diagram_timeout = timeout;
            }
        },
        setup,
    )
    .await
}

/// From another store on the same files: appends `A -> C` to JD-1, then
/// checks a backup leaves the image cache out and `check` ignores it.
fn append_a_diagram_and_back_up(root: &std::path::Path) -> TestResult<()> {
    let paths = joedocs::store::Paths {
        home: root.join("vault"),
        state_dir: root.join("state"),
    };
    let mut other = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(GitCli::new(paths.git_dir(), &paths.home)),
        Arc::new(FixedClock::at(1_793_000_100)),
    )?;
    other.append(
        &joedocs::store::Actor::new("laptop-key", "claude-code"),
        "JD-1",
        "```plantuml\nA -> C\n```\n",
        None,
        None,
    )?;
    // A backup leaves the cache out; check ignores it.
    let backup = root.join("backup.tgz");
    joedocs::backup::create(&other, &backup)?;
    let mut archive =
        tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(&backup)?));
    let mut names = Vec::new();
    for entry in archive.entries()? {
        names.push(entry?.path()?.display().to_string());
    }
    assert!(names.iter().any(|n| n.contains("history")), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("cache")), "{names:?}");
    let report = other.check()?;
    // Its single-file documents are from before 0.7.0 (JD-124 REQ-12).
    assert_eq!(report.problems(), report.single_file.len(), "{report:?}");
    Ok(())
}

#[tokio::test]
async fn diagrams_are_drawn_once_by_the_cli_and_cached_by_their_source() -> TestResult<()> {
    use joedocs::web::plantuml::Diagram;
    let (tool_dir, tool) = fake_plantuml("")?;
    let server = start_drawing(
        &tool,
        std::time::Duration::from_secs(10),
        diagram_fixture(1),
    )
    .await?;
    let cookie = server.login().await?;
    let first = Diagram::of("A -> B1\n");
    let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let src = format!("/admin/diagrams/{}.svg", first.key);
    assert!(
        page.body.contains(&format!("<img src=\"{src}\"")),
        "{}",
        page.body
    );
    let csp = page.header("content-security-policy").ok_or("no policy")?;
    assert!(csp.contains("img-src 'self' data:;"), "{csp}");
    let cache = server.dir.path().join("state/cache/plantuml");
    assert_eq!(
        std::fs::read_to_string(cache.join(format!("{}.puml", first.key)))?,
        "@startuml\nA -> B1\n@enduml\n"
    );
    assert_eq!(
        runs(tool_dir.path()),
        0,
        "drawn only when the image is asked for"
    );

    let image = server.get(&src, Some(&cookie)).await?;
    assert_eq!(image.status, 200, "{}", image.body);
    assert_eq!(image.header("content-type"), Some("image/svg+xml"));
    assert_eq!(image.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        image.header("content-security-policy"),
        Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
    );
    assert_eq!(
        image.header("cache-control"),
        Some("private, max-age=31536000, immutable")
    );
    assert!(image.body.contains("<text>drawn</text>"), "{}", image.body);
    assert!(cache.join(format!("{}.svg", first.key)).is_file());
    // The command line, the sandbox and the cleared environment.
    assert_eq!(
        std::fs::read_to_string(tool_dir.path().join("args"))?,
        "-tsvg -pipe\n"
    );
    assert_eq!(
        std::fs::read_to_string(tool_dir.path().join("stdin"))?,
        "@startuml\nA -> B1\n@enduml\n"
    );
    let env = std::fs::read_to_string(tool_dir.path().join("env"))?;
    assert!(env.contains("PLANTUML_SECURITY_PROFILE=SANDBOX\n"), "{env}");
    assert!(
        env.contains(&format!("HOME={}\n", cache.display())),
        "{env}"
    );
    assert!(!env.contains("CARGO"), "the environment is cleared: {env}");

    // Viewed again, nothing is drawn again.
    server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(server.get(&src, Some(&cookie)).await?.status, 200);
    assert_eq!(runs(tool_dir.path()), 1);

    // A changed diagram has a new key and is drawn once more.
    append_a_diagram_and_back_up(server.dir.path())?;
    let second = Diagram::of("A -> C\n");
    let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert!(page.body.contains(&second.key), "{}", page.body);
    let src2 = format!("/admin/diagrams/{}.svg", second.key);
    assert_eq!(server.get(&src2, Some(&cookie)).await?.status, 200);
    assert_eq!(runs(tool_dir.path()), 2);

    // Not a key, or a key with no saved source: 404. No session: refused.
    for path in [
        "/admin/diagrams/nothex.svg",
        "/admin/diagrams/0000000000000000000000000000000000000000.svg",
        &format!("/admin/diagrams/{}.png", first.key),
    ] {
        assert_eq!(server.get(path, Some(&cookie)).await?.status, 404, "{path}");
    }
    let anonymous = server.get(&src, None).await?;
    assert!(
        anonymous.status >= 300 && anonymous.status != 200,
        "{}",
        anonymous.status
    );
    assert!(!anonymous.body.contains("drawn"));
    assert_eq!(runs(tool_dir.path()), 2);
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    assert!(tools.iter().any(|t| t == "admin:web.diagram"), "{tools:?}");
    server.stop().await
}

#[tokio::test]
async fn a_diagram_that_takes_too_long_is_a_502_and_not_cached() -> TestResult<()> {
    use joedocs::web::plantuml::Diagram;
    let (tool_dir, tool) = fake_plantuml("sleep 5")?;
    let server = start_drawing(
        &tool,
        std::time::Duration::from_millis(300),
        diagram_fixture(1),
    )
    .await?;
    let cookie = server.login().await?;
    server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let key = Diagram::of("A -> B1\n").key;
    let started = std::time::Instant::now();
    let image = server
        .get(&format!("/admin/diagrams/{key}.svg"), Some(&cookie))
        .await?;
    assert_eq!(image.status, 502, "{}", image.body);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "killed"
    );
    let cache = server.dir.path().join("state/cache/plantuml");
    assert!(!cache.join(format!("{key}.svg")).exists());
    assert_eq!(runs(tool_dir.path()), 1);
    server.stop().await
}

#[tokio::test]
async fn an_error_image_with_a_failing_exit_is_still_served_and_cached() -> TestResult<()> {
    use joedocs::web::plantuml::Diagram;
    // PlantUML draws a syntax error as an image and exits 200.
    let (tool_dir, tool) = fake_plantuml("trap 'exit 200' EXIT")?;
    let server = start_drawing(
        &tool,
        std::time::Duration::from_secs(10),
        diagram_fixture(1),
    )
    .await?;
    let cookie = server.login().await?;
    server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let path = format!("/admin/diagrams/{}.svg", Diagram::of("A -> B1\n").key);
    let image = server.get(&path, Some(&cookie)).await?;
    assert_eq!(image.status, 200, "{}", image.body);
    assert!(image.body.contains("drawn"));
    assert_eq!(server.get(&path, Some(&cookie)).await?.status, 200);
    assert_eq!(runs(tool_dir.path()), 1);
    server.stop().await
}

#[tokio::test]
#[ignore = "needs the real plantuml on PATH; run with --run-ignored"]
async fn the_real_plantuml_draws_in_its_sandbox() -> TestResult<()> {
    use joedocs::web::plantuml::{Diagram, Diagrams};
    let mut config = Config::default();
    config.admin.use_plantuml_cli = true;
    let path = std::env::var("PATH").unwrap_or_default();
    let (diagrams, missing) = Diagrams::choose(
        true,
        "",
        &joedocs::env::MapEnv::new().with("PATH", path),
        &joedocs::fs::RealFs,
    );
    assert_eq!(missing, None, "no plantuml on PATH");
    let host = std::fs::read_to_string("/etc/hostname")?.trim().to_owned();
    let setup = |store: &mut Store| -> TestResult<()> {
        use joedocs::store::{Actor, NewDocument};
        store.add_project("joedocs", "JD", None)?;
        store.create(
            &Actor::new("laptop-key", "claude-code"),
            NewDocument {
                project: "joedocs".into(),
                title: "Real".into(),
                content: "```plantuml\n@startuml\nBob -> Alice : hello\n@enduml\n```\n\n```plantuml\n@startuml\n!include /etc/hostname\nA -> B\n@enduml\n```\n".into(),
                ..NewDocument::default()
            },
        )?;
        Ok(())
    };
    let server = start_options(
        |c| c.admin.use_plantuml_cli = true,
        move |options| {
            if let Some(web) = options.web.as_mut() {
                web.diagrams = diagrams;
            }
        },
        setup,
    )
    .await?;
    let cookie = server.login().await?;
    server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let hello = Diagram::of("@startuml\nBob -> Alice : hello\n@enduml\n");
    let image = server
        .get(&format!("/admin/diagrams/{}.svg", hello.key), Some(&cookie))
        .await?;
    assert_eq!(image.status, 200, "{}", image.body);
    assert!(
        image.body.contains("<svg") && image.body.contains("Alice"),
        "{}",
        image.body
    );
    assert!(!image.body.contains("<script"), "{}", image.body);
    println!(
        "hello: {} bytes, {:?}",
        image.bytes.len(),
        image.header("content-security-policy")
    );
    let include = Diagram::of("@startuml\n!include /etc/hostname\nA -> B\n@enduml\n");
    let refused = server
        .get(
            &format!("/admin/diagrams/{}.svg", include.key),
            Some(&cookie),
        )
        .await?;
    assert_eq!(
        refused.status, 200,
        "PlantUML draws the error: {}",
        refused.body
    );
    println!(
        "include: {} bytes, error text: {}",
        refused.bytes.len(),
        refused.body.contains("cannot include")
    );
    assert!(
        !host.is_empty() && !refused.body.contains(&host),
        "{}",
        refused.body
    );
    server.stop().await
}

#[tokio::test]
async fn at_most_two_diagrams_are_drawn_at_once() -> TestResult<()> {
    use joedocs::web::plantuml::Diagram;
    let (tool_dir, tool) = fake_plantuml("sleep 0.4")?;
    let server = start_drawing(
        &tool,
        std::time::Duration::from_secs(10),
        diagram_fixture(4),
    )
    .await?;
    let cookie = server.login().await?;
    server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let path = |n: u32| {
        format!(
            "/admin/diagrams/{}.svg",
            Diagram::of(&format!("A -> B{n}\n")).key
        )
    };
    let (p1, p2, p3, p4) = (path(1), path(2), path(3), path(4));
    let replies = tokio::join!(
        server.get(&p1, Some(&cookie)),
        server.get(&p2, Some(&cookie)),
        server.get(&p3, Some(&cookie)),
        server.get(&p4, Some(&cookie)),
    );
    for reply in [replies.0, replies.1, replies.2, replies.3] {
        assert_eq!(reply?.status, 200);
    }
    assert_eq!(runs(tool_dir.path()), 4);
    let most = std::fs::read_to_string(tool_dir.path().join("most"))?;
    let most = most
        .lines()
        .filter_map(|l| l.trim().parse::<u32>().ok())
        .max();
    assert_eq!(most, Some(2), "two at once, not more");
    server.stop().await
}

// --- STEP-07: search -------------------------------------------------------------

/// The STEP-06 vault, plus a note in `notes` whose body needs escaping.
fn search_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    fixture(store)?;
    store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: "notes".into(),
            doc_type: Some("notes".into()),
            title: "Cartoon".into(),
            content: "Tom & Jerry <script>alert(1)</script> chase each other.\n".into(),
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

/// The command lines whose results the Search page must match, as
/// `(joedocs search arguments, the same search as a page query)`.
const SAME_AS_THE_CLI: [(&[&str], &str); 9] = [
    (&["gap OR body"], "q=gap+OR+body"),
    (
        &["-p", "joedocs", "-t", "plans"],
        "project=joedocs&type=plans",
    ),
    (&["-s", "approved"], "status=approved"),
    (&["-F", "state=planned"], "filter=state%3Dplanned"),
    (
        &["--filters", "{\"steps_count\": {\"gt\": 2}}"],
        "filters=%7B%22steps_count%22%3A+%7B%22gt%22%3A+2%7D%7D",
    ),
    (&["-p", "notes", "chase"], "project=notes&q=chase"),
    (&["-p", "joedocs", "chase"], "project=joedocs&q=chase"),
    (&["title:second"], "q=title%3Asecond"),
    (&["body:second"], "q=body%3Asecond"),
];

/// `ID` or `ID?file=FILE` for each hit of `joedocs search args`.
fn cli_hits(store: &Store, args: &[&str]) -> TestResult<Vec<String>> {
    use clap::Parser as _;
    let mut all = vec!["joedocs", "search"];
    all.extend_from_slice(args);
    let joedocs::Command::Search(args) = joedocs::Cli::try_parse_from(all)?.command else {
        return Err("not a search".into());
    };
    let spec = joedocs::browse::SearchSpec::from_args(&args)?;
    let reply = joedocs::browse::search(store, &spec)?;
    let items = reply["items"].as_array().ok_or("no items")?;
    Ok(items
        .iter()
        .map(|hit| match hit["file"].as_str() {
            Some(file) => format!("{}?file={}", hit["id"].as_str().unwrap_or(""), file),
            None => hit["id"].as_str().unwrap_or("").to_owned(),
        })
        .collect())
}

/// `ID` or `ID?file=FILE` for each hit linked from a results page, in order.
fn page_hits(body: &str) -> Vec<String> {
    let mut hits: Vec<String> = Vec::new();
    for part in body
        .split("<a class=\"hit-link\" href=\"/admin/documents/")
        .skip(1)
    {
        let href = part.split('"').next().unwrap_or("");
        let hit = href.replace("%2F", "/");
        if !hits.contains(&hit) {
            hits.push(hit);
        }
    }
    hits
}

#[tokio::test]
async fn search_matches_the_command_line_and_links_each_file() -> TestResult<()> {
    let expected = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&expected);
    let server = start_full(
        |_| {},
        move |store| {
            search_fixture(store)?;
            let mut out = record.lock().map_err(|_| "poisoned")?;
            for (args, _) in SAME_AS_THE_CLI {
                out.push(cli_hits(store, args)?);
            }
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let expected = expected.lock().map_err(|_| "poisoned")?.clone();
    for ((args, query), want) in SAME_AS_THE_CLI.iter().zip(&expected) {
        let page = server
            .get(&format!("/admin/search?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert_eq!(&page_hits(&page.body), want, "{args:?} / {query}");
    }
    // The searches above cover a main file, a sub-file, every filter and an
    // empty result; check the fixture really gives them.
    assert_eq!(expected[0], ["JD-3?file=items/one", "JD-1"]);
    assert_eq!(expected[1], ["JD-1"]);
    assert_eq!(expected[2], ["JD-2"]);
    assert_eq!(expected[3], ["JD-3?file=items/one"]);
    assert_eq!(expected[4], ["JD-1"]);
    assert_eq!(expected[5], ["NT-1"]);
    assert_eq!(expected[6], Vec::<String>::new());
    // "Second" is JD-2's title and in a link in JD-1's body.
    assert_eq!(expected[7], ["JD-2"]);
    assert_eq!(expected[8], ["JD-1"]);

    let both = server
        .get("/admin/search?q=gap+OR+body", Some(&cookie))
        .await?;
    assert!(
        both.body
            .contains("<a class=\"hit-link\" href=\"/admin/documents/JD-3?file=items%2Fone\">"),
        "a sub-file hit opens that file: {}",
        both.body
    );
    assert!(both.body.contains("items/one"), "the file is named");
    assert!(
        both.body.contains("value=\"gap OR body\""),
        "the query stays in the form"
    );
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    assert!(
        tools.iter().any(|t| t == "admin:documents.search"),
        "{tools:?}"
    );
    server.stop().await
}

#[tokio::test]
async fn search_snippets_mark_matches_and_escape_the_rest() -> TestResult<()> {
    let server = start_full(|_| {}, search_fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/search?q=chase", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("<mark>chase</mark>"), "{}", page.body);
    assert!(page.body.contains("Tom &#38; Jerry"), "{}", page.body);
    assert!(
        page.body
            .contains("&#60;script&#62;alert(1)&#60;/script&#62;")
    );
    assert!(!page.body.contains("<script>alert"), "never raw");
    assert!(!page.body.contains('«'), "the markers are replaced");
    server.stop().await
}

#[tokio::test]
async fn search_shows_the_store_message_pages_and_answers_htmx_with_a_fragment() -> TestResult<()> {
    let server = start_full(|_| {}, search_fixture).await?;
    let cookie = server.login().await?;
    for (query, message) in [
        ("q=-gap", "needs at least one word to find"),
        (
            "filters=%7B%22steps_count%22%3A%7B%22bogus%22%3A1%7D%7D",
            "bogus",
        ),
        ("filters=%5B1%5D", "must be a JSON object"),
        ("filter=nokey", "KEY=VALUE"),
        // An unknown type is refused by the address check, as Documents
        // refuses one (JD-100 REQ-14): see
        // `search_refuses_unknown_projects_types_and_statuses`.
    ] {
        let page = server
            .get(&format!("/admin/search?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 400, "{query}: {}", page.body);
        assert!(page.body.contains(message), "{query}: {}", page.body);
        assert!(
            page.body.contains("<form"),
            "the form stays usable: {query}"
        );
    }

    let first = server
        .get("/admin/search?q=gap+OR+body&limit=1", Some(&cookie))
        .await?;
    assert_eq!(page_hits(&first.body), ["JD-3?file=items/one"]);
    assert!(
        first
            .body
            .contains("href=\"/admin/search?q=gap+OR+body&#38;start=2&#38;limit=1\""),
        "the next page keeps the query: {}",
        first.body
    );
    let second = server
        .get("/admin/search?q=gap+OR+body&start=2&limit=1", Some(&cookie))
        .await?;
    assert_eq!(page_hits(&second.body), ["JD-1"]);
    assert!(
        second
            .body
            .contains("href=\"/admin/search?q=gap+OR+body&#38;limit=1\""),
        "the previous page: {}",
        second.body
    );

    // Search as you type: the form reloads only the results region.
    let empty = server.get("/admin/search", Some(&cookie)).await?;
    assert_eq!(empty.status, 200);
    assert_eq!(page_hits(&empty.body), Vec::<String>::new());
    for needle in [
        "hx-get=\"/admin/search\"",
        "hx-trigger=\"input changed delay:300ms, change, submit\"",
        "hx-target=\"#results\"",
        "hx-push-url=\"true\"",
        "id=\"results\"",
    ] {
        assert!(empty.body.contains(needle), "{needle}: {}", empty.body);
    }
    let headers =
        |kind: &str| format!("Cookie: {cookie}\r\nHX-Request: true\r\nHX-Request-Type: {kind}\r\n");
    let fragment = server
        .send("GET", "/admin/search?q=chase", &headers("partial"), "")
        .await?;
    assert_eq!(fragment.status, 200);
    assert_eq!(page_hits(&fragment.body), ["NT-1"]);
    assert!(!fragment.body.contains("<html"), "{}", fragment.body);
    assert!(!fragment.body.contains("skip-link"), "no layout");
    let refused = server
        .send("GET", "/admin/search?q=-gap", &headers("partial"), "")
        .await?;
    assert_eq!(refused.status, 400);
    assert!(refused.body.contains("needs at least one word"));
    assert!(
        !refused.body.contains("<html"),
        "an error is a fragment too"
    );
    // A history restore asks for the whole page.
    let restore = server
        .send("GET", "/admin/search?q=chase", &headers("full"), "")
        .await?;
    assert!(restore.body.contains("<html"), "{}", restore.body);
    server.stop().await
}

// --- STEP-08: history, diff and downloads -----------------------------------------

/// The STEP-06 vault, with the backlog's file edited (with text that needs
/// escaping) and then renamed: JD-3 revisions 1 create, 2 add `items/one`,
/// 3 edit it, 4 rename it to `items/first`.
fn history_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::Actor;
    fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    store.update_file(
        &actor,
        "JD-3",
        "items/one",
        "Item one body.\nNow with <b>bold</b> & more.\n",
        &joedocs::document::front_matter::Fields::new(),
        None,
        Some("Edit item one"),
    )?;
    store.rename_file(&actor, "JD-3", "items/one", "items/first", None)?;
    Ok(())
}

/// What the command line gives on the same store, for comparison.
#[derive(Default, Clone)]
struct Cli {
    /// Revision numbers of each history in [`HISTORIES`].
    histories: Vec<Vec<u64>>,
    /// `(added, removed)` lines of each diff in [`DIFFS`].
    diffs: Vec<(Vec<String>, Vec<String>)>,
    /// `joedocs get -f` of JD-1, of JD-1 at revision 1 and of
    /// `items/first`; then `get --archive` of JD-3.
    files: Vec<Vec<u8>>,
}

const HISTORIES: [(&[&str], &str); 4] = [
    (&["JD-1"], "/admin/documents/JD-1/history"),
    (&["JD-3"], "/admin/documents/JD-3/history"),
    (
        &["JD-3", "-P", "items/first"],
        "/admin/documents/JD-3/history?file=items%2Ffirst",
    ),
    (
        &["JD-3", "--start", "2", "-n", "1"],
        "/admin/documents/JD-3/history?start=2&limit=1",
    ),
];

const DIFFS: [(&[&str], &str); 3] = [
    (
        &["JD-1", "--from", "1"],
        "/admin/documents/JD-1/diff?from=1",
    ),
    (
        &["JD-3", "--from", "2", "--to", "4", "-P", "items/first"],
        "/admin/documents/JD-3/diff?from=2&to=4&file=items%2Ffirst",
    ),
    (
        &["JD-3", "--from", "1", "--to", "3"],
        "/admin/documents/JD-3/diff?from=1&to=3",
    ),
];

fn cli_json(store: &Store, args: &[&str]) -> TestResult<serde_json::Value> {
    use clap::Parser as _;
    let all: Vec<&str> = std::iter::once("joedocs")
        .chain(args.iter().copied())
        .collect();
    Ok(match joedocs::Cli::try_parse_from(all)?.command {
        joedocs::Command::History(args) => joedocs::browse::history(store, &args)?,
        joedocs::Command::Diff(args) => joedocs::browse::diff(store, &args)?,
        _ => return Err("not history or diff".into()),
    })
}

fn record_cli(store: &mut Store, out: &std::sync::Mutex<Cli>) -> TestResult<()> {
    history_fixture(store)?;
    let mut cli = out.lock().map_err(|_| "poisoned")?;
    for (args, _) in HISTORIES {
        let args: Vec<&str> = std::iter::once("history")
            .chain(args.iter().copied())
            .collect();
        let reply = cli_json(store, &args)?;
        let revisions = reply["revisions"].as_array().ok_or("no revisions")?;
        cli.histories.push(
            revisions
                .iter()
                .map(|r| r["revision"].as_u64().unwrap_or(0))
                .collect(),
        );
    }
    for (args, _) in DIFFS {
        let args: Vec<&str> = std::iter::once("diff")
            .chain(args.iter().copied())
            .collect();
        let reply = cli_json(store, &args)?;
        let diff = reply["diff"].as_str().ok_or("no diff")?;
        let lines = |sign: char, header: &str| {
            diff.lines()
                .filter(|l| l.starts_with(sign) && !l.starts_with(header))
                .map(|l| l[1..].to_owned())
                .collect::<Vec<_>>()
        };
        cli.diffs.push((lines('+', "+++"), lines('-', "---")));
    }
    cli.files
        .push(joedocs::admin::fetch(store, "JD-1", None)?.into_bytes());
    cli.files
        .push(joedocs::admin::fetch(store, "JD-1", Some(1))?.into_bytes());
    cli.files
        .push(joedocs::admin::fetch_file(store, "JD-3", "items/first", None)?.into_bytes());
    cli.files
        .push(joedocs::admin::folder_archive(store, "JD-3", None)?);
    Ok(())
}

async fn start_history() -> TestResult<(Server, Cli)> {
    let cli = Arc::new(std::sync::Mutex::new(Cli::default()));
    let record = Arc::clone(&cli);
    let server = start_full(|_| {}, move |store| record_cli(store, &record)).await?;
    let cli = cli.lock().map_err(|_| "poisoned")?.clone();
    Ok((server, cli))
}

/// The revision numbers of a history page's rows, in order.
fn rows(body: &str) -> Vec<u64> {
    body.split("<tr data-revision=\"")
        .skip(1)
        .filter_map(|part| part.split('"').next()?.parse().ok())
        .collect()
}

/// `text` as Askama escapes it.
fn escaped(text: &str) -> String {
    text.replace('&', "&#38;")
        .replace('<', "&#60;")
        .replace('>', "&#62;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

#[tokio::test]
async fn history_lists_revisions_as_the_command_line_does() -> TestResult<()> {
    let (server, cli) = start_history().await?;
    let cookie = server.login().await?;
    for ((args, path), want) in HISTORIES.iter().zip(&cli.histories) {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_eq!(&rows(&page.body), want, "{args:?} / {path}");
    }
    assert_eq!(cli.histories[1], [4, 3, 2, 1], "newest first");
    assert_eq!(cli.histories[2], [4, 3, 2], "the file across its rename");
    assert_eq!(cli.histories[3], [3]);

    let page = server
        .get("/admin/documents/JD-3/history", Some(&cookie))
        .await?;
    for expected in [
        "Edit item one",
        "laptop-key",
        "claude-code",
        "<code>rename</code>",
        // Each row opens that revision and its diff with the one before.
        "href=\"/admin/documents/JD-3?version=3\"",
        "href=\"/admin/documents/JD-3/diff?from=2&#38;to=3\"",
        "href=\"/admin/documents/JD-3\"",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    assert!(
        !page.body.contains("diff?from=0"),
        "the first revision has nothing before it"
    );
    let file = server
        .get(
            "/admin/documents/JD-3/history?file=items%2Ffirst",
            Some(&cookie),
        )
        .await?;
    assert!(
        file.body
            .contains("href=\"/admin/documents/JD-3?file=items%2Fone&#38;version=3\""),
        "a row opens the file by its name at that revision: {}",
        file.body
    );
    assert!(
        file.body
            .contains("href=\"/admin/documents/JD-3/diff?from=3&#38;to=4&#38;file=items%2Ffirst\""),
        "{}",
        file.body
    );
    let first = server
        .get("/admin/documents/JD-3/history?limit=1", Some(&cookie))
        .await?;
    assert_eq!(rows(&first.body), [4]);
    assert!(
        first
            .body
            .contains("href=\"/admin/documents/JD-3/history?start=2&#38;limit=1\""),
        "{}",
        first.body
    );
    let missing = server
        .get("/admin/documents/JD-3/history?file=nope", Some(&cookie))
        .await?;
    assert_eq!(missing.status, 404, "{}", missing.body);
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    assert!(
        tools.iter().any(|t| t == "admin:documents.history"),
        "{tools:?}"
    );
    server.stop().await
}

#[tokio::test]
async fn diffs_mark_the_lines_the_command_line_shows() -> TestResult<()> {
    let (server, cli) = start_history().await?;
    let cookie = server.login().await?;
    for ((args, path), (added, removed)) in DIFFS.iter().zip(&cli.diffs) {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert!(!added.is_empty() || !removed.is_empty(), "{args:?}");
        for line in added {
            let html = format!(
                "<span class=\"diff-line diff-add\">+{}</span>",
                escaped(line)
            );
            assert!(page.body.contains(&html), "{args:?}: {html}\n{}", page.body);
        }
        for line in removed {
            let html = format!(
                "<span class=\"diff-line diff-del\">-{}</span>",
                escaped(line)
            );
            assert!(page.body.contains(&html), "{args:?}: {html}\n{}", page.body);
        }
        assert!(page.body.contains("diff-hunk"), "{path}");
        assert!(!page.body.contains("<b>bold</b>"), "never raw: {path}");
    }
    assert!(
        cli.diffs[1]
            .0
            .iter()
            .any(|l| l.contains("<b>bold</b> & more")),
        "the fixture has text to escape: {:?}",
        cli.diffs[1]
    );
    let same = server
        .get("/admin/documents/JD-1/diff?from=2&to=2", Some(&cookie))
        .await?;
    assert_eq!(same.status, 200);
    assert!(same.body.contains("No changes"), "{}", same.body);
    let missing = server
        .get("/admin/documents/JD-1/diff?from=99", Some(&cookie))
        .await?;
    assert_eq!(missing.status, 400, "{}", missing.body);
    assert!(
        missing.body.contains("JD-1 has revisions 1 to 2"),
        "the store's message: {}",
        missing.body
    );
    // By the name it had before its rename at revision 4 (JD-174 R2-MED-03).
    let renamed = server
        .get(
            "/admin/documents/JD-3/diff?from=2&to=4&file=items%2Fone",
            Some(&cookie),
        )
        .await?;
    assert_eq!(renamed.status, 404, "{}", renamed.body);
    assert!(
        renamed.body.contains("no file items/one at revision 4"),
        "{}",
        renamed.body
    );
    let no_from = server
        .get("/admin/documents/JD-1/diff", Some(&cookie))
        .await?;
    assert_eq!(no_from.status, 400, "{}", no_from.body);
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    assert!(
        tools.iter().any(|t| t == "admin:documents.diff"),
        "{tools:?}"
    );
    server.stop().await
}

#[tokio::test]
async fn downloads_hold_the_bytes_the_command_line_writes() -> TestResult<()> {
    let (server, cli) = start_history().await?;
    let cookie = server.login().await?;
    for (path, name, bytes) in [
        ("/admin/documents/JD-1/download", "JD-1.md", &cli.files[0]),
        (
            "/admin/documents/JD-1/download?version=1",
            "JD-1-r1.md",
            &cli.files[1],
        ),
        (
            "/admin/documents/JD-3/download?file=items%2Ffirst",
            "JD-3-items-first.md",
            &cli.files[2],
        ),
    ] {
        let reply = server.get(path, Some(&cookie)).await?;
        assert_eq!(reply.status, 200, "{path}: {}", reply.body);
        assert_eq!(
            reply.header("content-disposition"),
            Some(format!("attachment; filename=\"{name}\"").as_str()),
            "{path}"
        );
        assert_eq!(
            reply.header("content-type"),
            Some("text/markdown; charset=utf-8"),
            "{path}"
        );
        assert_eq!(&reply.bytes, bytes, "{path}");
    }
    let archive = server
        .get("/admin/documents/JD-3/download?archive=true", Some(&cookie))
        .await?;
    assert_eq!(archive.status, 200, "{}", archive.body);
    assert_eq!(archive.header("content-type"), Some("application/gzip"));
    assert_eq!(
        archive.header("content-disposition"),
        Some("attachment; filename=\"JD-3.tgz\"")
    );
    joedocs::admin::check_folder_archive(&archive.bytes)?;
    assert_eq!(archive.bytes, cli.files[3]);
    let single = server
        .get("/admin/documents/JD-1/download?archive=true", Some(&cookie))
        .await?;
    assert_eq!(single.status, 400);
    assert!(
        single.body.contains("single-file document"),
        "{}",
        single.body
    );

    // The document view offers the downloads and the History tab.
    let view = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    for link in [
        "href=\"/admin/documents/JD-3/download?version=4\"",
        "href=\"/admin/documents/JD-3/download?archive=true&#38;version=4\"",
        "href=\"/admin/documents/JD-3/history\"",
    ] {
        assert!(view.body.contains(link), "{link}: {}", view.body);
    }
    let old = server
        .get(
            "/admin/documents/JD-3?file=items%2Ffirst&version=3",
            Some(&cookie),
        )
        .await?;
    assert_eq!(
        old.status, 404,
        "items/first did not exist yet at revision 3"
    );
    let old = server
        .get(
            "/admin/documents/JD-3?file=items%2Fone&version=3",
            Some(&cookie),
        )
        .await?;
    assert!(
        old.body
            .contains("href=\"/admin/documents/JD-3/download?file=items%2Fone&#38;version=3\""),
        "{}",
        old.body
    );
    assert!(
        old.body
            .contains("href=\"/admin/documents/JD-3/history?file=items%2Fone\""),
        "{}",
        old.body
    );
    server.stop().await
}

// --- STEP-09: projects and API keys ------------------------------------------------

impl Server {
    /// Posts `fields` (and the CSRF token, when given) from this server's
    /// own origin with the session `cookie`.
    async fn post_form(
        &self,
        path: &str,
        cookie: &str,
        csrf: Option<&str>,
        fields: &[(&str, &str)],
    ) -> TestResult<Reply> {
        let mut pairs: Vec<(&str, &str)> = fields.to_vec();
        if let Some(csrf) = csrf {
            pairs.push(("csrf", csrf));
        }
        let headers = format!(
            "Cookie: {cookie}\r\nOrigin: {}\r\nSec-Fetch-Site: same-origin\r\n",
            self.origin()
        );
        self.send("POST", path, &headers, &form(&pairs)).await
    }

    /// The status `/mcp` gives an `initialize` with `token`.
    async fn mcp_status(&self, token: &str) -> TestResult<u16> {
        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"raw","version":"1"}}}"#;
        let headers = format!(
            "Authorization: Bearer {token}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\n"
        );
        Ok(self.send("POST", "/mcp", &headers, init).await?.status)
    }

    /// Stops the server and keeps its directory, for the command line.
    async fn stop_keeping(self) -> TestResult<TempDir> {
        let Self {
            dir,
            mut stop,
            mut task,
            ..
        } = self;
        if let Some(stop) = stop.take() {
            stop.send(()).ok();
        }
        (&mut task).await??;
        Ok(dir)
    }
}

/// What `joedocs <args>` prints on the store in `dir`.
fn joedocs_cli(dir: &std::path::Path, args: &[&str]) -> TestResult<String> {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_joedocs"));
    cmd.env_clear()
        .env("HOME", dir)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("JOEDOCS__STORAGE__HOME", dir.join("vault"))
        .env("JOEDOCS__STORAGE__STATE_DIR", dir.join("state"))
        .current_dir(dir)
        .args(args);
    if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", profile);
    }
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The table row marked `data-<what>="<name>"`.
fn row_of<'a>(body: &'a str, what: &str, name: &str) -> &'a str {
    let marker = format!("<tr data-{what}=\"{name}\"");
    body.find(&marker).map_or("", |start| {
        let rest = &body[start..];
        &rest[..rest.find("</tr>").unwrap_or(rest.len())]
    })
}

#[tokio::test]
async fn projects_are_listed_and_added_with_the_rules_of_project_add() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/projects", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let joedocs = row_of(&page.body, "project", "joedocs");
    for expected in ["JD", "JoeDocs", "<td class=\"num\">3</td>", ">1</a>"] {
        assert!(joedocs.contains(expected), "{expected}: {joedocs}");
    }
    assert!(row_of(&page.body, "project", "notes").contains("NT"));

    let added = server
        .post_form(
            "/admin/projects",
            &cookie,
            Some(&csrf),
            &[("name", "alpha"), ("key", "AL"), ("title", "Alpha docs")],
        )
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    let location = added.header("location").ok_or("no location")?.to_owned();
    assert_eq!(location, "/admin/projects?added=alpha");
    let after = server.get(&location, Some(&cookie)).await?;
    assert!(
        after
            .body
            .contains("Added project alpha (key AL): Alpha docs"),
        "the message `project add` prints: {}",
        after.body
    );
    for (fields, status, message) in [
        (
            [("name", "Bad Name"), ("key", "BN"), ("title", "")],
            400,
            "must be lower-case letters, digits and &#39;-&#39;, starting with a letter or digit",
        ),
        (
            [("name", "beta"), ("key", "be"), ("title", "")],
            400,
            "must be 1 to 10 upper-case letters and digits, starting with a letter",
        ),
        (
            [("name", "joedocs"), ("key", "ZZ"), ("title", "")],
            409,
            "project joedocs already exists",
        ),
        (
            [("name", "beta"), ("key", "JD"), ("title", "")],
            409,
            "project key JD (used by joedocs) already exists",
        ),
    ] {
        let refused = server
            .post_form("/admin/projects", &cookie, Some(&csrf), &fields)
            .await?;
        assert_eq!(refused.status, status, "{fields:?}: {}", refused.body);
        assert!(
            refused.body.contains(message),
            "{fields:?}: {}",
            refused.body
        );
        assert!(
            refused
                .body
                .contains(&format!("value=\"{}\"", escaped(fields[0].1))),
            "the form keeps what was typed: {}",
            refused.body
        );
    }
    let no_csrf = server
        .post_form(
            "/admin/projects",
            &cookie,
            None,
            &[("name", "gamma"), ("key", "GA")],
        )
        .await?;
    assert_eq!(no_csrf.status, 403);
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    for tool in ["admin:projects.list", "admin:projects.add"] {
        assert!(tools.iter().any(|t| t == tool), "{tool}: {tools:?}");
    }

    let dir = server.stop_keeping().await?;
    let listed = joedocs_cli(dir.path(), &["project", "list"])?;
    let alpha = listed
        .lines()
        .find(|l| l.starts_with("alpha "))
        .ok_or("alpha is not listed")?;
    assert!(
        alpha.contains("AL") && alpha.contains("Alpha docs"),
        "{listed}"
    );
    assert!(
        !listed.contains("beta") && !listed.contains("gamma"),
        "{listed}"
    );
    Ok(())
}

/// Every log line the process writes from now on, as text.
fn capture_logs() -> Arc<std::sync::Mutex<Vec<u8>>> {
    #[derive(Clone)]
    struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut out) = self.0.lock() {
                out.extend_from_slice(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buffer = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Sink(Arc::clone(&buffer));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || sink.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).ok();
    buffer
}

/// The token on a reveal-once page.
fn revealed(body: &str) -> TestResult<String> {
    let marker = "<code id=\"new-token\">";
    let start = body.find(marker).ok_or("no token shown")? + marker.len();
    let end = body[start..].find('<').ok_or("unterminated token")?;
    Ok(body[start..start + end].to_owned())
}

/// Creates key `ci` with write on joedocs and read on notes, and returns
/// the reply that shows its token.
async fn create_ci_key(server: &Server, cookie: &str, csrf: &str) -> TestResult<Reply> {
    server
        .post_form(
            "/admin/keys",
            cookie,
            Some(csrf),
            &[
                ("name", "ci"),
                ("grant.joedocs", "write"),
                ("grant.notes", "read"),
            ],
        )
        .await
}

/// `joedocs key list` on the store in `dir`, and the line of key `name`.
fn key_list_line(dir: &std::path::Path, name: &str) -> TestResult<(String, String)> {
    let keys = joedocs_cli(dir, &["key", "list"])?;
    let line = keys
        .lines()
        .find(|l| l.starts_with(&format!("{name} ")))
        .ok_or("the key is not listed")?
        .to_owned();
    Ok((keys, line))
}

/// Each key action without its CSRF token is refused.
async fn every_key_action_needs_its_csrf_token(server: &Server, cookie: &str) -> TestResult<()> {
    for (action, fields) in [
        ("/admin/keys", vec![("name", "other")]),
        (
            "/admin/keys/ci/grant",
            vec![("project", "notes"), ("permission", "read")],
        ),
        ("/admin/keys/ci/ungrant", vec![("project", "notes")]),
        ("/admin/keys/ci/rotate", vec![]),
        ("/admin/keys/ci/revoke", vec![]),
    ] {
        let refused = server.post_form(action, cookie, None, &fields).await?;
        assert_eq!(refused.status, 403, "{action} without its CSRF token");
    }
    Ok(())
}

/// The keys table lists the `ci` key with its grants and a link to its
/// page, and edits nothing itself.
fn assert_keys_table_only_links(body: &str) {
    let ci = row_of(body, "key", "ci");
    assert!(
        ci.contains("joedocs:write") && ci.contains("notes:read"),
        "{ci}"
    );
    assert!(ci.contains("<a href=\"/admin/keys/ci\">ci</a>"), "{ci}");
    for absent in [
        "Manage",
        "Remove",
        "/admin/keys/ci/grant",
        "/admin/keys/ci/ungrant",
        "/admin/keys/ci/rotate",
        "/admin/keys/ci/revoke",
        "<dialog id=\"rotate-ci\"",
        "<dialog id=\"revoke-ci\"",
    ] {
        assert!(!body.contains(absent), "{absent}: {body}");
    }
}

#[tokio::test]
async fn a_new_key_is_shown_once_and_its_grants_change_as_the_key_commands_do() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let empty = server.get("/admin/keys", Some(&cookie)).await?;
    assert_eq!(empty.status, 200, "{}", empty.body);

    let created = create_ci_key(&server, &cookie, &csrf).await?;
    assert_eq!(
        created.status, 200,
        "the token is on this reply: {}",
        created.body
    );
    assert_eq!(created.header("location"), None, "no redirect");
    assert_eq!(created.header("cache-control"), Some("no-store"));
    let token = revealed(&created.body)?;
    assert!(token.starts_with("jd_"), "{token}");
    assert!(
        created.body.contains("joedocs:write, notes:read"),
        "{}",
        created.body
    );
    assert_eq!(server.mcp_status(&token).await?, 200, "the new token works");

    let listed = server.get("/admin/keys", Some(&cookie)).await?;
    assert_keys_table_only_links(&listed.body);

    let granted = server
        .post_form(
            "/admin/keys/ci/grant",
            &cookie,
            Some(&csrf),
            &[("project", "notes"), ("permission", "write")],
        )
        .await?;
    assert_eq!(granted.status, 303, "{}", granted.body);
    let ungranted = server
        .post_form(
            "/admin/keys/ci/ungrant",
            &cookie,
            Some(&csrf),
            &[("project", "joedocs")],
        )
        .await?;
    assert_eq!(ungranted.status, 303, "{}", ungranted.body);
    let after = server
        .get(
            ungranted.header("location").ok_or("no location")?,
            Some(&cookie),
        )
        .await?;
    assert!(
        after.body.contains("API key ci grants: notes:write"),
        "{}",
        after.body
    );
    let nothing = server
        .post_form(
            "/admin/keys/ci/ungrant",
            &cookie,
            Some(&csrf),
            &[("project", "joedocs")],
        )
        .await?;
    assert_eq!(nothing.status, 400, "{}", nothing.body);
    assert!(
        nothing.body.contains("API key ci has no grant on joedocs"),
        "{}",
        nothing.body
    );
    assert!(
        row_of(&nothing.body, "grant", "notes").contains("write"),
        "unchanged, on the key's page: {}",
        nothing.body
    );

    every_key_action_needs_its_csrf_token(&server, &cookie).await?;
    assert_eq!(
        server.mcp_status(&token).await?,
        200,
        "nothing rotated or revoked"
    );

    let dir = server.stop_keeping().await?;
    let (keys, line) = key_list_line(dir.path(), "ci")?;
    assert!(
        line.contains("active") && line.contains("notes:write"),
        "{keys}"
    );
    assert!(!line.contains("joedocs:"), "{keys}");
    assert!(!keys.contains("other"), "{keys}");
    Ok(())
}

/// The tools of the audit entries on a key page's Audit card, top down.
fn key_page_audit(body: &str) -> Vec<String> {
    let card = body
        .split_once("aria-labelledby=\"key-audit-heading\"")
        .map_or("", |(_, rest)| {
            rest.split("</article>").next().unwrap_or("")
        });
    card.split("<tr data-entry=\"")
        .skip(1)
        .filter_map(|row| row.split(' ').next())
        .map(str::to_owned)
        .collect()
}

/// On `ci`'s page: a refused rename keeps the dialog open with the name
/// typed; a rename moves the page, and the old name redirects to it.
async fn rename_on_a_keys_page(server: &Server, cookie: &str, csrf: &str) -> TestResult<()> {
    for (name, status, message) in [
        ("other", 409, "API key other already exists"),
        ("Bad", 400, "must be lower-case"),
    ] {
        let refused = server
            .post_form(
                "/admin/keys/ci/rename",
                cookie,
                Some(csrf),
                &[("name", name)],
            )
            .await?;
        assert_eq!(refused.status, status, "{name}: {}", refused.body);
        assert!(refused.body.contains(message), "{name}: {}", refused.body);
        assert!(
            refused
                .body
                .contains("<dialog id=\"key-rename\" aria-labelledby=\"key-rename-heading\" open>"),
            "{name}: {}",
            refused.body
        );
        assert!(refused.body.contains(&format!("value=\"{name}\"")));
    }
    let unsigned = server
        .post_form("/admin/keys/ci/rename", cookie, None, &[("name", "ci-2")])
        .await?;
    assert_eq!(unsigned.status, 403, "{}", unsigned.body);
    let renamed = server
        .post_form(
            "/admin/keys/ci/rename",
            cookie,
            Some(csrf),
            &[("name", "ci-2")],
        )
        .await?;
    assert_eq!(renamed.status, 303, "{}", renamed.body);
    assert_eq!(
        renamed.header("location"),
        Some("/admin/keys/ci-2?renamed=1")
    );
    let after = server
        .get("/admin/keys/ci-2?renamed=1", Some(cookie))
        .await?;
    assert!(
        after.body.contains("Renamed API key ci to ci-2."),
        "{}",
        after.body
    );
    assert!(
        after.body.contains("<dt>Earlier names</dt>"),
        "{}",
        after.body
    );
    assert_eq!(key_page_audit(&after.body)[0], "admin:keys.rename");
    let old = server.get("/admin/keys/ci", Some(cookie)).await?;
    assert_eq!(old.status, 303, "{}", old.body);
    assert_eq!(old.header("location"), Some("/admin/keys/ci-2"));
    let refused = server
        .post_form(
            "/admin/keys/ci-2/rename",
            cookie,
            Some(csrf),
            &[("name", "ci")],
        )
        .await?;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body.contains("names are never used again"),
        "{}",
        refused.body
    );
    let missing = server.get("/admin/keys/nobody", Some(cookie)).await?;
    assert_eq!(missing.status, 404, "{}", missing.body);

    Ok(())
}

/// On `ci-2`'s page: Rotate's token page leads back to it, and once
/// revoked the page has no actions.
async fn rotate_and_revoke_on_a_keys_page(
    server: &Server,
    cookie: &str,
    csrf: &str,
) -> TestResult<()> {
    // Rotate keeps its reveal-once page, which leads back here.
    let rotated = server
        .post_form("/admin/keys/ci-2/rotate", cookie, Some(csrf), &[])
        .await?;
    assert_eq!(rotated.status, 200, "{}", rotated.body);
    assert!(revealed(&rotated.body).is_ok());
    assert!(
        rotated.body.contains("href=\"/admin/keys/ci-2\""),
        "{}",
        rotated.body
    );

    // A revoked key's page has one action: Reactivate.
    let revoked = server
        .post_form("/admin/keys/ci-2/revoke", cookie, Some(csrf), &[])
        .await?;
    assert_eq!(
        revoked.header("location"),
        Some("/admin/keys/ci-2?revoked=1")
    );
    let gone = server
        .get("/admin/keys/ci-2?revoked=1", Some(cookie))
        .await?;
    assert!(
        gone.body.contains("API key ci-2 is revoked (since"),
        "{}",
        gone.body
    );
    assert!(gone.body.contains(">revoked</span>"), "{}", gone.body);
    for absent in [
        "commandfor=\"key-rename\"",
        "commandfor=\"key-rotate\"",
        "commandfor=\"key-revoke\"",
        "action=\"/admin/keys/ci-2/grant\"",
        "action=\"/admin/keys/ci-2/ungrant\"",
    ] {
        assert!(!gone.body.contains(absent), "{absent}: {}", gone.body);
    }
    for present in [
        "id=\"key-actions\"",
        "commandfor=\"key-reactivate\" command=\"show-modal\">Reactivate</button>",
        "action=\"/admin/keys/ci-2/reactivate\"",
        "Reactivate API key ci-2?",
        "It gets a new token, shown once; the revoked token never works again.",
    ] {
        assert!(gone.body.contains(present), "{present}: {}", gone.body);
    }
    assert_eq!(
        &key_page_audit(&gone.body)[..2],
        ["admin:keys.revoke", "admin:keys.rotate"]
    );
    Ok(())
}

#[tokio::test]
async fn each_key_has_a_page_with_its_details_grants_actions_and_audit() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    create_ci_key(&server, &cookie, &csrf).await?;
    let other = server
        .post_form(
            "/admin/keys",
            &cookie,
            Some(&csrf),
            &[("name", "other"), ("grant.notes", "read")],
        )
        .await?;
    assert_eq!(other.status, 200, "{}", other.body);
    let post = |path: &'static str, fields: Vec<(&'static str, &'static str)>| {
        let (server, cookie, csrf) = (&server, cookie.clone(), csrf.clone());
        async move { server.post_form(path, &cookie, Some(&csrf), &fields).await }
    };

    // Actions from the page go back to it.
    let granted = post(
        "/admin/keys/ci/grant",
        vec![("project", "notes"), ("permission", "write")],
    )
    .await?;
    assert_eq!(granted.status, 303, "{}", granted.body);
    assert_eq!(granted.header("location"), Some("/admin/keys/ci?granted=1"));
    let ungranted = post("/admin/keys/ci/ungrant", vec![("project", "joedocs")]).await?;
    assert_eq!(
        ungranted.header("location"),
        Some("/admin/keys/ci?granted=1")
    );
    post(
        "/admin/keys/other/grant",
        vec![("project", "joedocs"), ("permission", "read")],
    )
    .await?;

    let page = server
        .get("/admin/keys/ci?granted=1", Some(&cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for needle in [
        "<a href=\"/admin/keys\">API keys</a> / ci",
        "API key ci grants: notes:write",
        "<h2>Details</h2>",
        "<a href=\"/admin/projects/notes\">notes</a>",
        "action=\"/admin/keys/ci/ungrant\"",
        "action=\"/admin/keys/ci/grant\"",
        "commandfor=\"key-rename\"",
        "commandfor=\"key-rotate\"",
        // Revoke is the menu's danger item, red as Archive document is.
        "commandfor=\"key-revoke\" command=\"show-modal\" class=\"menu-danger\">Revoke</button>",
        "action=\"/admin/keys/ci/rename\"",
        "action=\"/admin/keys/ci/rotate\"",
        "action=\"/admin/keys/ci/revoke\"",
        "href=\"/admin/audit?key=ci\"",
        "Revoking stops its token at once, for good. You can reactivate the key later; it gets a new token.",
    ] {
        assert!(page.body.contains(needle), "{needle}: {}", page.body);
    }
    for absent in [
        "cannot be undone",
        "commandfor=\"key-reactivate\"",
        "action=\"/admin/keys/ci/reactivate\"",
    ] {
        assert!(!page.body.contains(absent), "{absent}: {}", page.body);
    }
    assert!(
        !page.body.contains("/admin/projects/joedocs\""),
        "ungranted"
    );
    assert_eq!(
        key_page_audit(&page.body),
        ["admin:keys.ungrant", "admin:keys.grant"],
        "its own entries and those aimed at it, newest first; not other's"
    );

    // At most 20 entries.
    for _ in 0..12 {
        for permission in ["read", "write"] {
            post(
                "/admin/keys/ci/grant",
                vec![("project", "notes"), ("permission", permission)],
            )
            .await?;
        }
    }
    let busy = server.get("/admin/keys/ci", Some(&cookie)).await?;
    assert_eq!(key_page_audit(&busy.body).len(), 20);

    rename_on_a_keys_page(&server, &cookie, &csrf).await?;
    rotate_and_revoke_on_a_keys_page(&server, &cookie, &csrf).await?;
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    for tool in ["admin:keys.get", "admin:keys.rename"] {
        assert!(tools.iter().any(|t| t == tool), "{tool}: {tools:?}");
    }
    Ok(())
}

#[tokio::test]
async fn reactivating_a_revoked_key_shows_a_new_token_once() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let token = revealed(&create_ci_key(&server, &cookie, &csrf).await?.body)?;

    // An active key is refused, on its page.
    let active = server
        .post_form("/admin/keys/ci/reactivate", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(active.status, 400, "{}", active.body);
    assert!(
        active
            .body
            .contains("API key ci is not revoked; rotate it to get a new token"),
        "{}",
        active.body
    );

    let revoked = server
        .post_form("/admin/keys/ci/revoke", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(revoked.status, 303, "{}", revoked.body);
    let unsigned = server
        .post_form("/admin/keys/ci/reactivate", &cookie, None, &[])
        .await?;
    assert_eq!(unsigned.status, 403, "{}", unsigned.body);

    let back = server
        .post_form("/admin/keys/ci/reactivate", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(back.header("location"), None, "no redirect");
    assert!(back.body.contains("API key reactivated"), "{}", back.body);
    assert!(back.body.contains("its grants are back"), "{}", back.body);
    assert!(
        back.body.contains("href=\"/admin/keys/ci\""),
        "{}",
        back.body
    );
    let new_token = revealed(&back.body)?;
    assert_ne!(new_token, token);
    assert_eq!(
        server.mcp_status(&token).await?,
        401,
        "the revoked token never works again"
    );
    assert_eq!(server.mcp_status(&new_token).await?, 200);

    let page = server.get("/admin/keys/ci", Some(&cookie)).await?;
    assert!(page.body.contains(">active</span>"), "{}", page.body);
    assert!(
        page.body
            .contains("<a href=\"/admin/projects/joedocs\">joedocs</a>"),
        "its grants are back: {}",
        page.body
    );
    assert!(
        page.body.contains("commandfor=\"key-rotate\""),
        "{}",
        page.body
    );
    assert!(!page.body.contains(&new_token), "shown only once");
    assert_eq!(
        &key_page_audit(&page.body)[..3],
        [
            "admin:keys.reactivate",
            "admin:keys.reactivate",
            "admin:keys.revoke"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn rotate_and_revoke_stop_old_tokens_and_no_token_is_kept() -> TestResult<()> {
    let logs = capture_logs();
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let token = revealed(&create_ci_key(&server, &cookie, &csrf).await?.body)?;
    let rotated = server
        .post_form("/admin/keys/ci/rotate", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(rotated.status, 200, "{}", rotated.body);
    assert_eq!(rotated.header("location"), None, "no redirect");
    let new_token = revealed(&rotated.body)?;
    assert_ne!(new_token, token);
    assert_eq!(
        server.mcp_status(&token).await?,
        401,
        "the old token stops working"
    );
    assert_eq!(server.mcp_status(&new_token).await?, 200);
    let revoked = server
        .post_form("/admin/keys/ci/revoke", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(revoked.status, 303, "{}", revoked.body);
    let after = server
        .get(
            revoked.header("location").ok_or("no location")?,
            Some(&cookie),
        )
        .await?;
    assert!(
        after.body.contains("API key ci is revoked (since"),
        "{}",
        after.body
    );
    assert_eq!(
        server.mcp_status(&new_token).await?,
        401,
        "a revoked key stops working"
    );

    // Neither token is shown again, stored, audited or logged.
    for path in ["/admin/keys", "/admin/"] {
        let later = server.get(path, Some(&cookie)).await?;
        assert!(
            !later.body.contains(&token) && !later.body.contains(&new_token),
            "{path}"
        );
    }
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    for tool in [
        "admin:keys.list",
        "admin:keys.create",
        "admin:keys.rotate",
        "admin:keys.revoke",
    ] {
        assert!(tools.iter().any(|t| t == tool), "{tool}: {tools:?}");
    }
    let dir = server.stop_keeping().await?;
    let secrets = [&token, &new_token].map(|t| t.rsplit('_').next().unwrap_or("").to_owned());
    for name in ["joedocs.db", "joedocs.db-wal"] {
        let bytes = std::fs::read(dir.path().join("state").join(name)).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        assert!(secrets.iter().all(|s| !text.contains(s.as_str())), "{name}");
    }
    let logged = String::from_utf8_lossy(&logs.lock().map_err(|_| "poisoned")?).into_owned();
    assert!(
        secrets.iter().all(|s| !logged.contains(s.as_str())),
        "a token was logged"
    );

    let (keys, line) = key_list_line(dir.path(), "ci")?;
    assert!(line.contains("revoked"), "{keys}");
    Ok(())
}

// --- STEP-10: audit --------------------------------------------------------------

/// The STEP-06 vault, an API key `ci`, and audit rows from MCP clients that
/// no web request can match: key `ci-bot`, MCP tools.
fn audit_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::Actor;
    fixture(store)?;
    store.create_key("ci", &[], &joedocs::auth::OsRandom)?;
    let bot = Actor::new("ci-bot", "claude-code");
    for (tool, document, outcome) in [
        ("new_document", Some("JD-1"), "ok"),
        ("update_document", Some("JD-1"), "conflict"),
        ("new_document", Some("JD-2"), "ok"),
        ("archive_document", Some("JD-4"), "ok"),
    ] {
        store.audit("bot-id", &bot, tool, document, outcome)?;
    }
    Ok(())
}

/// Audit filters whose results must match `joedocs audit`, as
/// `(command line arguments, page query)`.
const AUDIT_FILTERS: [(&[&str], &str); 8] = [
    (&["-k", "ci-bot"], "key=ci-bot"),
    (
        &["-k", "ci-bot", "--tool", "new_document"],
        "key=ci-bot&tool=new_document",
    ),
    (&["--tool", "new_*"], "tool=new_%2A"),
    (&["-d", "JD-1"], "document=JD-1"),
    (&["--outcome", "conflict"], "outcome=conflict"),
    (
        &["-k", "ci-bot", "--since", "2026-10-26"],
        "key=ci-bot&since=2026-10-26",
    ),
    (
        &["-k", "ci-bot", "--until", "2026-10-26"],
        "key=ci-bot&until=2026-10-26",
    ),
    (
        &["-k", "ci-bot", "--start", "2", "-n", "2"],
        "key=ci-bot&start=2&limit=2",
    ),
];

/// `tool document outcome` for each row of `joedocs audit args`.
fn cli_audit(store: &Store, args: &[&str]) -> TestResult<Vec<String>> {
    use clap::Parser as _;
    let all: Vec<&str> = ["joedocs", "audit"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let joedocs::Command::Audit(args) = joedocs::Cli::try_parse_from(all)?.command else {
        return Err("not audit".into());
    };
    let reply = joedocs::browse::audit(store, &args)?;
    let items = reply["items"].as_array().ok_or("no items")?;
    Ok(items
        .iter()
        .map(|row| {
            format!(
                "{} {} {}",
                row["tool"].as_str().unwrap_or(""),
                row["document_id"].as_str().unwrap_or("-"),
                row["outcome"].as_str().unwrap_or("")
            )
        })
        .collect())
}

/// `tool document outcome` for each row of an audit page.
fn page_entries(body: &str) -> Vec<String> {
    body.split("<tr data-entry=\"")
        .skip(1)
        .filter_map(|part| part.split('"').next().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn the_audit_page_can_leave_out_board_rows() -> TestResult<()> {
    let server = start_full(
        |_| {},
        |store| {
            use joedocs::store::Actor;
            fixture(store)?;
            let web = Actor::new("admin", "joedocs-web");
            for tool in [
                "admin:documents.board",
                "admin:documents.board_stream",
                "admin:documents.get",
            ] {
                store.audit("admin-id", &web, tool, None, "ok")?;
            }
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let all = server.get("/admin/audit?key=admin", Some(&cookie)).await?;
    assert!(
        all.body
            .contains("href=\"/admin/audit?tool_not=admin%3Adocuments.board*\""),
        "{}",
        all.body
    );
    assert!(all.body.contains(">Leave out Board</a>"), "{}", all.body);
    let tools = |body: &str| -> Vec<String> {
        page_entries(body)
            .iter()
            .filter_map(|e| e.split(' ').next().map(str::to_owned))
            .collect()
    };
    assert!(tools(&all.body).contains(&"admin:documents.board".to_owned()));
    let left = server
        .get(
            "/admin/audit?key=admin&tool_not=admin%3Adocuments.board*",
            Some(&cookie),
        )
        .await?;
    assert_eq!(left.status, 200, "{}", left.body);
    let left_tools = tools(&left.body);
    assert!(
        left_tools
            .iter()
            .all(|t| !t.starts_with("admin:documents.board")),
        "{left_tools:?}"
    );
    assert!(
        left_tools.contains(&"admin:documents.get".to_owned()),
        "{left_tools:?}"
    );
    assert!(
        left.body
            .contains("name=\"tool_not\" value=\"admin:documents.board*\""),
        "the filter form keeps it: {}",
        left.body
    );
    server.stop().await
}

#[tokio::test]
async fn the_audit_page_filters_and_pages_as_joedocs_audit_does() -> TestResult<()> {
    let expected = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&expected);
    let server = start_full(
        |_| {},
        move |store| {
            audit_fixture(store)?;
            let mut out = record.lock().map_err(|_| "poisoned")?;
            for (args, _) in AUDIT_FILTERS {
                out.push(cli_audit(store, args)?);
            }
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let expected = expected.lock().map_err(|_| "poisoned")?.clone();
    for ((args, query), want) in AUDIT_FILTERS.iter().zip(&expected) {
        let page = server
            .get(&format!("/admin/audit?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert_eq!(&page_entries(&page.body), want, "{args:?} / {query}");
    }
    assert_eq!(expected[0].len(), 4);
    assert_eq!(
        expected[2],
        ["new_document JD-2 ok", "new_document JD-1 ok"]
    );
    assert_eq!(expected[4], ["update_document JD-1 conflict"]);
    assert!(expected[6].is_empty(), "until is exclusive");
    assert_eq!(expected[7].len(), 2);

    let all = server.get("/admin/audit", Some(&cookie)).await?;
    let row = all
        .body
        .split("<tr data-entry=\"update_document JD-1 conflict\"")
        .nth(1)
        .and_then(|rest| rest.split("</tr>").next())
        .ok_or("no conflict row")?;
    for cell in [
        "ci-bot",
        "claude-code",
        "update_document",
        "conflict",
        "2026-10-26T07:33:20Z",
    ] {
        assert!(row.contains(cell), "{cell}: {row}");
    }
    assert!(row.contains("href=\"/admin/documents/JD-1\""), "{row}");
    for quick in [
        "href=\"/admin/audit?tool=admin%3A*\"",
        "href=\"/admin/audit?outcome_not=ok\"",
        "href=\"/admin/audit?since=",
    ] {
        assert!(all.body.contains(quick), "{quick}: {}", all.body);
    }
    let refusals = server
        .get("/admin/audit?outcome_not=ok&key=ci-bot", Some(&cookie))
        .await?;
    assert_eq!(
        page_entries(&refusals.body),
        ["update_document JD-1 conflict"]
    );

    let first = server
        .get("/admin/audit?key=ci-bot&limit=1", Some(&cookie))
        .await?;
    assert!(
        first
            .body
            .contains("href=\"/admin/audit?key=ci-bot&#38;start=2&#38;limit=1\""),
        "paging keeps the filters: {}",
        first.body
    );
    for (query, message) in [
        ("since=yesterday", "is not a UTC date (2026-11-10) or time"),
        ("document=nope", "nope"),
        ("limit=0", "must be 1 to"),
    ] {
        let bad = server
            .get(&format!("/admin/audit?{query}"), Some(&cookie))
            .await?;
        assert_eq!(bad.status, 400, "{query}: {}", bad.body);
        assert!(bad.body.contains(message), "{query}: {}", bad.body);
        assert!(
            bad.body.contains("<form"),
            "the filters stay usable: {query}"
        );
    }
    server.stop().await
}

/// Each route in the table of `src/web/mod.rs`'s documentation, as
/// `(method, path, audit tool)`.
fn documented_routes() -> Vec<(String, String, String)> {
    include_str!("../src/web/mod.rs")
        .lines()
        .filter_map(|line| {
            let row = line.strip_prefix("//! | `")?;
            let (route, rest) = row.split_once("` | `")?;
            let tool = rest.strip_suffix("` |")?;
            let (method, path) = route.split_once(' ')?;
            Some((method.to_owned(), path.to_owned(), tool.to_owned()))
        })
        .collect()
}

#[tokio::test]
async fn every_route_writes_one_audit_row_with_its_documented_tool() -> TestResult<()> {
    let server = start_full(|_| {}, audit_fixture).await?;
    let routes = documented_routes();
    assert!(routes.len() >= 19, "{routes:?}");
    assert!(
        routes
            .iter()
            .any(|(_, p, t)| p == "/admin/audit" && t == "admin:audit.list")
    );
    let mut cookie = server.login().await?;
    let mut csrf = server.csrf(&cookie).await?;
    for (method, path, tool) in &routes {
        let path = path
            .replace("{id}", "JD-1")
            .replace("{name}", "ci")
            .replace("{n}", "1")
            .replace("{key}", &"0".repeat(40));
        let before = server.audit()?.len();
        let reply = match (method.as_str(), path.as_str()) {
            ("POST", "/admin/login") => server.post_login(&server.code(), "/admin/").await?,
            ("POST", "/admin/logout") => {
                let reply = server.post_form(&path, &cookie, Some(&csrf), &[]).await?;
                server.clock.advance(30);
                cookie = server.login().await?;
                csrf = server.csrf(&cookie).await?;
                reply
            }
            ("POST", _) => server.post_form(&path, &cookie, Some(&csrf), &[]).await?,
            // A stream stays open: read its head, then close it.
            (_, "/admin/board/stream" | "/admin/documents/JD-1/stream") => {
                let stream = server.open_stream_at(&path, &cookie, "").await?;
                let status = stream.status;
                drop(stream);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                Reply {
                    status,
                    head: String::new(),
                    body: String::new(),
                    bytes: Vec::new(),
                }
            }
            _ => server.get(&path, Some(&cookie)).await?,
        };
        assert!(reply.status < 500, "{method} {path}: {}", reply.body);
        let rows = server.audit()?;
        let written: Vec<_> = rows[before..]
            .iter()
            .filter(|(t, _, _)| t == tool)
            .collect();
        assert_eq!(
            written.len(),
            1,
            "{method} {path} → {tool}: {:?}",
            &rows[before..]
        );
        assert_eq!(written[0].1, "joedocs-web", "{method} {path}");
    }
    let unknown_before = server.audit()?.len();
    server.get("/admin/nowhere", Some(&cookie)).await?;
    let rows = server.audit()?;
    assert_eq!(rows[unknown_before..].len(), 1);
    assert_eq!(rows[unknown_before].0, "admin:web.unknown");
    let page = server.get("/admin/", Some(&cookie)).await?;
    let asset = page
        .body
        .split("href=\"/admin/assets/")
        .nth(1)
        .and_then(|r| r.split('"').next());
    let before = server.audit()?.len();
    let stylesheet = server
        .get(&format!("/admin/assets/{}", asset.ok_or("no asset")?), None)
        .await?;
    assert_eq!(stylesheet.status, 200);
    assert_eq!(
        server.audit()?.len(),
        before,
        "static files are not audited"
    );
    server.stop().await
}

// --- STEP-11: archive and structure actions ----------------------------------------

/// The STEP-08 vault plus a second backlog file: JD-3 has `items/first`
/// (once `items/one`) and `items/second`; JD-4 is archived.
fn structure_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewFile};
    history_fixture(store)?;
    store.create_file(
        &Actor::new("laptop-key", "claude-code"),
        &NewFile {
            document_id: "JD-3".into(),
            file: "items/second".into(),
            content: "Item two.\n".into(),
            front_matter: joedocs::document::front_matter::Fields::new(),
            expected_revision: None,
            summary: None,
        },
    )?;
    Ok(())
}

/// Whether the newest History row of `path` was written by the signed-in
/// admin token (`laptop`) from the web interface.
async fn latest_by_web(server: &Server, cookie: &str, path: &str) -> TestResult<bool> {
    let history = server.get(path, Some(cookie)).await?;
    let newest = history
        .body
        .split("<tr data-revision=\"")
        .nth(1)
        .and_then(|row| row.split("</tr>").next())
        .unwrap_or("");
    Ok(newest.contains("<td>laptop <span class=\"hint\">joedocs-web</span></td>"))
}

#[tokio::test]
async fn the_archive_lists_and_restores_documents() -> TestResult<()> {
    let server = start_full(|_| {}, structure_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let archive = server.get("/admin/archive", Some(&cookie)).await?;
    assert_eq!(archive.status, 200, "{}", archive.body);
    let row = row_of(&archive.body, "archived", "JD-4");
    for cell in ["Old note", "joedocs", "notes", "obsolete", "laptop-key"] {
        assert!(row.contains(cell), "{cell}: {row}");
    }
    for (query, listed) in [
        ("project=notes", false),
        ("type=notes", true),
        ("project=joedocs&type=plans", false),
    ] {
        let page = server
            .get(&format!("/admin/archive?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}");
        assert_eq!(
            page.body.contains("data-archived=\"JD-4\""),
            listed,
            "{query}"
        );
    }
    let bad = server
        .get("/admin/archive?type=nope", Some(&cookie))
        .await?;
    assert_eq!(bad.status, 400);
    assert!(bad.body.contains("nope"), "{}", bad.body);

    let restored = server
        .post_form("/admin/archive/JD-4/restore", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);
    let location = restored.header("location").ok_or("no location")?.to_owned();
    assert_eq!(location, "/admin/documents/JD-4?done=unarchived");
    let view = server.get(&location, Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    assert!(
        view.body
            .contains("Restored JD-4 from the archive; it is now at revision 4."),
        "{}",
        view.body
    );
    assert!(latest_by_web(&server, &cookie, "/admin/documents/JD-4/history").await?);
    let empty = server.get("/admin/archive", Some(&cookie)).await?;
    assert!(!empty.body.contains("data-archived=\"JD-4\""));
    let again = server
        .post_form("/admin/archive/JD-4/restore", &cookie, Some(&csrf), &[])
        .await?;
    assert!(again.status >= 400 && again.status < 500, "{}", again.body);
    assert!(
        again.body.contains("JD-4"),
        "the store's message: {}",
        again.body
    );
    server.stop().await
}

#[tokio::test]
async fn convert_makes_a_document_multi_file_with_the_messages_of_document_convert()
-> TestResult<()> {
    let server = start_full(|_| {}, structure_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let single = server.get("/admin/documents/JD-2", Some(&cookie)).await?;
    assert!(
        single
            .body
            .contains("action=\"/admin/documents/JD-2/convert\""),
        "{}",
        single.body
    );
    let multi = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert!(
        !multi.body.contains("/convert\""),
        "not offered on a multi-file document"
    );
    let file = server
        .get("/admin/documents/JD-3?file=items%2Fsecond", Some(&cookie))
        .await?;
    assert!(
        file.body
            .contains("action=\"/admin/documents/JD-3/move-file\""),
        "{}",
        file.body
    );

    let converted = server
        .post_form("/admin/documents/JD-2/convert", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(converted.status, 303, "{}", converted.body);
    let view = server
        .get(
            converted.header("location").ok_or("no location")?,
            Some(&cookie),
        )
        .await?;
    assert!(
        view.body
            .contains("Converted JD-2 to a multi-file document at revision 2."),
        "{}",
        view.body
    );
    assert!(latest_by_web(&server, &cookie, "/admin/documents/JD-2/history").await?);
    let twice = server
        .post_form("/admin/documents/JD-2/convert", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(twice.status, 400);
    assert!(
        twice.body.contains("JD-2 is already a multi-file document"),
        "{}",
        twice.body
    );

    server.stop().await
}

/// [`structure_fixture`] with JD-2 converted, so files can move to it.
fn move_fixture(store: &mut Store) -> TestResult<()> {
    structure_fixture(store)?;
    store.convert(
        &joedocs::store::Actor::new("laptop-key", "claude-code"),
        "JD-2",
    )?;
    Ok(())
}

#[tokio::test]
async fn files_move_between_documents_with_the_messages_of_move_file() -> TestResult<()> {
    let server = start_full(|_| {}, move_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let moved = server
        .post_form(
            "/admin/documents/JD-3/move-file",
            &cookie,
            Some(&csrf),
            &[("file", "items/first"), ("to", "JD-2"), ("as", "")],
        )
        .await?;
    assert_eq!(moved.status, 303, "{}", moved.body);
    let location = moved.header("location").ok_or("no location")?.to_owned();
    assert_eq!(
        location,
        "/admin/documents/JD-2?file=items%2Ffirst&done=moved&from=JD-3"
    );
    let target = server.get(&location, Some(&cookie)).await?;
    assert!(!target.body.contains("The links to it"), "not asked for");
    assert!(
        target
            .body
            .contains("Moved here from JD-3; JD-2 is now at revision 3."),
        "{}",
        target.body
    );
    assert!(latest_by_web(&server, &cookie, "/admin/documents/JD-2/history").await?);
    for (fields, message) in [
        (
            [
                ("file", "items/second"),
                ("to", "JD-2"),
                ("as", "items/first"),
            ],
            "file items/first in JD-2 already exists",
        ),
        (
            [("file", "items/second"), ("to", "JD-1"), ("as", "")],
            "JD-1 is a single-file document",
        ),
        (
            [("file", "items/second"), ("to", "nope"), ("as", "")],
            "\"nope\" is not a document ID like JD-42",
        ),
    ] {
        let refused = server
            .post_form(
                "/admin/documents/JD-3/move-file",
                &cookie,
                Some(&csrf),
                &fields,
            )
            .await?;
        assert!(refused.status >= 400 && refused.status < 500, "{fields:?}");
        assert!(
            refused.body.contains(&escaped(message)),
            "{fields:?}: {}",
            refused.body
        );
        assert!(
            refused.body.contains("href=\"/admin/documents/JD-3\""),
            "a way back: {}",
            refused.body
        );
    }
    let main = server
        .post_form(
            "/admin/documents/JD-3/move-file",
            &cookie,
            Some(&csrf),
            &[("file", "Backlog"), ("to", "JD-2"), ("as", "")],
        )
        .await?;
    assert!(
        main.status >= 400 && main.status < 500,
        "the main file cannot move: {}",
        main.body
    );
    server.stop().await
}

/// [`move_fixture`], with quick links to JD-3's `items/first` in its main
/// file and in `items/second`, and in JD-1.
fn linked_move_fixture(store: &mut Store) -> TestResult<()> {
    move_fixture(store)?;
    let actor = joedocs::store::Actor::new("laptop-key", "claude-code");
    let link = "See ((JD-3/items/first)).\n";
    store.append(&actor, "JD-3", link, None, None)?;
    store.append(&actor, "JD-1", link, None, None)?;
    store.append_file(&actor, "JD-3", "items/second", link, None, None)?;
    Ok(())
}

/// JD-164 D-19: the form's box, off by default, changes the quick links to
/// the file, and the notice says in how many documents.
#[tokio::test]
async fn a_moved_file_takes_its_links_along_when_the_box_is_ticked() -> TestResult<()> {
    let server = start_full(|_| {}, linked_move_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server
        .get("/admin/documents/JD-3?file=items%2Ffirst", Some(&cookie))
        .await?;
    let (_, form) = page
        .body
        .split_once("/admin/documents/JD-3/move-file")
        .ok_or("no form")?;
    let (form, _) = form.split_once("</form>").ok_or("no end")?;
    assert!(
        form.contains(
            "<label for=\"move-links\" class=\"tick\"><input type=\"checkbox\" id=\"move-links\" name=\"rewrite_links\" value=\"1\" autocomplete=\"off\"> "
        ),
        "{form}"
    );
    let post = async |file: &str, links: &[(&str, &str)]| -> TestResult<(String, String)> {
        let fields = [&[("file", file), ("to", "JD-2"), ("as", "")], links].concat();
        let path = "/admin/documents/JD-3/move-file";
        let moved = server
            .post_form(path, &cookie, Some(&csrf), &fields)
            .await?;
        assert_eq!(moved.status, 303, "{}", moved.body);
        let location = moved.header("location").ok_or("no location")?.to_owned();
        let body = server.get(&location, Some(&cookie)).await?.body;
        Ok((location, body))
    };
    let ticked = [("rewrite_links", "1")];
    let (location, body) = post("items/first", &ticked).await?;
    assert_eq!(
        location,
        "/admin/documents/JD-2?file=items%2Ffirst&done=moved&from=JD-3&links=2"
    );
    assert!(
        body.contains(
            "Moved here from JD-3; JD-2 is now at revision 3. The links to it in 2 documents were rewritten."
        ),
        "{body}"
    );
    for path in ["JD-1", "JD-3", "JD-3?file=items%2Fsecond"] {
        let page = server
            .get(&format!("/admin/documents/{path}"), Some(&cookie))
            .await?;
        assert!(
            page.body
                .contains("href=\"/admin/documents/JD-2?file=items%2Ffirst\">JD-2 › items/first<"),
            "{path}: {}",
            page.body
        );
    }
    let (location, body) = post("items/second", &ticked).await?;
    assert!(location.ends_with("&from=JD-3&links=0"), "{location}");
    assert!(body.contains("No links to it were found."), "{body}");
    server.stop().await
}

/// The `href` of the link in `body` whose text is `text`.
fn href_of(body: &str, text: &str) -> TestResult<String> {
    let end = body
        .find(&format!(">{text}</a>"))
        .ok_or(format!("no {text}"))?;
    let start = body[..end].rfind("href=\"").ok_or("no href")? + 6;
    let href = &body[start..end];
    let href = &href[..href.find('"').ok_or("no quote")?];
    Ok(href.replace("&#38;", "&").replace("&amp;", "&"))
}

/// [`structure_fixture`], with `items/second` written twice: "Item two.",
/// then "Item two, revised." So restoring its first version changes the
/// file a page downloads (JD-87).
fn pinned_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::Actor;
    structure_fixture(store)?;
    store.update_file(
        &Actor::new("laptop-key", "claude-code"),
        "JD-3",
        "items/second",
        "Item two, revised.\n",
        &joedocs::document::front_matter::Fields::new(),
        None,
        None,
    )?;
    Ok(())
}

/// The text of the file `name` ends with in the `.tgz` `bytes`.
fn tgz_entry(bytes: &[u8], name: &str) -> TestResult<String> {
    use std::io::Read as _;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.to_string_lossy().ends_with(name) {
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            return Ok(text);
        }
    }
    Err(format!("no {name} in the archive").into())
}

#[tokio::test]
async fn print_and_download_keep_the_revision_shown() -> TestResult<()> {
    let server = start_full(|_| {}, pinned_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let main = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert_eq!(main.status, 200, "{}", main.body);
    let shown = main
        .body
        .split("data-revision=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or("no revision")?
        .to_owned();
    let sub = server
        .get("/admin/documents/JD-3?file=items%2Fsecond", Some(&cookie))
        .await?;
    assert_eq!(sub.status, 200, "{}", sub.body);
    let links = [
        href_of(&main.body, "Print")?,
        href_of(&main.body, "Download (.md)")?,
        href_of(&main.body, "Download all files (.tgz)")?,
        href_of(&sub.body, "Print")?,
        href_of(&sub.body, "Download (.md)")?,
    ];
    for link in &links {
        assert!(link.contains(&format!("version={shown}")), "{link}");
    }
    // Downloaded while it is the latest: named as before, without the
    // revision.
    let now = server.get(&links[4], Some(&cookie)).await?;
    assert_eq!(
        now.header("content-disposition"),
        Some("attachment; filename=\"JD-3-items-second.md\"")
    );
    let now = server.get(&links[2], Some(&cookie)).await?;
    assert_eq!(
        now.header("content-disposition"),
        Some("attachment; filename=\"JD-3.tgz\"")
    );
    // Printed while it is the latest: back to the latest page.
    let printed = server.get(&links[3], Some(&cookie)).await?;
    assert!(
        printed.body.contains(
            "<a href=\"/admin/documents/JD-3?file=items%2Fsecond\">Back to the document</a>"
        ),
        "{}",
        printed.body
    );
    assert!(
        !printed.body.contains("data-facts=\"current\""),
        "{}",
        printed.body
    );

    // Revision N's bytes, as the page's links give them.
    let shown_n: u64 = shown.parse()?;
    let before = server.get(&links[4], Some(&cookie)).await?;
    assert!(
        String::from_utf8_lossy(&before.bytes).contains("Item two, revised."),
        "{}",
        before.body
    );
    // A later revision that changes the downloaded file itself: its first
    // version back (JD-87).
    let restored = server
        .post_form(
            "/admin/documents/JD-3/restore-file",
            &cookie,
            Some(&csrf),
            &[
                ("file", "items/second"),
                ("version", &(shown_n - 1).to_string()),
            ],
        )
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);

    pinned_after_a_later_revision(&server, &cookie, &links, &shown).await?;
    server.stop().await
}

/// The checks of [`print_and_download_keep_the_revision_shown`] after the
/// later revision: the links taken at revision `shown` still give it.
async fn pinned_after_a_later_revision(
    server: &Server,
    cookie: &str,
    links: &[String],
    shown: &str,
) -> TestResult<()> {
    // The links taken before it still give the revision that was shown.
    let printed = server.get(&links[3], Some(cookie)).await?;
    assert!(
        printed.body.contains(&format!("revision {shown} ·")),
        "{}",
        printed.body
    );
    // An old revision of a file: its title and status are today's.
    assert!(
        printed.body.contains("data-facts=\"current\""),
        "{}",
        printed.body
    );
    let pinned = server.get(&links[4], Some(cookie)).await?;
    let latest = server
        .get(
            "/admin/documents/JD-3/download?file=items%2Fsecond",
            Some(cookie),
        )
        .await?;
    let exact = server
        .get(
            &format!("/admin/documents/JD-3/download?file=items%2Fsecond&version={shown}"),
            Some(cookie),
        )
        .await?;
    assert_eq!(pinned.status, 200);
    assert_eq!(pinned.body, exact.body);
    // The pinned link holds N's bytes, a fresh one N+1's.
    let text = |r: &Reply| String::from_utf8_lossy(&r.bytes).into_owned();
    assert!(
        text(&pinned).contains("Item two, revised."),
        "{}",
        text(&pinned)
    );
    assert!(text(&latest).contains("Item two.\n"), "{}", text(&latest));
    assert!(!text(&latest).contains("revised"), "{}", text(&latest));
    assert_eq!(
        latest.header("content-disposition"),
        Some("attachment; filename=\"JD-3-items-second.md\"")
    );
    // Now an older revision: its name says which.
    assert_eq!(
        pinned.header("content-disposition"),
        Some(format!("attachment; filename=\"JD-3-items-second-r{shown}.md\"").as_str())
    );
    let archive = server.get(&links[2], Some(cookie)).await?;
    assert_eq!(archive.status, 200);
    let entry = tgz_entry(&archive.bytes, "items/second.md")?;
    assert!(entry.contains("Item two, revised."), "{entry}");
    let fresh = server
        .get("/admin/documents/JD-3/download?archive=true", Some(cookie))
        .await?;
    let entry = tgz_entry(&fresh.bytes, "items/second.md")?;
    assert!(!entry.contains("revised"), "{entry}");
    assert_eq!(
        archive.header("content-disposition"),
        Some(format!("attachment; filename=\"JD-3-r{shown}.tgz\"").as_str())
    );
    Ok(())
}

#[tokio::test]
async fn restore_file_brings_back_a_file_as_at_a_revision() -> TestResult<()> {
    let server = start_full(|_| {}, structure_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let history = server
        .get(
            "/admin/documents/JD-3/history?file=items%2Ffirst",
            Some(&cookie),
        )
        .await?;
    assert!(
        history
            .body
            .contains("action=\"/admin/documents/JD-3/restore-file\""),
        "each row offers Restore: {}",
        history.body
    );
    // The file was renamed since: the dialog says that it is renamed back
    // (JD-179 D-23), and a revision with today's name does not.
    let dialog = |body: &str, revision: u64| {
        let from = format!("<dialog id=\"restore-{revision}\"");
        let rest = body.split_once(&from).map_or("", |(_, rest)| rest);
        rest.split("</dialog>")
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let named = "This file is now called items/first. It gets its old name back: items/one.";
    assert!(
        dialog(&history.body, 2).contains(named),
        "{}",
        dialog(&history.body, 2)
    );
    let restored = server
        .post_form(
            "/admin/documents/JD-3/restore-file",
            &cookie,
            Some(&csrf),
            &[("file", "items/one"), ("version", "2")],
        )
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);
    let history = server
        .get(
            "/admin/documents/JD-3/history?file=items%2Fone",
            Some(&cookie),
        )
        .await?;
    let (then, before) = (dialog(&history.body, 2), dialog(&history.body, 4));
    assert!(then.contains("as at revision 2?"), "{then}");
    assert!(!then.contains("This file is now called"), "{then}");
    assert!(
        before
            .contains("This file is now called items/one. It gets its old name back: items/first."),
        "{before}"
    );
    let location = restored.header("location").ok_or("no location")?.to_owned();
    assert_eq!(
        location,
        "/admin/documents/JD-3?file=items%2Fone&done=restored&from=2"
    );
    let view = server.get(&location, Some(&cookie)).await?;
    assert!(
        view.body
            .contains("Restored items/one as it was at revision 2; JD-3 is now at revision 6."),
        "{}",
        view.body
    );
    assert!(view.body.contains("Item one body."), "{}", view.body);
    assert!(latest_by_web(&server, &cookie, "/admin/documents/JD-3/history").await?);
    let again = server
        .post_form(
            "/admin/documents/JD-3/restore-file",
            &cookie,
            Some(&csrf),
            &[("file", "items/one"), ("version", "2")],
        )
        .await?;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(
        again
            .body
            .contains("items/one is already as it was at revision 2"),
        "{}",
        again.body
    );
    let bad = server
        .post_form(
            "/admin/documents/JD-3/restore-file",
            &cookie,
            Some(&csrf),
            &[("file", "items/one"), ("version", "two")],
        )
        .await?;
    assert_eq!(bad.status, 400);
    server.stop().await
}

// --- STEP-12: maintenance ----------------------------------------------------------

#[tokio::test]
async fn check_reads_the_themes_directory_again_as_the_admin_api_does() -> TestResult<()> {
    let themes = TempDir::new()?;
    let dir = themes.path().to_path_buf();
    let server = start_full(
        |config| config.admin.web_themes_dir = dir,
        converted_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let clean = server
        .post_form("/admin/maintenance/check", &cookie, Some(&csrf), &[])
        .await?;
    assert!(clean.body.contains("0 problems"), "{}", clean.body);

    let bad = themes.path().join("harbour.css");
    std::fs::write(
        &bad,
        ":root {\n  color-scheme: light;\n  --oc-background: #f7f5f0;\n  --oc-foreground: #2b2f36;\n  --oc-accent: #2f6f9f;\n  --oc-red: #b3412f;\n  --oc-green: #3f7f3a;\n  --oc-yellow: #9a6a00;\n  --oc-blue: #2f6f9f;\n}\n",
    )?;
    let found = server
        .post_form("/admin/maintenance/check", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(found.status, 200, "{}", found.body);
    for expected in [
        "Theme problems (the server does not start):".to_owned(),
        format!("{}: no `--oc-purple` colour", bad.display()),
        "1 problem".to_owned(),
    ] {
        assert!(
            found.body.contains(&escaped(&expected)),
            "{expected}: {}",
            found.body
        );
    }
    assert!(!found.body.contains("0 problems"), "{}", found.body);
    Ok(())
}

#[tokio::test]
async fn check_reports_the_configuration_warnings() -> TestResult<()> {
    let server = start_full(
        |config| config.documents.closed_statuses = Vec::new(),
        converted_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let report = server
        .post_form("/admin/maintenance/check", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(report.status, 200, "{}", report.body);
    for expected in [
        "Configuration warnings (the server still starts):",
        "documents.closed_statuses",
        "1 problem",
    ] {
        assert!(
            report.body.contains(&escaped(expected)),
            "{expected}: {}",
            report.body
        );
    }
    Ok(())
}

#[tokio::test]
async fn check_reports_problems_with_the_advice_joedocs_check_prints() -> TestResult<()> {
    let server = start_full(|_| {}, converted_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/maintenance", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for expected in [
        "action=\"/admin/maintenance/check\"",
        "joedocs admin-token create",
        "joedocs backup --restore",
        "docs/deployment.md",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    let clean = server
        .post_form("/admin/maintenance/check", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(clean.status, 200, "{}", clean.body);
    assert!(clean.body.contains("No problems found."), "{}", clean.body);
    assert!(clean.body.contains("0 problems"), "{}", clean.body);

    let plan = server
        .dir
        .path()
        .join("vault/joedocs/plans/Rollout plan/Rollout plan.md");
    let mut text = std::fs::read_to_string(&plan)?;
    text.push_str("\nEdited by hand.\n");
    std::fs::write(&plan, text)?;
    let drifted = server
        .post_form("/admin/maintenance/check", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(drifted.status, 200, "{}", drifted.body);
    for expected in [
        "1 problem",
        "Vault files that are missing or differ from the history",
        "JD-1  joedocs/plans/Rollout plan/Rollout plan.md",
        "restore --source=HEAD",
    ] {
        assert!(
            drifted.body.contains(&escaped(expected)),
            "{expected}: {}",
            drifted.body
        );
    }
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    assert!(tools.iter().any(|t| t == "admin:check"), "{tools:?}");
    server.stop().await
}

#[tokio::test]
async fn reindex_needs_its_confirmation_and_shows_its_report() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/maintenance", Some(&cookie)).await?;
    for expected in [
        "commandfor=\"reindex-dialog\" command=\"show-modal\"",
        "<dialog id=\"reindex-dialog\"",
        "action=\"/admin/maintenance/reindex\"",
        "data-busy=",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    let refused = server
        .post_form("/admin/maintenance/reindex", &cookie, None, &[])
        .await?;
    assert_eq!(refused.status, 403);
    let rebuilt = server
        .post_form("/admin/maintenance/reindex", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(rebuilt.status, 200, "{}", rebuilt.body);
    assert!(
        rebuilt
            .body
            .contains("Rebuilt the index from the history: 4 documents (1 archived)"),
        "{}",
        rebuilt.body
    );
    let tools: Vec<String> = server.audit()?.into_iter().map(|(t, _, _)| t).collect();
    assert!(tools.iter().any(|t| t == "admin:reindex"), "{tools:?}");
    server.stop().await
}

#[tokio::test]
async fn a_backup_downloads_with_a_readable_manifest() -> TestResult<()> {
    use std::io::Read as _;
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/maintenance", Some(&cookie)).await?;
    assert!(page.body.contains("4 documents"), "{}", page.body);
    let refused = server
        .post_form("/admin/maintenance/backup", &cookie, None, &[])
        .await?;
    assert_eq!(refused.status, 403);
    let backup = server
        .post_form("/admin/maintenance/backup", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(backup.status, 200, "{}", backup.body);
    assert_eq!(backup.header("content-type"), Some("application/gzip"));
    assert_eq!(
        backup.header("content-disposition"),
        Some("attachment; filename=\"joedocs-backup.tgz\"")
    );
    let documents = backup
        .header("joedocs-documents")
        .ok_or("no count")?
        .to_owned();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(backup.bytes.as_slice()));
    let mut manifest = None;
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.to_string_lossy() == "manifest.json" {
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            manifest = Some(serde_json::from_str::<serde_json::Value>(&text)?);
        }
    }
    let manifest = manifest.ok_or("no manifest.json")?;
    assert_eq!(manifest["documents"].to_string(), documents);
    let rows = server.audit()?;
    let backups: Vec<_> = rows
        .iter()
        .filter(|(t, _, _)| t == "admin:backup")
        .collect();
    assert_eq!(backups.len(), 2, "{rows:?}");
    assert_eq!(backups[0].2, "forbidden");
    assert_eq!(backups[1].2, "ok");
    assert!(backups.iter().all(|(_, client, _)| client == "joedocs-web"));
    server.stop().await
}

// --- STEP-13: accessibility --------------------------------------------------------

/// One start tag: its name and attributes (names lower-cased).
struct Tag {
    name: String,
    attributes: Vec<(String, String)>,
}

impl Tag {
    fn get(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Every start tag of `html`, read with quoted attribute values.
fn tags(html: &str) -> Vec<Tag> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(offset) = html[i..].find('<') {
        i += offset + 1;
        if !bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let name_end = html[i..]
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .map_or(html.len(), |e| i + e);
        let name = html[i..name_end].to_ascii_lowercase();
        let mut attributes = Vec::new();
        let mut j = name_end;
        loop {
            while bytes
                .get(j)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
            {
                j += 1;
            }
            match bytes.get(j) {
                None => break,
                Some(b'>') => {
                    j += 1;
                    break;
                }
                Some(_) => {}
            }
            let start = j;
            while bytes
                .get(j)
                .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/'))
            {
                j += 1;
            }
            let attribute = html[start..j].to_ascii_lowercase();
            let mut value = String::new();
            if bytes.get(j) == Some(&b'=') {
                j += 1;
                match bytes.get(j) {
                    Some(&quote) if quote == b'"' || quote == b'\'' => {
                        let end = html[j + 1..]
                            .find(quote as char)
                            .map_or(html.len(), |e| j + 1 + e);
                        html[j + 1..end].clone_into(&mut value);
                        j = end + 1;
                    }
                    _ => {
                        let start = j;
                        while bytes
                            .get(j)
                            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                        {
                            j += 1;
                        }
                        html[start..j].clone_into(&mut value);
                    }
                }
            }
            if attribute.is_empty() {
                j += 1;
            } else {
                attributes.push((attribute, value));
            }
        }
        out.push(Tag { name, attributes });
        i = j.min(html.len());
    }
    out
}

/// What a page breaks of the structural checks of STEP-13.
fn html_problems(html: &str) -> Vec<String> {
    let tags = tags(html);
    let mut problems = Vec::new();
    let h1 = tags.iter().filter(|t| t.name == "h1").count();
    if h1 != 1 {
        problems.push(format!("{h1} <h1> elements"));
    }
    if !tags
        .iter()
        .any(|t| t.name == "html" && t.get("lang").is_some_and(|l| !l.is_empty()))
    {
        problems.push("no lang on <html>".to_owned());
    }
    for tag in &tags {
        for (name, _) in &tag.attributes {
            if name == "style" || name.starts_with("on") {
                problems.push(format!("<{} {name}=...>", tag.name));
            }
        }
        match tag.name.as_str() {
            "script" if tag.get("src").is_none() => problems.push("inline <script>".to_owned()),
            "img" if tag.get("alt").is_none() => {
                problems.push(format!("<img> without alt: {:?}", tag.get("src")));
            }
            "input" | "select" | "textarea" => {
                let kind = tag.get("type").unwrap_or("text");
                if matches!(kind, "hidden" | "submit" | "button" | "reset") {
                    continue;
                }
                let labelled = tag.get("aria-label").is_some()
                    || tag.get("aria-labelledby").is_some()
                    || tag
                        .get("id")
                        .is_some_and(|id| html.contains(&format!("for=\"{id}\"")));
                if !labelled {
                    problems.push(format!(
                        "<{} name={:?}> has no label",
                        tag.name,
                        tag.get("name")
                    ));
                }
            }
            "button"
                if tag.get("data-dialog-open").is_some()
                    || tag.get("data-dialog-close").is_some() =>
            {
                problems.push(format!(
                    "a dialog button needs JavaScript: {:?}",
                    tag.attributes
                ));
            }
            _ => {}
        }
    }
    for table in html.split("<table").skip(1) {
        let table = table.split("</table>").next().unwrap_or("");
        if !table.contains("<th") {
            problems.push("a table without headers".to_owned());
        }
    }
    problems
}

#[tokio::test]
async fn every_page_passes_the_structural_accessibility_checks() -> TestResult<()> {
    let server = start_full(|_| {}, structure_fixture).await?;
    let mut pages = vec![(
        "/admin/login".to_owned(),
        server.get("/admin/login", None).await?,
    )];
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    for path in [
        "/admin/",
        "/admin/documents",
        "/admin/documents/JD-1",
        "/admin/documents/JD-1?view=source",
        "/admin/documents/JD-2",
        "/admin/documents/JD-3",
        "/admin/documents/JD-3?file=items%2Ffirst",
        "/admin/documents/JD-3/history",
        "/admin/documents/JD-3/history?file=items%2Ffirst",
        "/admin/documents/JD-1/diff?from=1",
        "/admin/documents/JD-4",
        "/admin/board",
        "/admin/board?filters=closed&project=joedocs&type=plans",
        "/admin/board?project=no-such-project",
        "/admin/search",
        "/admin/search?q=gap+OR+body",
        "/admin/search?q=-gap",
        "/admin/projects",
        "/admin/keys",
        "/admin/audit",
        "/admin/archive",
        "/admin/maintenance",
        "/admin/nowhere",
    ] {
        // A plain GET, without any htmx header, gives the whole page.
        pages.push((path.to_owned(), server.get(path, Some(&cookie)).await?));
    }
    for (path, fields) in [
        (
            "/admin/keys",
            vec![("name", "ci"), ("grant.joedocs", "read")],
        ),
        ("/admin/maintenance/check", vec![]),
        ("/admin/maintenance/reindex", vec![]),
        ("/admin/projects", vec![("name", "Bad Name"), ("key", "BN")]),
    ] {
        pages.push((
            format!("POST {path}"),
            server
                .post_form(path, &cookie, Some(&csrf), &fields)
                .await?,
        ));
    }
    let keys = server.get("/admin/keys", Some(&cookie)).await?;
    pages.push(("/admin/keys (with a key)".to_owned(), keys));
    let key = server.get("/admin/keys/ci", Some(&cookie)).await?;
    assert_eq!(key.status, 200, "{}", key.body);
    pages.push(("/admin/keys/ci".to_owned(), key));
    let refused = server
        .post_form(
            "/admin/keys/ci/rename",
            &cookie,
            Some(&csrf),
            &[("name", "Bad")],
        )
        .await?;
    pages.push(("POST /admin/keys/ci/rename (refused)".to_owned(), refused));
    let mut failures = Vec::new();
    for (path, reply) in &pages {
        assert!(reply.body.contains("<html"), "{path} is a whole page");
        let problems = html_problems(&reply.body);
        if !problems.is_empty() {
            failures.push(format!("{path}: {problems:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    server.stop().await
}

// --- JD-34 STEP-01: refusals are audited with their code ----------------------------

/// The one audit row written since `before` rows: `(tool, outcome)`.
fn only_row_since(server: &Server, before: usize) -> TestResult<(String, String)> {
    let rows = server.audit()?;
    let new = rows.get(before..).ok_or("rows went missing")?;
    assert_eq!(new.len(), 1, "one row per request: {new:?}");
    let (tool, client, outcome) = new[0].clone();
    assert_eq!(client, "joedocs-web");
    Ok((tool, outcome))
}

/// A refused request: path, form fields, status, message and audit code.
type Refusal<'a> = (&'a str, Vec<(&'a str, &'a str)>, u16, &'a str, &'a str);

/// Whether `/admin/audit?outcome_not=ok` lists each `tool - outcome` entry.
async fn refusals_list(server: &Server, cookie: &str, entries: &[&str]) -> TestResult<()> {
    let refusals = server
        .get(
            "/admin/audit?outcome_not=ok&key=laptop&limit=50",
            Some(cookie),
        )
        .await?;
    for entry in entries {
        assert!(
            refusals.body.contains(&format!("data-entry=\"{entry}\"")),
            "{entry}: {}",
            refusals.body
        );
    }
    Ok(())
}

#[tokio::test]
async fn refused_forms_are_audited_with_their_code_and_keep_their_page() -> TestResult<()> {
    let server = start_full(|_| {}, audit_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let posts: [Refusal<'_>; 5] = [
        (
            "/admin/projects",
            vec![("name", "Bad Name"), ("key", "BN")],
            400,
            "must be lower-case letters",
            "invalid_argument",
        ),
        (
            "/admin/projects",
            vec![("name", "joedocs"), ("key", "ZZ")],
            409,
            "project joedocs already exists",
            "already_exists",
        ),
        (
            "/admin/keys",
            vec![("name", "Bad Name")],
            400,
            "must be lower-case letters",
            "invalid_argument",
        ),
        (
            "/admin/keys/ci/ungrant",
            vec![("project", "joedocs")],
            400,
            "API key ci has no grant on joedocs",
            "invalid_argument",
        ),
        (
            "/admin/keys/nope/rotate",
            vec![],
            404,
            "API key nope does not exist",
            "not_found",
        ),
    ];
    for (path, fields, status, message, code) in posts {
        let before = server.audit()?.len();
        let reply = server
            .post_form(path, &cookie, Some(&csrf), &fields)
            .await?;
        assert_eq!(reply.status, status, "{path} {fields:?}: {}", reply.body);
        assert!(reply.body.contains(message), "{path}: {}", reply.body);
        assert!(
            reply.body.contains("<form"),
            "the page stays usable: {path}"
        );
        assert_eq!(
            only_row_since(&server, before)?.1,
            code,
            "{path} {fields:?}"
        );
    }
    refusals_list(
        &server,
        &cookie,
        &[
            "admin:projects.add - already_exists",
            "admin:keys.create - invalid_argument",
            "admin:keys.ungrant - invalid_argument",
            "admin:keys.rotate - not_found",
        ],
    )
    .await?;
    // Successes and CSRF refusals keep their outcomes.
    let before = server.audit()?.len();
    let added = server
        .post_form(
            "/admin/projects",
            &cookie,
            Some(&csrf),
            &[("name", "alpha"), ("key", "AL")],
        )
        .await?;
    assert_eq!(added.status, 303);
    assert_eq!(only_row_since(&server, before)?.1, "ok");
    let before = server.audit()?.len();
    let forged = server
        .post_form(
            "/admin/projects",
            &cookie,
            None,
            &[("name", "beta"), ("key", "BE")],
        )
        .await?;
    assert_eq!(forged.status, 403);
    assert_eq!(only_row_since(&server, before)?.1, "forbidden");
    server.stop().await
}

#[tokio::test]
async fn refused_searches_and_audit_filters_are_audited_with_their_code() -> TestResult<()> {
    let server = start_full(|_| {}, audit_fixture).await?;
    let cookie = server.login().await?;
    let fragment = format!("Cookie: {cookie}\r\nHX-Request: true\r\nHX-Request-Type: partial\r\n");
    for (path, headers, status, message, code) in [
        (
            "/admin/search?q=-gap",
            None,
            400,
            "needs at least one word",
            "invalid_argument",
        ),
        (
            "/admin/search?q=-gap",
            Some(fragment.as_str()),
            400,
            "needs at least one word",
            "invalid_argument",
        ),
        (
            "/admin/search?project=nope",
            None,
            400,
            "names something it does not know (project: nope)",
            "invalid_argument",
        ),
        (
            "/admin/audit?since=yesterday",
            None,
            400,
            "is not a UTC date",
            "invalid_argument",
        ),
        (
            "/admin/audit?limit=0",
            None,
            400,
            "must be 1 to",
            "invalid_argument",
        ),
    ] {
        let before = server.audit()?.len();
        let reply = match headers {
            Some(headers) => server.send("GET", path, headers, "").await?,
            None => server.get(path, Some(&cookie)).await?,
        };
        assert_eq!(reply.status, status, "{path}: {}", reply.body);
        assert!(reply.body.contains(message), "{path}: {}", reply.body);
        assert_eq!(
            reply.body.contains("<html"),
            headers.is_none(),
            "{path}: page or fragment"
        );
        assert_eq!(only_row_since(&server, before)?.1, code, "{path}");
    }
    refusals_list(
        &server,
        &cookie,
        &[
            "admin:documents.search - invalid_argument",
            "admin:audit.list - invalid_argument",
        ],
    )
    .await?;
    let before = server.audit()?.len();
    let found = server.get("/admin/search?q=gap", Some(&cookie)).await?;
    assert_eq!(found.status, 200);
    assert_eq!(only_row_since(&server, before)?.1, "ok");
    server.stop().await
}

// --- JD-34 STEP-02: an older revision shows its own facts ----------------------------

/// JD-1 created as a `draft` note "Draft title" by `laptop-key`, then
/// approved (r2), renamed "Final title" (r3) and moved to `plans` (r4) by
/// `ci-key` from `opencode`; JD-2 a multi-file note whose file `items/a`
/// came at r2, approved at r3.
fn facts_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let first = Actor::new("laptop-key", "claude-code");
    let later = Actor::new("ci-key", "opencode");
    let approved = |store: &mut Store, id: &str| {
        let mut set = joedocs::document::front_matter::Fields::new();
        set.insert("status".into(), serde_json::json!("approved"));
        store.change_front_matter(&later, id, &set, &[], None)
    };
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.create(
        &first,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Draft title".into(),
            content: "The first text.\n".into(),
            ..NewDocument::default()
        },
    )?;
    approved(store, "JD-1")?;
    store.rename(&later, "JD-1", "Final title", None)?;
    store.move_document(&later, "JD-1", "plans", None)?;
    store.create(
        &first,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Backlog".into(),
            content: "The backlog.\n".into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &first,
        &NewFile {
            document_id: "JD-2".into(),
            file: "items/a".into(),
            content: "Item a.\n".into(),
            front_matter: joedocs::document::front_matter::Fields::new(),
            expected_revision: None,
            summary: None,
        },
    )?;
    approved(store, "JD-2")?;
    Ok(())
}

#[tokio::test]
async fn an_older_revision_shows_its_own_title_status_type_and_facts() -> TestResult<()> {
    let server = start_full(|_| {}, facts_fixture).await?;
    let cookie = server.login().await?;
    let source = server
        .get("/admin/documents/JD-1?version=1&view=source", Some(&cookie))
        .await?;
    for stored in [
        "title: Draft title",
        "type: notes",
        "status: draft",
        "updated_by: laptop-key",
        "client: claude-code",
    ] {
        assert!(
            source.body.contains(stored),
            "revision 1 stores {stored}: {}",
            source.body
        );
    }
    let old = server
        .get("/admin/documents/JD-1?version=1", Some(&cookie))
        .await?;
    assert_eq!(old.status, 200, "{}", old.body);
    for shown in [
        "<title>Draft title - JoeDocs</title>",
        "<h1>Draft title</h1>",
        "<span class=\"badge badge-status-draft\">draft</span>",
        "<dt>Type</dt><dd>notes</dd>",
        "by laptop-key (claude-code)",
    ] {
        assert!(
            old.body.contains(shown),
            "revision 1 shows {shown}: {}",
            old.body
        );
    }
    for absent in [
        "Final title",
        "badge-status-approved",
        "<dd>plans</dd>",
        "ci-key",
    ] {
        assert!(
            !old.body.contains(absent),
            "revision 1 does not show {absent}"
        );
    }
    let latest = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    for shown in [
        "<title>Final title - JoeDocs</title>",
        "<h1>Final title</h1>",
        "<span class=\"badge badge-status-approved\">approved</span>",
        "<dt>Type</dt><dd>plans</dd>",
        "by ci-key (opencode)",
    ] {
        assert!(
            latest.body.contains(shown),
            "the latest shows {shown}: {}",
            latest.body
        );
    }
    assert!(!latest.body.contains("data-facts=\"current\""));
    // A file at an older revision does not hold the document's title and
    // status, so those are labelled as current.
    let file = server
        .get(
            "/admin/documents/JD-2?file=items%2Fa&version=2",
            Some(&cookie),
        )
        .await?;
    assert_eq!(file.status, 200, "{}", file.body);
    assert!(
        file.body.contains("data-facts=\"current\""),
        "{}",
        file.body
    );
    let file_now = server
        .get("/admin/documents/JD-2?file=items%2Fa", Some(&cookie))
        .await?;
    assert!(!file_now.body.contains("data-facts=\"current\""));
    server.stop().await
}

// --- User sign-in and TOTP setup (0.5.1, JD-37 STEP-11) -------------------

const USER_PASSWORD: &str = "a long passphrase of my own";

/// Starts a server with `edit` applied and the user `alice` created;
/// returns her one-time password too.
async fn start_with_user(edit: impl FnOnce(&mut Config)) -> TestResult<(Server, String)> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(edit, move |store| {
        let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
        let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
        store.create_user("alice", &hash, &joedocs::auth::OsRandom)?;
        if let Ok(mut slot) = keep.lock() {
            password.expose_secret().clone_into(&mut slot);
        }
        Ok(())
    })
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    Ok((server, password))
}

impl Server {
    /// Posts `fields` from this server's own origin, with `cookie` if any.
    async fn post_public(
        &self,
        path: &str,
        cookie: Option<&str>,
        fields: &[(&str, &str)],
    ) -> TestResult<Reply> {
        let cookie = cookie.map_or_else(String::new, |c| format!("Cookie: {c}\r\n"));
        let headers = format!(
            "{cookie}Origin: {}\r\nSec-Fetch-Site: same-origin\r\n",
            self.origin()
        );
        self.send("POST", path, &headers, &form(fields)).await
    }
}

/// The `name=value` part of the first cookie `reply` sets named `name`.
fn set_cookie(reply: &Reply, name: &str) -> Option<String> {
    reply
        .cookies()
        .into_iter()
        .find(|c| c.starts_with(&format!("{name}=")) && !c.contains("Max-Age=0"))
        .and_then(|c| c.split(';').next())
        .map(str::to_owned)
}

/// The TOTP secret shown on a setup page.
fn shown_secret(body: &str) -> Option<Vec<u8>> {
    let start = body.find("id=\"totp-secret\">")? + "id=\"totp-secret\">".len();
    let end = body[start..].find('<')?;
    joedocs::totp::base32_decode(&body[start..start + end])
}

/// A code that is wrong for `secret` whichever step the server takes: a
/// fixed one is right now and then (JD-174 LOW-02).
fn wrong_code_for(server: &Server, secret: &[u8]) -> String {
    codes::wrong_code(secret, server.clock.now().as_second())
}

fn code_for(server: &Server, secret: &[u8]) -> String {
    joedocs::totp::code(
        secret,
        joedocs::totp::step_at(server.clock.now().as_second()),
    )
}

#[tokio::test]
async fn a_user_signs_in_on_the_web_after_setting_up_totp_with_a_qr_code() -> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let page = server.get("/admin/login", None).await?;
    assert!(
        page.body.contains("action=\"/admin/sign-in\""),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("name=\"token\""),
        "the token form while token_login is on"
    );
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[("user", "alice"), ("password", &initial)],
        )
        .await?;
    assert_eq!(signed.status, 303, "{}", signed.body);
    assert_eq!(signed.header("location"), Some("/admin/setup"));
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    assert!(ticket.contains("=jdt_"), "{ticket}");
    assert!(
        set_cookie(&signed, "joedocs_session").is_none(),
        "no session before setup"
    );
    let setup = server.get("/admin/setup", Some(&ticket)).await?;
    assert_eq!(setup.status, 200, "{}", setup.body);
    assert!(setup.body.contains("<svg"), "an inline QR code");
    assert!(
        setup.body.contains("otpauth://totp/JoeDocs:alice?"),
        "{}",
        setup.body
    );
    assert_eq!(setup.header("content-security-policy"), Some(CSP));
    assert_eq!(html_problems(&setup.body), Vec::<String>::new());
    let secret = shown_secret(&setup.body).ok_or("no secret on the page")?;
    let done = server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("code", &code_for(&server, &secret)),
                ("password", USER_PASSWORD),
                ("password_again", USER_PASSWORD),
            ],
        )
        .await?;
    assert_eq!(done.status, 303, "{}", done.body);
    let cookie = set_cookie(&done, "joedocs_session").ok_or("no session cookie")?;
    assert!(cookie.contains("=jdv_"), "{cookie}");
    let home = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(home.status, 200, "{}", home.body);
    assert!(home.body.contains("alice"), "the chrome names the user");
    // Later sign-ins take the password and a code.
    server.clock.advance(30);
    let again = server
        .post_public(
            "/admin/sign-in",
            None,
            &[
                ("user", "alice"),
                ("password", USER_PASSWORD),
                ("code", &code_for(&server, &secret)),
            ],
        )
        .await?;
    assert_eq!(again.status, 303, "{}", again.body);
    assert!(set_cookie(&again, "joedocs_session").is_some());
    let audit = server.audit()?;
    for tool in [
        "admin:auth.login",
        "admin:web.setup_page",
        "admin:auth.setup",
    ] {
        assert!(
            audit
                .iter()
                .any(|(t, c, o)| t == tool && c == "joedocs-web" && o == "ok"),
            "{tool}: {audit:?}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn setup_re_shows_its_page_for_a_weak_or_mismatched_password_or_a_wrong_code()
-> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[("user", "alice"), ("password", &initial)],
        )
        .await?;
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    let setup = server.get("/admin/setup", Some(&ticket)).await?;
    let secret = shown_secret(&setup.body).ok_or("no secret")?;
    let code = code_for(&server, &secret);
    let mismatched = server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("code", &code),
                ("password", USER_PASSWORD),
                ("password_again", "something else entirely"),
            ],
        )
        .await?;
    assert_eq!(mismatched.status, 400);
    assert!(mismatched.body.contains("differ"), "{}", mismatched.body);
    let weak = server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("code", &code),
                ("password", "alice"),
                ("password_again", "alice"),
            ],
        )
        .await?;
    assert_eq!(weak.status, 400);
    assert!(weak.body.contains("too short"), "{}", weak.body);
    let wrong = server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("code", "000000"),
                ("password", USER_PASSWORD),
                ("password_again", USER_PASSWORD),
            ],
        )
        .await?;
    assert_eq!(wrong.status, 401);
    assert!(wrong.body.contains("not accepted"), "{}", wrong.body);
    assert!(wrong.body.contains("<svg"), "the same QR code again");
    // Without the ticket, the sign-in form.
    let lapsed = server.get("/admin/setup", None).await?;
    assert_eq!(lapsed.status, 401);
    assert!(lapsed.body.contains("action=\"/admin/sign-in\""));
    server.stop().await
}

#[tokio::test]
async fn sign_in_refusals_are_the_same_whatever_was_wrong_and_need_the_same_origin()
-> TestResult<()> {
    let (server, _initial) = start_with_user(|_| {}).await?;
    let mut bodies = Vec::new();
    for (user, password) in [
        ("alice", "not the password"),
        ("nobody", "not the password"),
    ] {
        let reply = server
            .post_public(
                "/admin/sign-in",
                None,
                &[("user", user), ("password", password), ("code", "123456")],
            )
            .await?;
        assert_eq!(reply.status, 401);
        bodies.push(reply.body);
    }
    assert_eq!(bodies[0], bodies[1]);
    let foreign = server
        .send(
            "POST",
            "/admin/sign-in",
            "Origin: https://evil.example\r\nSec-Fetch-Site: cross-site\r\n",
            &form(&[("user", "alice"), ("password", "x")]),
        )
        .await?;
    assert_eq!(foreign.status, 403);
    let audit = server.audit()?;
    let refused: Vec<_> = audit
        .iter()
        .filter(|(t, _, _)| t == "admin:auth.login")
        .collect();
    assert_eq!(refused.len(), 3, "{audit:?}");
    server.stop().await
}

#[tokio::test]
async fn switching_token_login_off_hides_and_refuses_the_token_form_and_its_sessions()
-> TestResult<()> {
    // A token web session opened in the store before the server starts.
    let opened = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&opened);
    let server = start_full(
        |c| c.admin.token_login = false,
        move |store| {
            let token = store.create_admin_token("old", &joedocs::auth::OsRandom)?;
            let secret = joedocs::totp::base32_decode(token.totp_secret.expose_secret())
                .ok_or("bad base32")?;
            let code = joedocs::totp::code(&secret, joedocs::totp::step_at(1_793_000_000));
            let session = store.web_login(&token.token, &code, 8, &joedocs::auth::OsRandom)?;
            if let Ok(mut slot) = keep.lock() {
                session.token.expose_secret().clone_into(&mut slot);
            }
            Ok(())
        },
    )
    .await?;
    let session = opened.lock().map(|s| s.clone()).unwrap_or_default();
    assert!(session.starts_with("jdw_"));
    let page = server.get("/admin/login", None).await?;
    assert!(!page.body.contains("name=\"token\""), "{}", page.body);
    let posted = server.post_login(&server.code(), "/admin/").await?;
    assert_eq!(posted.status, 401);
    assert!(posted.body.contains("admin.token_login"), "{}", posted.body);
    let refused = server
        .get("/admin/", Some(&format!("joedocs_session={session}")))
        .await?;
    assert_eq!(refused.status, 303, "a token session no longer opens pages");
    assert!(
        refused
            .header("location")
            .unwrap_or_default()
            .starts_with("/admin/login")
    );
    server.stop().await
}

// --- Account and Users pages (0.5.1, JD-37 STEP-12) ------------------------

/// Takes `alice` through her first sign-in on the web; returns her session
/// cookie, the CSRF token of her pages, and her TOTP secret.
async fn signed_in_user(server: &Server, initial: &str) -> TestResult<(String, String, Vec<u8>)> {
    signed_in_as(server, "alice", initial).await
}

/// Takes `name` through their first sign-in on the web, as
/// [`signed_in_user`] does for `alice`.
async fn signed_in_as(
    server: &Server,
    name: &str,
    initial: &str,
) -> TestResult<(String, String, Vec<u8>)> {
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[("user", name), ("password", initial)],
        )
        .await?;
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    let setup = server.get("/admin/setup", Some(&ticket)).await?;
    let secret = shown_secret(&setup.body).ok_or("no secret")?;
    let done = server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("code", &code_for(server, &secret)),
                ("password", USER_PASSWORD),
                ("password_again", USER_PASSWORD),
            ],
        )
        .await?;
    let cookie = set_cookie(&done, "joedocs_session").ok_or("no session cookie")?;
    server.clock.advance(30);
    let csrf = server.csrf(&cookie).await?;
    Ok((cookie, csrf, secret))
}

#[tokio::test]
async fn the_account_page_changes_the_password_and_revokes_devices() -> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let (cookie, csrf, secret) = signed_in_user(&server, &initial).await?;
    // A device signed in from the command line, through the admin API.
    let body = serde_json::json!({
        "user": "alice", "password": USER_PASSWORD, "code": code_for(&server, &secret), "device": "laptop"
    })
    .to_string();
    let api = server
        .send(
            "POST",
            "/admin/v1/auth/login",
            "content-type: application/json\r\n",
            &body,
        )
        .await?;
    assert_eq!(api.status, 200, "{}", api.body);
    server.clock.advance(30);
    let page = server
        .get("/admin/account?tab=security", Some(&cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("laptop"), "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let mismatched = server
        .post_form(
            "/admin/account/password",
            &cookie,
            Some(&csrf),
            &[
                ("password", USER_PASSWORD),
                ("code", &code_for(&server, &secret)),
                ("new_password", "a fresh passphrase here"),
                ("new_password_again", "another one entirely"),
            ],
        )
        .await?;
    assert_eq!(mismatched.status, 400);
    assert!(mismatched.body.contains("differ"), "{}", mismatched.body);
    let wrong = server
        .post_form(
            "/admin/account/password",
            &cookie,
            Some(&csrf),
            &[
                ("password", "not my password at all"),
                ("code", "000000"),
                ("new_password", "a fresh passphrase here"),
                ("new_password_again", "a fresh passphrase here"),
            ],
        )
        .await?;
    assert_eq!(wrong.status, 401);
    assert!(wrong.body.contains("not right"), "{}", wrong.body);
    let changed = server
        .post_form(
            "/admin/account/password",
            &cookie,
            Some(&csrf),
            &[
                ("password", USER_PASSWORD),
                ("code", &code_for(&server, &secret)),
                ("new_password", "a fresh passphrase here"),
                ("new_password_again", "a fresh passphrase here"),
            ],
        )
        .await?;
    assert_eq!(changed.status, 303, "{}", changed.body);
    assert_eq!(
        changed.header("location"),
        Some("/admin/account?tab=security&changed=1")
    );
    let after = server
        .get("/admin/account?tab=security&changed=1", Some(&cookie))
        .await?;
    assert_eq!(after.status, 200, "this session stays signed in");
    assert!(
        !after.body.contains(">laptop<"),
        "the other device ended: {}",
        after.body
    );
    let audit = server.audit()?;
    assert!(
        audit
            .iter()
            .any(|(t, _, o)| t == "admin:me.password" && o == "ok"),
        "{audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|(t, _, o)| t == "admin:me.password" && o == "unauthorized")
    );
    server.stop().await
}

#[tokio::test]
async fn the_users_page_creates_disables_and_resets_users_but_not_the_last_one() -> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/users", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("alice"));
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let created = server
        .post_form("/admin/users", &cookie, Some(&csrf), &[("name", "bob")])
        .await?;
    assert_eq!(created.status, 200, "{}", created.body);
    assert!(created.body.contains("Created user bob."));
    let start = created
        .body
        .find("id=\"one-time-password\">")
        .ok_or("no password")?
        + 23;
    let shown = &created.body[start..start + 23];
    assert_eq!(shown.matches('-').count(), 3, "{shown}");
    assert_eq!(html_problems(&created.body), Vec::<String>::new());
    let taken = server
        .post_form("/admin/users", &cookie, Some(&csrf), &[("name", "bob")])
        .await?;
    assert_eq!(taken.status, 409);
    assert!(taken.body.contains("already exists"), "{}", taken.body);
    let disabled = server
        .post_form("/admin/users/bob/disable", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(disabled.status, 303, "{}", disabled.body);
    let listed = server.get("/admin/users", Some(&cookie)).await?;
    assert!(listed.body.contains("disabled"), "{}", listed.body);
    let reset = server
        .post_form("/admin/users/bob/reset-totp", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert!(reset.body.contains("Cleared the authenticator of bob"));
    // Alice is the only one who can sign in: resetting her own password
    // is refused for that; disabling herself and resetting her own
    // authenticator are refused first as changes to herself (JD-148
    // AMD02-D-03).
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
        let refused = server
            .post_form(
                &format!("/admin/users/alice/{action}"),
                &cookie,
                Some(&csrf),
                &[],
            )
            .await?;
        assert_eq!(refused.status, 400, "{action}");
        assert!(refused.body.contains(why), "{action}: {}", refused.body);
    }
    let audit = server.audit()?;
    assert!(
        audit
            .iter()
            .any(|(t, _, o)| t == "admin:users.create" && o == "ok")
    );
    assert!(
        audit
            .iter()
            .any(|(t, _, o)| t == "admin:users.reset_totp" && o == "ok")
    );
    server.stop().await
}

#[tokio::test]
async fn admin_token_sessions_cannot_use_the_account_or_users_pages() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    for path in ["/admin/account", "/admin/users"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 403, "{path}");
        assert!(page.body.contains("signed-in user"), "{path}");
    }
    let created = server
        .post_form("/admin/users", &cookie, Some(&csrf), &[("name", "eve")])
        .await?;
    assert_eq!(created.status, 403);
    let outcomes: Vec<_> = server
        .audit()?
        .into_iter()
        .filter(|(t, _, _)| t.starts_with("admin:users") || t.starts_with("admin:me"))
        .map(|(_, _, o)| o)
        .collect();
    assert_eq!(
        outcomes,
        ["user_required", "user_required", "user_required"]
    );
    server.stop().await
}

// --- Review fixes (0.5.1, JD-39) --------------------------------------------

/// Signs `alice` in with the one-time password `initial` after a password
/// reset (her authenticator is kept), chooses a new password, and returns
/// the new session cookie.
async fn set_password_again(server: &Server, initial: &str, secret: &[u8]) -> TestResult<String> {
    server.clock.advance(30);
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[
                ("user", "alice"),
                ("password", initial),
                ("code", &code_for(server, secret)),
            ],
        )
        .await?;
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    let done = server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("password", USER_PASSWORD),
                ("password_again", USER_PASSWORD),
            ],
        )
        .await?;
    let cookie = set_cookie(&done, "joedocs_session").ok_or("no session cookie")?;
    server.clock.advance(30);
    Ok(cookie)
}

/// Whether the page `/admin/` opens with `cookie`.
async fn opens(server: &Server, cookie: &str) -> TestResult<bool> {
    Ok(server.get("/admin/", Some(cookie)).await?.status == 200)
}

#[tokio::test]
async fn disabling_or_resetting_a_user_ends_their_browser_sessions_for_good() -> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let dir = server.dir.path().to_owned();
    let (first, _, secret) = signed_in_user(&server, &initial).await?;
    assert!(opens(&server, &first).await?);
    // Another active global admin, so Alice is not the last one (JD-148
    // REQ-08).
    let made = joedocs_cli(&dir, &["user", "create", "bob"])?;
    let bob = made.lines().last().ok_or("no one-time password")?;
    signed_in_as(&server, "bob", bob).await?;
    joedocs_cli(&dir, &["user", "disable", "alice"])?;
    joedocs_cli(&dir, &["user", "enable", "alice"])?;
    assert!(
        !opens(&server, &first).await?,
        "a cookie from before disable"
    );

    // Reset the password, then choose a new one: the old cookie stays ended.
    let reset = joedocs_cli(&dir, &["user", "reset-password", "alice"])?;
    let again = reset.lines().last().ok_or("no one-time password")?;
    let second = set_password_again(&server, again, &secret).await?;
    assert!(opens(&server, &second).await?);
    assert!(!opens(&server, &first).await?);

    // Reset the authenticator, then set it up again.
    let reset = joedocs_cli(&dir, &["user", "reset-totp", "alice"])?;
    let again = reset.lines().last().ok_or("no one-time password")?;
    let (third, _, _) = signed_in_user(&server, again).await?;
    assert!(opens(&server, &third).await?);
    assert!(
        !opens(&server, &second).await?,
        "a cookie from before reset-totp"
    );
    server.stop().await
}

// --- JD-41: 0.5.2 user experience --------------------------------------------------

/// Headers of an htmx request for part of a page.
fn htmx(cookie: &str) -> String {
    format!("Cookie: {cookie}\r\nHX-Request: true\r\nHX-Request-Type: partial\r\n")
}

#[tokio::test]
async fn filters_apply_on_change_and_htmx_gets_only_the_results() -> TestResult<()> {
    let server = start_full(|_| {}, audit_fixture).await?;
    let cookie = server.login().await?;
    // `(path, the form's htmx trigger, a filtered query, a row it lists,
    // a row it leaves out)`.
    let pages = [
        (
            "/admin/documents",
            "change, submit",
            "/admin/documents?project=joedocs&type=plans",
            "Rollout plan",
            "Second doc",
        ),
        (
            "/admin/archive",
            "change, submit",
            "/admin/archive?type=notes",
            "data-archived=\"JD-4\"",
            "No archived documents match",
        ),
        (
            "/admin/audit",
            "input changed delay:300ms, submit",
            "/admin/audit?key=ci-bot&tool=archive_document",
            "archive_document JD-4 ok",
            "new_document JD-2 ok",
        ),
    ];
    for (path, trigger, query, listed, absent) in pages {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        for needle in [
            format!("hx-get=\"{path}\""),
            format!("hx-trigger=\"{trigger}\""),
            "hx-target=\"#results\"".to_owned(),
            "hx-push-url=\"true\"".to_owned(),
            "id=\"results\"".to_owned(),
            "data-focus=\"keep\"".to_owned(),
            // The button stays for Enter and for browsers without scripts.
            "class=\"filters-apply\"".to_owned(),
        ] {
            assert!(
                page.body.contains(&needle),
                "{path} {needle}: {}",
                page.body
            );
        }
        let fragment = server.send("GET", query, &htmx(&cookie), "").await?;
        assert_eq!(fragment.status, 200, "{query}: {}", fragment.body);
        assert!(
            !fragment.body.contains("<html"),
            "{query}: {}",
            fragment.body
        );
        assert!(
            !fragment.body.contains("class=\"filters"),
            "only the results, not the filters: {query}"
        );
        assert!(fragment.body.contains(listed), "{query}: {}", fragment.body);
        assert!(
            !fragment.body.contains(absent),
            "{query}: {}",
            fragment.body
        );
        let whole = server.get(query, Some(&cookie)).await?;
        assert!(whole.body.contains("<html"), "a plain request: {query}");
        assert!(whole.body.contains(listed), "{query}");
    }
    // The project line follows the project picked.
    let notes = server
        .send("GET", "/admin/documents?project=notes", &htmx(&cookie), "")
        .await?;
    assert!(notes.body.contains("<code>NT</code>"), "{}", notes.body);
    // A refused audit filter answers with its message as a fragment.
    let refused = server
        .send("GET", "/admin/audit?since=yesterday", &htmx(&cookie), "")
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(!refused.body.contains("<html"), "{}", refused.body);
    assert!(refused.body.contains("notice error"), "{}", refused.body);
    server.stop().await
}

/// `body` from its main part on: the page without its top bar, whose
/// search tips have a table and codes of their own.
fn main_part(body: &str) -> &str {
    body.find("<main").map_or(body, |at| &body[at..])
}

/// The titles of the Documents rows, in order.
fn titles(body: &str) -> Vec<String> {
    body.split("<td><a href=\"/admin/documents/")
        .skip(1)
        .filter_map(|part| {
            let start = part.find("\">")? + 2;
            let end = part[start..].find("</a>")?;
            Some(part[start..start + end].to_owned())
        })
        .collect()
}

#[tokio::test]
async fn documents_sort_by_their_column_headers_across_pages() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &str| {
        let path = format!("/admin/documents?project=joedocs{query}");
        let cookie = cookie.clone();
        let server = &server;
        async move { server.get(&path, Some(&cookie)).await }
    };
    // Unsorted: every sortable header links to its ascending order; Files
    // is not sortable, and the Order select is gone.
    let plain = get("").await?;
    assert_eq!(plain.status, 200, "{}", plain.body);
    for column in ["id", "title", "type", "status", "revision", "updated"] {
        let link = format!("href=\"/admin/documents?project=joedocs&#38;sort={column}\"");
        assert!(plain.body.contains(&link), "{link}: {}", plain.body);
    }
    assert!(!plain.body.contains("sort=files"), "{}", plain.body);
    assert!(!plain.body.contains("id=\"f-sort\""), "{}", plain.body);
    assert!(!plain.body.contains("aria-sort"), "{}", plain.body);

    // Ascending, then descending, then back to the default order.
    let ascending = get("&sort=title").await?;
    assert_eq!(
        titles(&ascending.body),
        ["Backlog", "Rollout plan", "Second doc"]
    );
    assert!(
        ascending.body.contains("aria-sort=\"ascending\""),
        "{}",
        ascending.body
    );
    assert!(
        ascending
            .body
            .contains("href=\"/admin/documents?project=joedocs&#38;sort=title&#38;dir=desc\""),
        "{}",
        ascending.body
    );
    // The filter form keeps the order in its View menu (JD-81).
    assert!(
        ascending.body.contains("<option value=\"title\" selected"),
        "{}",
        ascending.body
    );
    let descending = get("&sort=title&dir=desc").await?;
    assert_eq!(
        titles(&descending.body),
        ["Second doc", "Rollout plan", "Backlog"]
    );
    assert!(descending.body.contains("aria-sort=\"descending\""));
    let title_header = main_part(&descending.body)
        .split("<th")
        .skip(1)
        .find(|th| th.contains(">Title<"))
        .ok_or("no Title header")?;
    assert!(
        title_header.contains("href=\"/admin/documents?project=joedocs\""),
        "the third click goes back to the default order: {title_header}"
    );
    server.stop().await
}

#[tokio::test]
async fn documents_results_say_their_order_for_screen_readers() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    // `(query, what the results region announces when htmx swaps it in)`.
    let cases = [
        ("", "Documents updated. Most recently updated first."),
        (
            "&sort=title",
            "Documents updated. Sorted by Title, ascending.",
        ),
        (
            "&sort=revision&dir=desc",
            "Documents updated. Sorted by Revision, descending.",
        ),
        (
            "&sort=updated",
            "Documents updated. Sorted by Updated, ascending.",
        ),
    ];
    for (query, said) in cases {
        let path = format!("/admin/documents?project=joedocs{query}");
        let fragment = server.send("GET", &path, &htmx(&cookie), "").await?;
        assert_eq!(fragment.status, 200, "{path}: {}", fragment.body);
        let announcement = format!("<p hidden data-announcement>{said}</p>");
        assert!(
            fragment.body.contains(&announcement),
            "{path}: {}",
            fragment.body
        );
        assert_eq!(
            fragment.body.matches("data-announcement").count(),
            1,
            "{path}: {}",
            fragment.body
        );
    }
    server.stop().await
}

#[tokio::test]
async fn each_column_order_pages_and_the_0_5_1_orders_still_work() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &str| {
        let path = format!("/admin/documents?project=joedocs{query}");
        let cookie = cookie.clone();
        let server = &server;
        async move { server.get(&path, Some(&cookie)).await }
    };
    for (query, expected) in [
        ("&sort=id", ["Rollout plan", "Second doc", "Backlog"]),
        (
            "&sort=id&dir=desc",
            ["Backlog", "Second doc", "Rollout plan"],
        ),
        // Ties go by ID, in the same direction.
        (
            "&sort=revision&dir=desc",
            ["Backlog", "Rollout plan", "Second doc"],
        ),
        ("&sort=type", ["Second doc", "Backlog", "Rollout plan"]),
        ("&sort=status", ["Second doc", "Rollout plan", "Backlog"]),
        ("&sort=updated", ["Rollout plan", "Second doc", "Backlog"]),
    ] {
        let page = get(query).await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert_eq!(titles(&page.body), expected, "{query}");
    }

    // Header links keep the filters and the page size, and start at the
    // first page; the pager keeps the order.
    let paged = get("&type=notes&sort=title&dir=desc&start=2&limit=1").await?;
    assert_eq!(titles(&paged.body), ["Backlog"]);
    assert!(
        paged.body.contains(
            "href=\"/admin/documents?project=joedocs&#38;type=notes&#38;sort=id&#38;limit=1\""
        ),
        "{}",
        paged.body
    );
    assert!(
        paged.body.contains(
            "href=\"/admin/documents?project=joedocs&#38;type=notes&#38;sort=title&#38;dir=desc&#38;limit=1\""
        ),
        "the previous page keeps the order: {}",
        paged.body
    );

    // The 0.5.1 orders still work.
    for legacy in [
        "updated_desc",
        "updated_asc",
        "created_desc",
        "created_asc",
        "title",
    ] {
        let page = get(&format!("&sort={legacy}")).await?;
        assert_eq!(page.status, 200, "{legacy}: {}", page.body);
    }
    assert_eq!(
        titles(&get("&sort=created_desc").await?.body),
        ["Backlog", "Second doc", "Rollout plan"]
    );
    for bad in ["&sort=nope", "&sort=files", "&sort=title&dir=sideways"] {
        let page = get(bad).await?;
        assert_eq!(page.status, 400, "{bad}: {}", page.body);
    }
    server.stop().await
}

/// The first table in `body` after `from`, up to its end.
fn table_after<'a>(body: &'a str, from: &str) -> TestResult<&'a str> {
    let start = body.find(from).ok_or("no such place")?;
    let table = body[start..].find("<table").ok_or("no table")? + start;
    let end = body[table..].find("</table>").ok_or("no table end")? + table;
    Ok(&body[table..end])
}

/// Checks a table the browser sorts: marked, with `data-sort` on every
/// header but `unsorted`, and a sort value on every time cell.
fn assert_sortable(table: &str, unsorted: &[&str]) {
    assert!(table.starts_with("<table data-sortable"), "{table}");
    for th in table.split("<th ").skip(1) {
        let label = th
            .split_once('>')
            .map_or("", |(_, rest)| rest.split('<').next().unwrap_or(""));
        let marked = th.starts_with("scope=\"col\" data-sort");
        assert_eq!(marked, !unsorted.contains(&label), "{label}: {th}");
    }
    for cell in table.split("<td class=\"nowrap\"").skip(1) {
        assert!(
            cell.starts_with(" data-sort-value=\""),
            "a time cell: {cell}"
        );
    }
}

#[tokio::test]
async fn tables_that_show_every_row_sort_in_the_browser_and_paged_ones_do_not() -> TestResult<()> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(
        |_| {},
        move |store| {
            audit_fixture(store)?;
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            store.create_user("alice", &hash, &joedocs::auth::OsRandom)?;
            if let Ok(mut slot) = keep.lock() {
                password.expose_secret().clone_into(&mut slot);
            }
            Ok(())
        },
    )
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    let (cookie, _, secret) = signed_in_user(&server, &password).await?;
    let body = serde_json::json!({
        "user": "alice", "password": USER_PASSWORD, "code": code_for(&server, &secret), "device": "laptop"
    })
    .to_string();
    let api = server
        .send(
            "POST",
            "/admin/v1/auth/login",
            "content-type: application/json\r\n",
            &body,
        )
        .await?;
    assert_eq!(api.status, 200, "{}", api.body);
    server.clock.advance(30);

    let page = |path: &'static str| {
        let cookie = cookie.clone();
        let server = &server;
        async move {
            let page = server.get(path, Some(&cookie)).await?;
            assert_eq!(page.status, 200, "{path}: {}", page.body);
            TestResult::Ok(page.body)
        }
    };
    let projects = page("/admin/projects").await?;
    // The column of Pin buttons, its header for screen readers only.
    assert_sortable(table_after(&projects, "<main")?, &[""]);
    let keys = page("/admin/keys").await?;
    assert_sortable(table_after(&keys, "<main")?, &["Grants"]);
    let users = page("/admin/users").await?;
    assert_sortable(table_after(&users, "<main")?, &["Actions"]);
    let account = page("/admin/account?tab=security").await?;
    assert!(account.contains("laptop"), "{account}");
    assert_sortable(table_after(&account, "<main")?, &["Actions"]);
    let overview = page("/admin/").await?;
    assert_sortable(table_after(&overview, "<main")?, &[]);
    // The Overview's recent activity stays newest first.
    let recent = overview.rfind("<table").ok_or("no second table")?;
    assert!(!overview[recent..].starts_with("<table data-sortable"));
    // The Archive is ordered by its View menu, and the address holds the
    // order (JD-100 REQ-16).
    for path in [
        "/admin/audit",
        "/admin/search",
        "/admin/archive",
        "/admin/documents/JD-1/history",
    ] {
        let body = page(path).await?;
        assert!(!body.contains("data-sortable"), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_document_id_in_the_search_opens_that_document() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let before = server.audit()?.len();
    // The top bar sends a plain request: an exact ID of a live document,
    // in any case and with spaces around it, opens it.
    for query in ["JD-2", "jd-2", "%20jD-2%20"] {
        let reply = server
            .get(&format!("/admin/search?q={query}"), Some(&cookie))
            .await?;
        assert_eq!(reply.status, 303, "{query}: {}", reply.body);
        assert_eq!(
            reply.header("location"),
            Some("/admin/documents/JD-2"),
            "{query}"
        );
    }
    let rows = server.audit()?;
    assert!(
        rows[before..]
            .iter()
            .all(|(tool, _, outcome)| tool == "admin:documents.search" && outcome == "ok"),
        "{:?}",
        &rows[before..]
    );
    // Typing it into the live search lists it first and stays put.
    let live = server
        .send("GET", "/admin/search?q=jd-2", &htmx(&cookie), "")
        .await?;
    assert_eq!(live.status, 200, "{}", live.body);
    assert!(live.body.contains("class=\"id-match\""), "{}", live.body);
    let first = live
        .body
        .find("href=\"/admin/documents/")
        .ok_or("no link")?;
    assert!(
        live.body[first..].starts_with("href=\"/admin/documents/JD-2\""),
        "{}",
        live.body
    );
    assert!(live.body.contains("Second doc"), "{}", live.body);
    // An archived document's ID says where it went.
    for headers in [format!("Cookie: {cookie}\r\n"), htmx(&cookie)] {
        let archived = server
            .send("GET", "/admin/search?q=JD-4", &headers, "")
            .await?;
        assert_eq!(archived.status, 200, "{}", archived.body);
        assert!(
            archived.body.contains("JD-4 is archived"),
            "{}",
            archived.body
        );
        assert!(
            archived.body.contains("href=\"/admin/archive\""),
            "{}",
            archived.body
        );
    }
    // Anything else searches as before.
    for query in ["JD-99999", "JD-2%20plan", "JD-02", "rollout"] {
        let page = server
            .get(&format!("/admin/search?q={query}"), Some(&cookie))
            .await?;
        assert_ne!(page.status, 303, "{query}");
        assert!(!page.body.contains("class=\"id-match\""), "{query}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_document_id_typed_without_its_dash_is_read_as_the_id() -> TestResult<()> {
    let server = start_full(
        |_| {},
        |store| {
            fixture(store)?;
            store.create(
                &joedocs::store::Actor::new("laptop-key", "claude-code"),
                joedocs::store::NewDocument {
                    project: "notes".into(),
                    doc_type: Some("notes".into()),
                    title: "Audio formats".into(),
                    content: "We keep the mp3 files.\n".into(),
                    ..joedocs::store::NewDocument::default()
                },
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    // JD-148 REQ-18: `jd2` is JD-2, wherever the search box reads an ID.
    for query in ["jd2", "Jd2", "%20jD2%20"] {
        let reply = server
            .get(&format!("/admin/search?q={query}"), Some(&cookie))
            .await?;
        assert_eq!(reply.status, 303, "{query}: {}", reply.body);
        assert_eq!(
            reply.header("location"),
            Some("/admin/documents/JD-2"),
            "{query}"
        );
    }
    let live = server
        .send("GET", "/admin/search?q=jd2", &htmx(&cookie), "")
        .await?;
    assert_eq!(live.status, 200, "{}", live.body);
    assert!(live.body.contains("class=\"id-match\""), "{}", live.body);
    let first = live
        .body
        .find("href=\"/admin/documents/")
        .ok_or("no link")?;
    assert!(
        live.body[first..].starts_with("href=\"/admin/documents/JD-2\""),
        "{}",
        live.body
    );
    // The suggestions offer it first, its ID marked, as for `JD-1`.
    let reply = suggest(&server, Some(&cookie), "jd1").await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        suggest_rows(&reply.body).0.first().map(String::as_str),
        Some("JD-1"),
        "{}",
        reply.body
    );
    assert!(
        reply
            .body
            .contains("<code class=\"nowrap\"><mark>JD-1</mark></code>"),
        "{}",
        reply.body
    );
    // An ID that names no document is searched as text, as before (D-10):
    // `mp3` would be MP-3, which does not exist.
    for query in ["jd99999", "jd02", "mp3"] {
        let page = server
            .get(&format!("/admin/search?q={query}"), Some(&cookie))
            .await?;
        assert_ne!(page.status, 303, "{query}");
        assert!(!page.body.contains("class=\"id-match\""), "{query}");
    }
    let page = server.get("/admin/search?q=mp3", Some(&cookie)).await?;
    assert!(page.body.contains("Audio formats"), "{}", page.body);
    server.stop().await
}

#[tokio::test]
async fn documents_are_archived_from_their_page_with_a_reason() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    // The latest revision of a document, single-file or multi-file, offers
    // it; an older revision and a file page do not.
    for (path, offered) in [
        ("/admin/documents/JD-2", true),
        ("/admin/documents/JD-3", true),
        ("/admin/documents/JD-1?version=1", false),
        ("/admin/documents/JD-3?file=items%2Fone", false),
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_eq!(
            page.body.contains("commandfor=\"archive-dialog\""),
            offered,
            "{path}"
        );
        if offered {
            for needle in [
                "action=\"/admin/documents/",
                "/archive\"",
                "<label for=\"archive-reason\">",
                "id=\"archive-reason\" name=\"reason\" required",
            ] {
                assert!(page.body.contains(needle), "{path} {needle}: {}", page.body);
            }
        }
    }
    // Refused: no reason, a blank one, no CSRF token, an unknown document.
    for (path, fields, token, status) in [
        (
            "/admin/documents/JD-2/archive",
            vec![],
            Some(csrf.as_str()),
            400,
        ),
        (
            "/admin/documents/JD-2/archive",
            vec![("reason", "   ")],
            Some(csrf.as_str()),
            400,
        ),
        (
            "/admin/documents/JD-2/archive",
            vec![("reason", "done")],
            None,
            403,
        ),
        (
            "/admin/documents/JD-99/archive",
            vec![("reason", "done")],
            Some(csrf.as_str()),
            404,
        ),
    ] {
        let reply = server.post_form(path, &cookie, token, &fields).await?;
        assert_eq!(reply.status, status, "{path} {fields:?}: {}", reply.body);
    }
    let still = server
        .get("/admin/documents?project=joedocs", Some(&cookie))
        .await?;
    assert!(still.body.contains("Second doc"), "nothing was archived");
    server.stop().await
}

#[tokio::test]
async fn an_archived_document_lands_on_the_archive_page_with_a_notice() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let before = server.audit()?.len();

    let archived = server
        .post_form(
            "/admin/documents/JD-2/archive",
            &cookie,
            Some(&csrf),
            &[("reason", "replaced by the backlog")],
        )
        .await?;
    assert_eq!(archived.status, 303, "{}", archived.body);
    let location = archived.header("location").ok_or("no location")?.to_owned();
    assert_eq!(location, "/admin/archive?done=archived&id=JD-2");
    let archive = server.get(&location, Some(&cookie)).await?;
    assert!(
        archive.body.contains("Archived JD-2."),
        "the notice names it: {}",
        archive.body
    );
    let row = row_of(&archive.body, "archived", "JD-2");
    assert!(row.contains("replaced by the backlog"), "{row}");
    let library = server
        .get("/admin/documents?project=joedocs", Some(&cookie))
        .await?;
    assert!(!library.body.contains("Second doc"), "{}", library.body);
    let rows = server.audit()?;
    let tools: Vec<_> = rows[before..]
        .iter()
        .filter(|(tool, _, _)| tool == "admin:document.archive")
        .map(|(_, client, outcome)| (client.as_str(), outcome.as_str()))
        .collect();
    assert_eq!(tools, [("joedocs-web", "ok")]);
    // Archiving it again is refused, and the page says why.
    let again = server
        .post_form(
            "/admin/documents/JD-2/archive",
            &cookie,
            Some(&csrf),
            &[("reason", "twice")],
        )
        .await?;
    assert!((400..500).contains(&again.status), "{}", again.body);
    assert!(again.body.contains("JD-2"), "{}", again.body);
    server.stop().await
}

/// Where each of `needles` first appears in `body`, in order.
fn positions(body: &str, needles: &[&str]) -> TestResult<Vec<usize>> {
    needles
        .iter()
        .map(|n| {
            body.find(n)
                .ok_or_else(|| format!("no {n} in the page").into())
        })
        .collect()
}

#[tokio::test]
async fn setup_asks_for_the_new_password_before_the_qr_code_and_the_code() -> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[("user", "alice"), ("password", &initial)],
        )
        .await?;
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    let setup = server.get("/admin/setup", Some(&ticket)).await?;
    assert_eq!(setup.status, 200, "{}", setup.body);
    let at = positions(
        &setup.body,
        &[
            "First choose your password",
            "name=\"password\"",
            "name=\"password_again\"",
            "class=\"qr\"",
            "id=\"totp-secret\"",
            "name=\"code\"",
            "type=\"submit\"",
        ],
    )?;
    assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?}: {}", setup.body);
    assert_eq!(html_problems(&setup.body), Vec::<String>::new());

    // After a password reset the page asks only for the password.
    let secret = shown_secret(&setup.body).ok_or("no secret")?;
    server
        .post_public(
            "/admin/setup",
            Some(&ticket),
            &[
                ("code", &code_for(&server, &secret)),
                ("password", USER_PASSWORD),
                ("password_again", USER_PASSWORD),
            ],
        )
        .await?;
    let reset = joedocs_cli(server.dir.path(), &["user", "reset-password", "alice"])?;
    let again = reset.lines().last().ok_or("no one-time password")?;
    server.clock.advance(30);
    let signed = server
        .post_public(
            "/admin/sign-in",
            None,
            &[
                ("user", "alice"),
                ("password", again),
                ("code", &code_for(&server, &secret)),
            ],
        )
        .await?;
    let ticket = set_cookie(&signed, "joedocs_setup").ok_or("no setup cookie")?;
    let page = server.get("/admin/setup", Some(&ticket)).await?;
    assert!(
        page.body.contains("name=\"password_again\""),
        "{}",
        page.body
    );
    assert!(!page.body.contains("class=\"qr\""), "{}", page.body);
    assert!(!page.body.contains("name=\"code\""), "{}", page.body);
    server.stop().await
}

/// The `href` of the first `<link>` whose attributes contain `marker`.
fn link_href<'a>(body: &'a str, marker: &str) -> TestResult<&'a str> {
    let link = body
        .split("<link ")
        .skip(1)
        .find(|l| {
            l.split('>')
                .next()
                .is_some_and(|attrs| attrs.contains(marker))
        })
        .ok_or_else(|| format!("no <link {marker}>"))?;
    let start = link.find("href=\"").ok_or("no href")? + 6;
    let end = link[start..].find('"').ok_or("no href end")?;
    Ok(&link[start..start + end])
}

#[tokio::test]
async fn every_page_links_the_icons_served_as_hashed_assets() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let sign_in = server.get("/admin/login", None).await?;
    let home = server.get("/admin/", Some(&cookie)).await?;
    let missing = server.get("/admin/documents/JD-99", Some(&cookie)).await?;
    assert_eq!(missing.status, 404);
    let mut fetched = Vec::new();
    for page in [&sign_in, &home, &missing] {
        let icons = [
            (
                link_href(&page.body, "rel=\"icon\" href=\"/admin/assets/")?,
                "image/x-icon",
            ),
            (
                link_href(&page.body, "type=\"image/svg+xml\"")?,
                "image/svg+xml",
            ),
            (
                link_href(&page.body, "rel=\"apple-touch-icon\"")?,
                "image/png",
            ),
        ];
        for (href, kind) in icons {
            assert!(href.starts_with("/admin/assets/"), "{href}");
            let file = server.get(href, None).await?;
            assert_eq!(file.status, 200, "{href}");
            assert_eq!(file.header("content-type"), Some(kind), "{href}");
            assert_eq!(
                file.header("cache-control"),
                Some("public, max-age=31536000, immutable"),
                "{href}"
            );
            fetched.push((href.to_owned(), file.bytes));
        }
    }
    let ico = &fetched[0].1;
    assert!(fetched[0].0.ends_with("/favicon.ico"), "{}", fetched[0].0);
    assert_eq!(&ico[..4], &[0, 0, 1, 0], "an icon file");
    assert_eq!(
        u16::from_le_bytes([ico[4], ico[5]]),
        3,
        "16, 32 and 48 pixels"
    );
    let sizes: Vec<u8> = (0..3).map(|i| ico[6 + 16 * i]).collect();
    assert_eq!(sizes, [16, 32, 48]);
    let svg = String::from_utf8_lossy(&fetched[1].1);
    assert!(svg.contains("<svg") && !svg.contains("<script"), "{svg}");
    let png = &fetched[2].1;
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    assert_eq!((width, height), (180, 180));
    server.stop().await
}

#[test]
fn the_policy_allows_the_manifest_and_nothing_else_new() {
    // 0.7.4's policy, as it was before the manifest (JD-156 REQ-08).
    let before = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";
    assert_eq!(CSP.replace("manifest-src 'self'; ", ""), before);
}

#[tokio::test]
async fn every_page_links_a_manifest_that_makes_it_an_app() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let sign_in = server.get("/admin/login", None).await?;
    let home = server.get("/admin/", Some(&cookie)).await?;
    let missing = server.get("/admin/documents/JD-99", Some(&cookie)).await?;
    let href = link_href(&home.body, "rel=\"manifest\"")?;
    assert!(href.starts_with("/admin/assets/"), "{href}");
    assert!(href.ends_with("/manifest.webmanifest"), "{href}");
    for page in [&sign_in, &home, &missing] {
        assert_eq!(link_href(&page.body, "rel=\"manifest\"")?, href);
        assert_eq!(page.header("content-security-policy"), Some(CSP));
    }
    // The print page has a head of its own (JD-157 LOW-01); JD-1 draws a
    // diagram, so its policy also lets Pele style its drawing.
    let print = server
        .get("/admin/documents/JD-1/print", Some(&cookie))
        .await?;
    assert_eq!(print.status, 200, "{}", print.body);
    assert_eq!(link_href(&print.body, "rel=\"manifest\"")?, href);
    let policy = print.header("content-security-policy").ok_or("no policy")?;
    assert!(policy.contains("manifest-src 'self';"), "{policy}");

    // The browser fetches it without the session's cookie.
    let file = server.get(href, None).await?;
    assert_eq!(file.status, 200);
    assert_eq!(
        file.header("content-type"),
        Some("application/manifest+json")
    );
    assert_eq!(
        file.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    let manifest: serde_json::Value = serde_json::from_str(&file.body)?;
    for (key, value) in [
        ("name", "JoeDocs"),
        ("short_name", "JoeDocs"),
        ("start_url", "/admin/"),
        ("scope", "/admin/"),
        ("display", "standalone"),
        // The default light theme's bar and page.
        ("theme_color", "#ffffff"),
        ("background_color", "#f6f6f4"),
    ] {
        assert_eq!(manifest[key], value, "{key}: {manifest}");
    }
    let icons = manifest["icons"].as_array().ok_or("no icons")?;
    assert_eq!(icons.len(), 2, "{manifest}");
    for (icon, side) in icons.iter().zip([192_u32, 512]) {
        assert_eq!(icon["sizes"], format!("{side}x{side}"));
        assert_eq!(icon["type"], "image/png");
        let src = icon["src"].as_str().ok_or("no src")?;
        assert!(src.starts_with("/admin/assets/"), "{src}");
        let png = server.get(src, None).await?;
        assert_eq!(png.status, 200, "{src}");
        assert_eq!(png.header("content-type"), Some("image/png"), "{src}");
        let png = &png.bytes;
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((width, height), (side, side), "{src}");
    }
    server.stop().await
}

#[tokio::test]
async fn the_manifest_takes_the_servers_light_theme() -> TestResult<()> {
    let server = start_full(
        |config| config.admin.web_theme_light = "catppuccin-latte".to_owned(),
        fixture,
    )
    .await?;
    let sign_in = server.get("/admin/login", None).await?;
    let (_, themes) = asset_link(&sign_in.body, "themes.css").ok_or("no themes.css")?;
    let themes = server.get(&themes, None).await?.body;
    let theme = themes
        .split(":root[data-light=\"catppuccin-latte\"] {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .ok_or("no such theme")?;
    let file = server
        .get(link_href(&sign_in.body, "rel=\"manifest\"")?, None)
        .await?;
    let manifest: serde_json::Value = serde_json::from_str(&file.body)?;
    for (key, token) in [("theme_color", "surface"), ("background_color", "bg")] {
        let value = manifest[key].as_str().ok_or("no colour")?;
        assert!(
            theme.contains(&format!("--l-{token}: {value};")),
            "{key} {value}: {theme}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn the_navigation_folds_behind_a_menu_control_that_works_without_scripts() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    for path in [
        "/admin/",
        "/admin/documents",
        "/admin/documents/JD-1",
        "/admin/audit",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        let nav = page
            .body
            .split("<nav class=\"sidenav\"")
            .nth(1)
            .and_then(|rest| rest.split("</nav>").next())
            .ok_or("no navigation")?;
        // Open in the page, so it shows without scripts; the script folds
        // it on a narrow screen.
        let at = positions(
            nav,
            &[
                "<details class=\"nav-menu\" id=\"main-nav\" open>",
                "<summary class=\"nav-toggle\">Menu</summary>",
                "<ul>",
                "href=\"/admin/documents\"",
                "</ul>",
                "</details>",
            ],
        )?;
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{path}: {nav}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_joedocs_menu_button_in_the_top_bar_controls_the_navigation() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let button = "<button type=\"button\" class=\"nav-button\" aria-expanded=\"false\" aria-controls=\"main-nav\" aria-label=\"JoeDocs menu\" data-nav-button>";
    for path in [
        "/admin/",
        "/admin/documents/JD-1",
        "/admin/audit",
        "/admin/board",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        let topbar = page
            .body
            .split("<header class=\"topbar\">")
            .nth(1)
            .and_then(|rest| rest.split("</header>").next())
            .ok_or("no top bar")?;
        // The title still leads to the Overview (wide screens); the button
        // beside it opens the menu (narrow screens), its glyph decorative.
        let at = positions(
            topbar,
            &[
                "<a class=\"brand\" href=\"/admin/\">JoeDocs</a>",
                button,
                "<span aria-hidden=\"true\">&#9776;</span>",
                "JoeDocs</button>",
                "role=\"search\"",
            ],
        )?;
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{path}: {topbar}");
        assert_eq!(page.body.matches("id=\"main-nav\"").count(), 1, "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_documents_text_is_capped_at_the_configured_width() -> TestResult<()> {
    for (width, expected) in [
        (
            None,
            Some("<div class=\"markdown\" data-text-width=\"100\">"),
        ),
        (
            Some(72),
            Some("<div class=\"markdown\" data-text-width=\"72\">"),
        ),
        (Some(0), None),
    ] {
        let server = start_full(
            |config| {
                if let Some(width) = width {
                    config.admin.web_text_width = width;
                }
            },
            fixture,
        )
        .await?;
        let cookie = server.login().await?;
        let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
        assert_eq!(page.status, 200);
        if let Some(div) = expected {
            assert!(page.body.contains(div), "{width:?}: {}", page.body);
        } else {
            assert!(
                page.body.contains("<div class=\"markdown\">"),
                "{}",
                page.body
            );
            assert!(!page.body.contains("data-text-width"), "{}", page.body);
        }
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_width_button_sits_before_the_theme_button_on_every_layout_page() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let button = "<button type=\"button\" class=\"icon-button\" data-width-toggle aria-pressed=\"false\" aria-label=\"Full width\" title=\"Fixed or full width\">";
    for path in [
        "/admin/",
        "/admin/documents/JD-1",
        "/admin/audit",
        "/admin/board",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        assert_eq!(page.body.matches("data-width-toggle").count(), 1, "{path}");
        let width = page
            .body
            .find(button)
            .ok_or(format!("{path}: no width button"))?;
        let theme = page
            .body
            .find("<button type=\"button\" class=\"icon-button\" data-theme-toggle")
            .ok_or("no theme button")?;
        let between = &page.body[width..theme];
        assert_eq!(
            between.matches("<button").count(),
            1,
            "{path}: the width button comes just before the theme button"
        );
        assert!(between.contains("</svg>"), "{path}: it has an icon");
    }
    let print = server
        .get("/admin/documents/JD-1/print", Some(&cookie))
        .await?;
    assert_eq!(print.status, 200);
    assert!(!print.body.contains("data-width-toggle"), "{}", print.body);
    server.stop().await
}

#[tokio::test]
async fn each_menu_item_has_its_icon_from_one_sprite_per_page() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let items = [
        ("/admin/", "overview", "Overview"),
        ("/admin/board", "board", "Board"),
        ("/admin/documents", "documents", "Documents"),
        ("/admin/projects", "projects", "Projects"),
        ("/admin/keys", "api_keys", "API keys"),
        ("/admin/users", "users", "Users"),
        ("/admin/skills", "skills", "Skills"),
        ("/admin/audit", "audit", "Audit"),
        ("/admin/archive", "archive", "Archive"),
        ("/admin/maintenance", "maintenance", "Maintenance"),
    ];
    for path in ["/admin/", "/admin/documents/JD-1", "/admin/audit"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        let body = &page.body;
        assert_eq!(body.matches("<svg class=\"sprite\"").count(), 1, "{path}");
        assert_eq!(body.matches("<symbol id=\"icon-").count(), 12, "{path}");
        let sprite = body.find("<svg class=\"sprite\"").ok_or("no sprite")?;
        let shell = body.find("<div class=\"shell\">").ok_or("no shell")?;
        assert!(sprite < shell, "{path}: the sprite comes first");
        let nav = body
            .split("<nav class=\"sidenav\"")
            .nth(1)
            .and_then(|rest| rest.split("</nav>").next())
            .ok_or("no navigation")?;
        let mut last = 0;
        for (href, icon, label) in items {
            let link = nav
                .split(&format!("<a href=\"{href}\""))
                .nth(1)
                .and_then(|rest| rest.split("</a>").next())
                .ok_or(format!("{path}: no link {href}"))?;
            let svg = format!(
                "><svg class=\"nav-icon\" aria-hidden=\"true\" focusable=\"false\"><use href=\"#icon-{icon}\"/></svg><span>{label}</span>"
            );
            assert!(link.ends_with(&svg), "{path} {href}: {link}");
            let at = nav.find(&format!("<a href=\"{href}\"")).unwrap_or_default();
            assert!(at > last || last == 0, "{path}: menu order");
            last = at;
        }
    }
    let login = server.get("/admin/login", None).await?;
    assert!(!login.body.contains("class=\"sprite\""), "{}", login.body);
    server.stop().await
}

/// A title's icon draws in the title's text colour, its cut-outs in the
/// page's background, while the menu's icons keep their colours (JD-108
/// REQ-05; amendment 01, AMD01-REQ-07).
#[tokio::test]
async fn title_icons_take_the_titles_text_colour() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    let (_, path) = asset_link(&page.body, "app.css").ok_or("app.css not linked")?;
    let css = server.get(&path, None).await?.body;
    let rule = css
        .split(".title-icon {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .ok_or("no .title-icon rule")?;
    for token in ["--icon-primary", "--icon-secondary", "--icon-accent"] {
        assert!(
            rule.contains(&format!("{token}: currentColor;")),
            "{token}: {rule}"
        );
    }
    assert!(rule.contains("--icon-surface: var(--bg);"), "{rule}");
    server.stop().await?;
    Ok(())
}

/// Each menu page's title starts with its menu icon, `1em` square and
/// hidden from assistive technology; other titles have none (JD-108
/// REQ-05, D-10).
#[tokio::test]
async fn each_menu_page_title_starts_with_its_icon() -> TestResult<()> {
    // The Users page is for signed-in users, so the pages are read as one.
    let (server, initial) = start_themed(|_| {}).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let pages = [
        ("/admin/", "overview", "Overview"),
        ("/admin/board", "board", "Board"),
        ("/admin/documents", "documents", "Documents"),
        ("/admin/projects", "projects", "Projects"),
        ("/admin/keys", "api_keys", "API keys"),
        ("/admin/users", "users", "Users"),
        ("/admin/skills", "skills", "Skills"),
        ("/admin/audit", "audit", "Audit"),
        ("/admin/archive", "archive", "Archive"),
        ("/admin/maintenance", "maintenance", "Maintenance"),
    ];
    for (path, icon, title) in pages {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        let want = format!(
            "<h1><svg class=\"title-icon\" aria-hidden=\"true\" focusable=\"false\"><use href=\"#icon-{icon}\"/></svg>{title}</h1>"
        );
        assert!(page.body.contains(&want), "{path}: {want}");
        assert_eq!(
            page.body.matches("class=\"title-icon\"").count(),
            1,
            "{path}"
        );
    }
    for path in [
        "/admin/documents/JD-1",
        "/admin/search?q=alpha",
        "/admin/documents/JD-1/history",
        "/admin/account",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        assert!(!page.body.contains("title-icon"), "{path}");
    }
    server.stop().await
}

/// The side menu has one round button that collapses it to its icons and
/// expands it again (JD-108 REQ-07): a real button that names what it
/// does, says whether the menu is expanded and which menu it controls,
/// first in the menu so it comes before the links. Each link keeps its
/// label as text, so its accessible name stays when the labels are hidden.
#[tokio::test]
async fn the_side_menu_has_a_collapse_button() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let button = "<button type=\"button\" class=\"menu-collapse\" data-menu-toggle aria-expanded=\"true\" aria-controls=\"main-nav\" aria-label=\"Collapse the menu\" title=\"Collapse the menu\">";
    for path in ["/admin/", "/admin/documents/JD-1", "/admin/board"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        assert_eq!(page.body.matches("data-menu-toggle").count(), 1, "{path}");
        let nav = page
            .body
            .split("<nav class=\"sidenav\"")
            .nth(1)
            .and_then(|rest| rest.split("</nav>").next())
            .ok_or("no navigation")?;
        let at = nav
            .find(button)
            .ok_or(format!("{path}: no collapse button"))?;
        let first_link = nav.find("<a href=").ok_or("no link")?;
        assert!(at < first_link, "{path}: the button comes before the links");
        assert!(
            nav.contains("<span>Overview</span></a>"),
            "{path}: the labels stay in the links"
        );
    }
    let print = server
        .get("/admin/documents/JD-1/print", Some(&cookie))
        .await?;
    assert!(!print.body.contains("data-menu-toggle"), "{}", print.body);
    server.stop().await
}

/// The documents of [`fixture`], written as `laptop-key` with no key ID as
/// before 0.6.7, then a note the key writes with its ID (JD-108), then the
/// key renamed `laptop-2`.
fn renamed_key_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    fixture(store)?;
    let key = store.create_key(
        "laptop-key",
        &["joedocs:write".parse()?],
        &joedocs::auth::CountingRandom(7),
    )?;
    store.create(
        &Actor::new("laptop-key", "claude-code").with_key(key.key.id.clone()),
        NewDocument {
            project: "joedocs".into(),
            title: "Keyed note".into(),
            content: "Written with the key's ID.\n".into(),
            ..NewDocument::default()
        },
    )?;
    store.rename_key("laptop-key", "laptop-2")?;
    Ok(())
}

/// `admin.web_current_key_names` (JD-108 REQ-09): off, pages show the
/// names documents recorded; on, a renamed key's current name, with the
/// recorded one kept in view (D-09), on the document page, History, the
/// Board and its preview, and the Documents list.
#[tokio::test]
async fn renamed_keys_show_their_current_names_only_with_the_option() -> TestResult<()> {
    for on in [false, true] {
        let server =
            start_full(|c| c.admin.web_current_key_names = on, renamed_key_fixture).await?;
        let cookie = server.login().await?;
        let get = |path: &'static str| {
            let server = &server;
            let cookie = &cookie;
            async move {
                let page = server.get(path, Some(cookie)).await?;
                assert_eq!(page.status, 200, "{path}");
                TestResult::Ok(page.body)
            }
        };
        let keyed = server
            .get("/admin/documents?q=Keyed", Some(&cookie))
            .await?
            .body;
        let keyed_id = main_part(&keyed)
            .split("<code>")
            .nth(1)
            .and_then(|rest| rest.split("</code>").next())
            .ok_or("no keyed note")?
            .to_owned();
        let document = get("/admin/documents/JD-1").await?;
        let history = get("/admin/documents/JD-1/history").await?;
        let board = get("/admin/board").await?;
        let list = get("/admin/documents").await?;
        let preview = server
            .get(&format!("/admin/board/preview/{keyed_id}"), Some(&cookie))
            .await?
            .body;
        let note = server
            .get(&format!("/admin/documents/{keyed_id}"), Some(&cookie))
            .await?
            .body;
        let both = "laptop-2 (recorded as laptop-key)";
        let titled = "title=\"Recorded as laptop-key\">laptop-2</span>";
        if on {
            assert!(document.contains(&format!("by {both}")), "{document}");
            assert!(history.contains(both), "{history}");
            assert!(board.contains(titled), "{board}");
            assert!(list.contains(titled), "{list}");
            assert!(preview.contains(titled), "{preview}");
            assert!(note.contains(&format!("by {both}")), "{note}");
        } else {
            for page in [&document, &history, &board, &list, &preview, &note] {
                assert!(!page.contains("laptop-2"), "{page}");
                assert!(!page.contains("recorded as"), "{page}");
                assert!(!page.contains("Recorded as"), "{page}");
            }
            assert!(document.contains("by laptop-key"), "{document}");
        }
        server.stop().await?;
    }
    Ok(())
}

/// A multi-file note "Shared note" whose main file the key `desk-key`
/// wrote (its ID recorded) before it was renamed `desk-2`; then `stage`
/// more writes: 1, the key `phone-key` adds the file `parts/one`, with a
/// custom `updated_by_key` holding `desk-key`'s ID; 2, also a keyless edit
/// of that file by `ci-bot`; 3, also a keyless update of the main file by
/// `ci-bot` (JD-108 amendment 01, AMD01-REQ-05).
fn sub_file_writer_fixture(store: &mut Store, stage: u8) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile, Update};
    fixture(store)?;
    let scopes = ["joedocs:write".parse()?];
    let desk = store.create_key("desk-key", &scopes, &joedocs::auth::CountingRandom(11))?;
    let phone = store.create_key("phone-key", &scopes, &joedocs::auth::CountingRandom(23))?;
    let shared = store.create(
        &Actor::new("desk-key", "claude-code").with_key(desk.key.id.clone()),
        NewDocument {
            project: "joedocs".into(),
            title: "Shared note".into(),
            content: "The main file.\n".into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.rename_key("desk-key", "desk-2")?;
    let custom = joedocs::document::front_matter::Fields::new();
    store.create_file(
        &Actor::new("phone-key", "claude-code").with_key(phone.key.id.clone()),
        &NewFile {
            document_id: shared.id.clone(),
            file: "parts/one".into(),
            content: "A part.\n".into(),
            front_matter: custom.clone(),
            expected_revision: None,
            summary: None,
        },
    )?;
    let bot = Actor::new("ci-bot", "joedocs-cli");
    if stage >= 2 {
        store.update_file(
            &bot,
            &shared.id,
            "parts/one",
            "A part, edited.\n",
            &custom,
            None,
            None,
        )?;
    }
    if stage >= 3 {
        store.update(
            &bot,
            Update {
                id: shared.id.clone(),
                content: "The main file, edited.\n".into(),
                expected_revision: 3,
                front_matter: joedocs::document::front_matter::Fields::new(),
                summary: None,
            },
        )?;
    }
    Ok(())
}

/// With current key names on, the list pages credit a document's latest
/// revision to the key that wrote it: a sub-file write never shows the
/// main file's earlier writer (JD-108 amendment 01, AMD01-REQ-05,
/// AMD01-AC-05). A client can no longer set a sub-file's `updated_by_key`:
/// the server writes it (JD-152).
#[tokio::test]
async fn a_sub_file_write_is_credited_to_its_own_writer() -> TestResult<()> {
    for (stage, writer) in [(1, "phone-key"), (2, "ci-bot"), (3, "ci-bot")] {
        let server = start_full(
            |c| c.admin.web_current_key_names = true,
            |store| sub_file_writer_fixture(store, stage),
        )
        .await?;
        let cookie = server.login().await?;
        let list = server
            .get("/admin/documents?q=Shared", Some(&cookie))
            .await?
            .body;
        let id = main_part(&list)
            .split("<code>")
            .nth(1)
            .and_then(|rest| rest.split("</code>").next())
            .ok_or("no shared note")?
            .to_owned();
        let board = server.get("/admin/board", Some(&cookie)).await?.body;
        let preview = server
            .get(&format!("/admin/board/preview/{id}"), Some(&cookie))
            .await?
            .body;
        for (name, page) in [("list", &list), ("board", &board), ("preview", &preview)] {
            assert!(!page.contains("desk-2"), "stage {stage}, {name}: {page}");
            assert!(page.contains(writer), "stage {stage}, {name}: {page}");
        }
        server.stop().await?;
    }
    Ok(())
}

/// A document page's header names its revision's writer as "Updated by"
/// does: through the key ID the main file records for that revision, even
/// when the key's earlier name is also a user's (AMD01-REQ-05,
/// AMD01-AC-06).
#[tokio::test]
async fn the_header_and_updated_by_agree_on_a_renamed_key() -> TestResult<()> {
    let server = start_full(
        |c| c.admin.web_current_key_names = true,
        |store| {
            renamed_key_fixture(store)?;
            store.create_user(
                "laptop-key",
                "initial-hash",
                &joedocs::auth::CountingRandom(31),
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let keyed = server
        .get("/admin/documents?q=Keyed", Some(&cookie))
        .await?
        .body;
    let id = main_part(&keyed)
        .split("<code>")
        .nth(1)
        .and_then(|rest| rest.split("</code>").next())
        .ok_or("no keyed note")?
        .to_owned();
    let note = server
        .get(&format!("/admin/documents/{id}"), Some(&cookie))
        .await?
        .body;
    let header = note
        .split("<span class=\"hint\">updated ")
        .nth(1)
        .and_then(|rest| rest.split("</span>").next())
        .ok_or("no header line")?;
    assert!(
        header.contains("by laptop-2 (recorded as laptop-key) (claude-code)"),
        "{header}"
    );
    let updated = note
        .split("<dt>Updated</dt>")
        .nth(1)
        .and_then(|rest| rest.split("</dd>").next())
        .ok_or("no Updated fact")?;
    assert!(
        updated.contains("by laptop-2 (recorded as laptop-key) (claude-code)"),
        "{updated}"
    );
    server.stop().await?;
    Ok(())
}

/// The STEP-08 vault plus files in two more directories of the backlog
/// JD-3: `sources/S-001-one`, `sources/S-002-two` and
/// `critiques/methodology`, beside `items/one`.
fn files_tree_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewFile};
    fixture(store)?;
    for file in [
        "sources/S-001-one",
        "sources/S-002-two",
        "critiques/methodology",
    ] {
        store.create_file(
            &Actor::new("laptop-key", "claude-code"),
            &NewFile {
                document_id: "JD-3".into(),
                file: file.into(),
                content: format!("{file} body.\n"),
                front_matter: joedocs::document::front_matter::Fields::new(),
                expected_revision: None,
                summary: None,
            },
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn the_files_panel_folds_each_directory_and_opens_the_shown_files() -> TestResult<()> {
    let server = start_full(|_| {}, files_tree_fixture).await?;
    let cookie = server.login().await?;
    let page = server
        .get(
            "/admin/documents/JD-3?file=sources/S-002-two",
            Some(&cookie),
        )
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let panel = page
        .body
        .split("data-files=\"JD-3\"")
        .nth(1)
        .and_then(|rest| rest.split("</section>").next())
        .ok_or("no Files panel")?;
    // The folder folds only: the section itself folds too (JD-84).
    let dirs: Vec<(String, bool)> = tags(panel)
        .into_iter()
        .filter(|t| t.name == "details" && t.get("data-dir").is_some())
        .map(|t| {
            (
                t.get("data-dir").unwrap_or_default().to_owned(),
                t.get("open").is_some(),
            )
        })
        .collect();
    assert_eq!(
        dirs,
        [
            ("critiques".to_owned(), false),
            ("items".to_owned(), false),
            ("sources".to_owned(), true),
        ],
        "{panel}"
    );
    // The main file first, then each directory with its count; files are
    // named within their directory.
    let at = positions(
        panel,
        &[
            "Backlog (main file)</a>",
            "<summary>critiques <span class=\"file-count\">1",
            ">methodology</a>",
            "<summary>items <span class=\"file-count\">1",
            ">one</a>",
            "<summary>sources <span class=\"file-count\">2",
            ">S-001-one</a>",
            "href=\"/admin/documents/JD-3?file=sources%2FS-002-two\" aria-current=\"page\">S-002-two</a>",
        ],
    )?;
    assert!(at.windows(2).all(|w| w[0] < w[1]), "{panel}");
    assert_eq!(panel.matches("aria-current").count(), 1, "{panel}");
    // The main file shown: every directory starts closed.
    let main = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    let panel = main
        .body
        .split("data-files=\"JD-3\"")
        .nth(1)
        .and_then(|rest| rest.split("</section>").next())
        .ok_or("no Files panel")?;
    // Three folder folds, all closed; the section's own fold is open.
    assert_eq!(
        panel.matches("<details class=\"file-dir\"").count(),
        3,
        "{panel}"
    );
    assert_eq!(panel.matches(" open").count(), 1, "{panel}");
    assert!(panel.contains("data-fold=\"files\" open"), "{panel}");
    server.stop().await
}

#[tokio::test]
async fn the_board_and_documents_remember_their_view_and_offer_a_reset() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    // The menu's Board and Documents links are marked for the script,
    // which points them at the remembered view; the other links are not.
    let home = server.get("/admin/", Some(&cookie)).await?;
    let marked: Vec<(String, String)> = tags(&home.body)
        .into_iter()
        .filter(|t| t.name == "a" && t.get("data-remember").is_some())
        .map(|t| {
            (
                t.get("href").unwrap_or_default().to_owned(),
                t.get("data-remember").unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        marked,
        [
            ("/admin/board".to_owned(), "board".to_owned()),
            ("/admin/documents".to_owned(), "documents".to_owned()),
        ]
    );
    // Documents has a visible Reset filters button for its view; the Board
    // has one reset, its actions menu's Reset view (JD-71 amendment 03).
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    let button = tags(&page.body)
        .into_iter()
        .find(|t| t.name == "button" && t.get("data-reset-view") == Some("documents"))
        .ok_or("no Reset filters button")?;
    assert_eq!(button.get("type"), Some("button"));
    assert!(
        page.body
            .contains("data-reset-view=\"documents\">Reset filters</button>")
    );
    let board = server.get("/admin/board", Some(&cookie)).await?;
    let resets: Vec<Tag> = tags(&board.body)
        .into_iter()
        .filter(|t| t.get("data-reset-view") == Some("board"))
        .collect();
    assert_eq!(resets.len(), 1, "one Board reset");
    assert_eq!(resets[0].name, "a");
    assert_eq!(resets[0].get("href"), Some("/admin/board"));
    assert!(
        board
            .body
            .contains("href=\"/admin/board\" data-reset-view=\"board\">Reset view</a>")
    );
    assert!(!board.body.contains("Reset filters"));
    assert!(!board.body.contains("Reset the filters"));
    server.stop().await
}

#[tokio::test]
async fn views_are_remembered_only_from_pages_with_their_filter_form() -> TestResult<()> {
    // `app.js` remembers a view on load only when the page carries the
    // view's filter form (JD-74), so a refusal at the same address leaves
    // the remembered view alone. These are the markers it looks for.
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let board_form = |body: &str| {
        tags(body)
            .iter()
            .any(|t| t.name == "form" && t.get("data-board-filters").is_some())
    };
    let documents_form = |body: &str| {
        tags(body)
            .iter()
            .any(|t| t.name == "form" && t.get("id") == Some("documents-filters"))
    };
    let board = server.get("/admin/board", Some(&cookie)).await?;
    assert!(board_form(&board.body), "the Board has its form");
    let documents = server.get("/admin/documents", Some(&cookie)).await?;
    assert!(documents_form(&documents.body), "Documents has its form");
    for path in [
        "/admin/board?project=no-such-project",
        "/admin/documents?sort=zzz",
    ] {
        let refused = server.get(path, Some(&cookie)).await?;
        assert_eq!(refused.status, 400, "{path}");
        assert!(!board_form(&refused.body), "{path}");
        assert!(!documents_form(&refused.body), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn every_signed_in_page_has_one_back_to_top_button() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    for path in [
        "/admin/",
        "/admin/board",
        "/admin/documents",
        "/admin/documents/JD-1",
        "/admin/documents/JD-1?view=source",
        "/admin/search?q=body",
        "/admin/audit",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        let buttons: Vec<Tag> = tags(&page.body)
            .into_iter()
            .filter(|t| t.name == "button" && t.get("data-to-top").is_some())
            .collect();
        assert_eq!(buttons.len(), 1, "{path}: one back-to-top button");
        let button = &buttons[0];
        assert_eq!(button.get("type"), Some("button"), "{path}");
        assert_eq!(button.get("aria-label"), Some("Back to top"), "{path}");
        // Hidden until the page has scrolled; app.js shows it.
        assert!(button.get("hidden").is_some(), "{path}: hidden at first");
        assert!(page.body.contains("&#128285;"), "{path}: the 🔝 glyph");
    }
    // The sign-in page has no layout, so no button.
    let sign_in = server.get("/admin/login", None).await?;
    assert!(!sign_in.body.contains("data-to-top"));
    server.stop().await
}

// --- JD-47: the Board -------------------------------------------------------

/// Front matter fields from a JSON object.
fn front(value: serde_json::Value) -> joedocs::document::front_matter::Fields {
    match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => joedocs::document::front_matter::Fields::new(),
    }
}

/// Creates one document as `laptop-key` and returns its ID.
fn board_doc(
    store: &mut Store,
    (project, doc_type, status): (&str, &str, &str),
    title: &str,
    fields: serde_json::Value,
) -> TestResult<String> {
    use joedocs::store::{Actor, NewDocument};
    let created = store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: project.into(),
            doc_type: Some(doc_type.into()),
            status: Some(status.into()),
            title: title.into(),
            content: format!("# {title}\n"),
            front_matter: front(fields),
            multifile: title.contains("backlog"),
            ..NewDocument::default()
        },
    )?;
    Ok(created.id)
}

/// Two projects for the Board: `alpha` (AL) with plans, notes and ideas in
/// several statuses, `attention` values and builder states, and `beta` (BE).
fn board_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewFile};
    use serde_json::json;
    store.add_project("alpha", "AL", Some("Alpha"))?;
    store.add_project("beta", "BE", Some("Beta"))?;
    let docs = [
        (
            "plans",
            "draft",
            "Draft plan",
            json!({"attention": "Needs a decision"}),
        ),
        (
            "plans",
            "approved",
            "Building plan",
            json!({"implementation_status": "in-progress", "current_step": "STEP-02"}),
        ),
        (
            "plans",
            "approved",
            "Built plan",
            json!({"implementation_status": "completed"}),
        ),
        (
            "notes",
            "done",
            "Closed note",
            json!({"attention": "closed attention"}),
        ),
        ("notes", "review", "False note", json!({"attention": false})),
        ("ideas", "review", "Empty idea", json!({"attention": ""})),
    ];
    for (doc_type, status, title, fields) in docs {
        board_doc(store, ("alpha", doc_type, status), title, fields)?;
    }
    for n in 7..=10 {
        board_doc(
            store,
            ("alpha", "notes", "draft"),
            &format!("Filler {n}"),
            json!({}),
        )?;
    }
    board_doc(
        store,
        ("beta", "issues", "draft"),
        "Beta issue",
        json!({"kind": "bug", "severity": "low", "repository": "o/r", "found_in": "0.6.9", "reported_by": "user"}),
    )?;
    let backlog = board_doc(store, ("beta", "notes", "draft"), "Beta backlog", json!({}))?;
    store.create_file(
        &Actor::new("laptop-key", "claude-code"),
        &NewFile {
            document_id: backlog,
            file: "items/one".into(),
            content: "Item.\n".into(),
            front_matter: front(json!({"x_attention": "only on a file"})),
            expected_revision: None,
            summary: None,
        },
    )?;
    Ok(())
}

/// The `data-id` of every card on a Board page or fragment, in order.
fn board_cards(body: &str) -> Vec<String> {
    body.split("<article class=\"bcard")
        .skip(1)
        .filter_map(|part| {
            let start = part.find("data-id=\"")? + 9;
            Some(part[start..].split('"').next()?.to_owned())
        })
        .collect()
}

/// The card of `id`, from its opening tag to its end.
fn board_card<'a>(body: &'a str, id: &str) -> &'a str {
    let marker = format!("data-id=\"{id}\"");
    body.find(&marker)
        .and_then(|at| {
            let start = body[..at].rfind("<article")?;
            let end = body[at..].find("</article>")? + at;
            Some(&body[start..end])
        })
        .unwrap_or("")
}

/// The `data-` attribute `name` of every element that has one, in order.
fn data_values(body: &str, name: &str) -> Vec<String> {
    let marker = format!("data-{name}=\"");
    body.split(&marker)
        .skip(1)
        .filter_map(|part| part.split('"').next().map(str::to_owned))
        .collect()
}

/// One approved plan in each builder state, AL-1 to AL-7 in this order,
/// all at `STEP-02`.
fn board_build_fixture(store: &mut Store) -> TestResult<()> {
    use serde_json::json;
    store.add_project("alpha", "AL", Some("Alpha"))?;
    for state in [
        "in-progress",
        "blocked",
        "waiting-for-user",
        "fixing",
        "in-review",
        "completed",
        "not-started",
    ] {
        board_doc(
            store,
            ("alpha", "plans", "approved"),
            &format!("Plan {state}"),
            json!({"implementation_status": state, "current_step": "STEP-02"}),
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn the_board_marks_plans_being_built_waiting_or_fixing() -> TestResult<()> {
    let server = start_full(|_| {}, board_build_fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for (id, state, label, title) in [
        (
            "AL-1",
            "in-progress",
            "Being built, STEP-02",
            "Being built: STEP-02",
        ),
        (
            "AL-2",
            "blocked",
            "Being built, blocked, STEP-02",
            "Being built (blocked): STEP-02",
        ),
        (
            "AL-3",
            "waiting-for-user",
            "Being built, waiting for you, STEP-02",
            "Being built (waiting for you): STEP-02",
        ),
        (
            "AL-4",
            "fixing",
            "Being built, fixing, STEP-02",
            "Being built (fixing): STEP-02",
        ),
    ] {
        let card = board_card(&page.body, id);
        for part in [
            format!("data-building=\"{state}\""),
            format!("aria-label=\"{label}\""),
            format!("title=\"{title}\""),
        ] {
            assert!(card.contains(&part), "{id}: {part}: {card}");
        }
    }
    // Reviewed, built and not yet started plans are not being built.
    for id in ["AL-5", "AL-6", "AL-7"] {
        let card = board_card(&page.body, id);
        assert!(
            !card.is_empty() && !card.contains("data-building"),
            "{id}: {card}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_board_shows_open_documents_by_status_and_type() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let anonymous = server.get("/admin/board", None).await?;
    assert_eq!(anonymous.status, 303, "{}", anonymous.body);
    let cookie = server.login().await?;
    let before = server.audit()?.len();
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let rows = server.audit()?;
    let board_rows = rows[before..]
        .iter()
        .filter(|(t, _, _)| t == "admin:documents.board")
        .count();
    assert_eq!(board_rows, 1, "{:?}", &rows[before..]);
    let home = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(
        page.header("content-security-policy"),
        home.header("content-security-policy"),
        "the Board keeps the default policy"
    );
    // Columns: the active statuses (JD-128 REQ-14), in documents.statuses
    // order; rows: types with cards, in documents.types order.
    assert_eq!(
        data_values(&page.body, "column"),
        ["draft", "review", "approved", "in-progress"]
    );
    assert_eq!(
        data_values(&page.body, "row-key"),
        ["plans", "ideas", "issues", "notes"]
    );
    let cards = board_cards(&page.body);
    for id in [
        "AL-1", "AL-2", "AL-3", "AL-5", "AL-6", "AL-7", "BE-1", "BE-2",
    ] {
        assert!(cards.contains(&id.to_owned()), "{id}: {cards:?}");
    }
    assert!(
        !cards.contains(&"AL-4".to_owned()),
        "done is closed: {cards:?}"
    );
    let lit = board_card(&page.body, "AL-1");
    for part in [
        "href=\"/admin/documents/AL-1\"",
        ">Draft plan</a>",
        ">AL-1<",
        ">plans<",
        ">r1<",
        ">laptop-key<",
        "<time datetime=\"",
        "bcard-attention",
        "Needs a decision",
    ] {
        assert!(lit.contains(part), "{part}: {lit}");
    }
    assert!(page.body.contains("class=\"board-cell board-cell-draft\""));
    for unlit in ["AL-5", "AL-6", "BE-2"] {
        let card = board_card(&page.body, unlit);
        assert!(
            !card.is_empty() && !card.contains("bcard-attention"),
            "{unlit}: {card}"
        );
    }
    let building = board_card(&page.body, "AL-2");
    assert!(
        building.contains("data-building=\"in-progress\""),
        "{building}"
    );
    assert!(
        building.contains("aria-label=\"Being built, STEP-02\""),
        "{building}"
    );
    assert!(
        building.contains("<span class=\"bcard-step\">STEP-02</span>"),
        "the current step beside the mark: {building}"
    );
    assert!(!board_card(&page.body, "AL-3").contains("data-building"));
    // Board sits right under Overview.
    let overview = page.body.find("href=\"/admin/\"").ok_or("overview link")?;
    let board = page.body.find(">Board</span></a>").ok_or("board link")?;
    let documents = page
        .body
        .find("href=\"/admin/documents\"")
        .ok_or("documents")?;
    assert!(overview < board && board < documents);
    // The grid alone, for the page script.
    let fragment = server.get("/admin/board?fragment=1", Some(&cookie)).await?;
    assert_eq!(fragment.status, 200);
    assert!(
        fragment
            .body
            .trim_start()
            .starts_with("<div class=\"board-grid")
    );
    assert!(!fragment.body.contains("<html"));
    assert_eq!(board_cards(&fragment.body), cards);
    // The grid says how many of its documents need attention, folded rows
    // included, for the attention switch's count (JD-71 D-10).
    assert!(fragment.body.contains("data-lit=\"1\""));
    let folded = server
        .get("/admin/board?fragment=1&collapse=plans", Some(&cookie))
        .await?;
    assert!(!board_cards(&folded.body).contains(&"AL-1".to_owned()));
    assert!(folded.body.contains("data-lit=\"1\""));
    server.stop().await
}

/// JD-128 REQ-13 and REQ-14: the Board lights the active statuses by
/// default (draft, review, approved, in-progress): a document `in-progress`
/// shows in its column, one `parked` only when asked for.
#[tokio::test]
async fn the_board_lights_the_active_statuses_by_default() -> TestResult<()> {
    let server = start_full(
        |_| {},
        |store| {
            board_fixture(store)?;
            board_doc(
                store,
                ("alpha", "plans", "in-progress"),
                "Plan in progress",
                serde_json::json!({}),
            )?;
            board_doc(
                store,
                ("alpha", "plans", "parked"),
                "Parked plan",
                serde_json::json!({}),
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        data_values(&page.body, "column"),
        ["draft", "review", "approved", "in-progress"]
    );
    assert!(
        page.body
            .contains("<span class=\"badge badge-status-in-progress\">in-progress</span>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("class=\"board-cell board-cell-in-progress\""),
        "{}",
        page.body
    );
    let shown = |body: &str, title: &str| body.contains(&format!(">{title}</a>"));
    assert!(shown(&page.body, "Plan in progress"), "{}", page.body);
    assert!(!shown(&page.body, "Parked plan"), "parked is not active");
    // The status pills list in-progress in documents.statuses order, lit.
    let draft = page
        .body
        .find("id=\"bf-status-draft\"")
        .ok_or("draft pill")?;
    let approved = page
        .body
        .find("id=\"bf-status-approved\"")
        .ok_or("approved pill")?;
    let in_progress = page
        .body
        .find("id=\"bf-status-in-progress\"")
        .ok_or("in-progress pill")?;
    let done = page.body.find("id=\"bf-status-done\"").ok_or("done pill")?;
    assert!(draft < approved && approved < in_progress && in_progress < done);
    assert!(
        page.body
            .contains("value=\"in-progress\" checked id=\"bf-status-in-progress\""),
        "{}",
        page.body
    );
    let parked = server
        .get("/admin/board?status=parked", Some(&cookie))
        .await?;
    assert!(shown(&parked.body, "Parked plan"), "{}", parked.body);
    server.stop().await
}

/// JD-128 REQ-13: `in-progress` takes `review`'s colours wherever a status
/// has its own: badges, the filter pills, the Board's cells and the link
/// map's marks.
#[tokio::test]
async fn in_progress_takes_the_review_colours() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    let (_, path) = asset_link(&page.body, "app.css").ok_or("app.css not linked")?;
    let css = server.get(&path, None).await?.body;
    for rule in [
        ".badge-status-review, .badge-status-in-progress {",
        ".pill.st-review:has(input:checked), .pill.st-in-progress:has(input:checked) {",
        ".board-cell-review, .board-cell-in-progress {",
        ".lm-status-review, .lm-status-in-progress {",
    ] {
        assert!(css.contains(rule), "{rule}");
    }
    server.stop().await
}

/// The Board row with `key`, from its `<section` to its `</section>`.
fn board_row<'a>(body: &'a str, key: &str) -> &'a str {
    let marker = format!("data-row-key=\"{key}\"");
    body.find(&marker)
        .and_then(|at| {
            let start = body[..at].rfind("<section")?;
            let end = body[at..].find("</section>")? + at;
            Some(&body[start..end])
        })
        .unwrap_or("")
}

#[tokio::test]
async fn a_board_group_folds_to_one_line_from_the_address() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &'static str| {
        let (server, cookie) = (&server, cookie.clone());
        async move {
            server
                .get(&format!("/admin/board?{query}"), Some(&cookie))
                .await
        }
    };
    let open = get("group=type").await?;
    let notes_open = board_row(&open.body, "notes");
    assert!(
        notes_open.contains("data-fold=\"notes\" aria-expanded=\"true\""),
        "{notes_open}"
    );
    let notes_cards = board_cards(notes_open).len();
    assert!(notes_cards > 1, "the fixture has several notes");
    for query in [
        "group=type&collapse=notes",
        "group=type&collapse=notes&fragment=1",
        "group=type&collapse=notes&collapse=nowhere",
    ] {
        let page = get(query).await?;
        assert_eq!(page.status, 200, "{query}");
        let notes = board_row(&page.body, "notes");
        assert!(
            notes.starts_with("<section class=\"board-row board-row-folded\""),
            "{query}: {notes}"
        );
        assert!(
            notes.contains("data-fold=\"notes\" aria-expanded=\"false\""),
            "{query}: {notes}"
        );
        assert!(
            board_cards(notes).is_empty(),
            "{query}: no cards when folded"
        );
        // Each status's count instead, adding up to the cards it hides.
        let counts: usize = notes
            .split("<span class=\"board-folded-count\">")
            .skip(1)
            .filter_map(|part| part.split('<').next()?.parse::<usize>().ok())
            .sum();
        assert_eq!(counts, notes_cards, "{query}: {notes}");
        // Other rows keep their cards, unfolded.
        let plans = board_row(&page.body, "plans");
        assert!(
            plans.contains("data-fold=\"plans\" aria-expanded=\"true\""),
            "{query}"
        );
        assert!(!board_cards(plans).is_empty(), "{query}");
    }
    // The page's form carries the folds, so a change keeps them.
    let page = get("group=type&collapse=notes").await?;
    assert!(
        page.body
            .contains("<input type=\"hidden\" name=\"collapse\" value=\"notes\" data-collapse>"),
        "the form holds the fold"
    );
    // The Filters panel is open by default; `filters=closed` keeps it shut,
    // with the key in the form so a filter change keeps it too.
    let find = |body: &str, attribute: &str| -> Option<Tag> {
        tags(body).into_iter().find(|t| t.get(attribute).is_some())
    };
    let shut = get("filters=closed").await?;
    let toggle = find(&shut.body, "data-filter-toggle").ok_or("no Filters toggle")?;
    assert_eq!(
        toggle.get("aria-expanded"),
        Some("false"),
        "closed from the address"
    );
    assert_eq!(toggle.get("aria-controls"), Some("board-filter-panel"));
    let panel = find(&shut.body, "data-filter-panel").ok_or("no Filters panel")?;
    assert_eq!(panel.get("id"), Some("board-filter-panel"));
    assert!(panel.get("hidden").is_some());
    assert!(
        shut.body.contains(
            "<input type=\"hidden\" name=\"filters\" value=\"closed\" data-filters-closed>"
        )
    );
    let toggle = find(&open.body, "data-filter-toggle").ok_or("no Filters toggle")?;
    assert_eq!(toggle.get("aria-expanded"), Some("true"), "open by default");
    let panel = find(&open.body, "data-filter-panel").ok_or("no Filters panel")?;
    assert!(panel.get("hidden").is_none());
    assert!(!open.body.contains("data-filters-closed"));
    // Ungrouped, nothing folds.
    let ungrouped = get("group=none&collapse=all").await?;
    assert!(
        !ungrouped.body.contains("data-fold="),
        "no toggle ungrouped"
    );
    assert_ne!(
        board_cards(&ungrouped.body).len(),
        0,
        "cards show ungrouped"
    );
    server.stop().await
}

#[tokio::test]
async fn the_board_filters_groups_and_sorts_from_the_address() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &'static str| {
        let (server, cookie) = (&server, cookie.clone());
        async move {
            server
                .get(&format!("/admin/board?{query}"), Some(&cookie))
                .await
        }
    };
    let page = get("").await?;
    let done = get("status=done").await?;
    assert_eq!(data_values(&done.body, "column"), ["done"]);
    assert_eq!(board_cards(&done.body), ["AL-4"]);
    assert!(
        !board_card(&done.body, "AL-4").contains("bcard-attention"),
        "a closed status is never lit"
    );
    let beta = get("project=beta").await?;
    assert!(
        board_cards(&beta.body)
            .iter()
            .all(|id| id.starts_with("BE-"))
    );
    assert_eq!(
        data_values(&get("type=plans").await?.body, "row-key"),
        ["plans"]
    );
    assert_eq!(board_cards(&get("attention=1").await?.body), ["AL-1"]);
    assert_eq!(
        data_values(&get("group=project").await?.body, "row-key"),
        ["alpha", "beta"]
    );
    let ungrouped = get("group=none").await?;
    assert_eq!(data_values(&ungrouped.body, "row-key"), ["all"]);
    assert!(ungrouped.body.contains("board-untitled"));
    assert_eq!(
        board_cards(&get("project=alpha&type=notes&sort=id&dir=asc").await?.body),
        ["AL-7", "AL-8", "AL-9", "AL-10", "AL-5"],
        "by number within each cell: draft, then review"
    );
    assert_eq!(
        board_cards(&get("project=alpha&type=notes&sort=id&dir=desc").await?.body),
        ["AL-10", "AL-9", "AL-8", "AL-7", "AL-5"]
    );
    // The filter band reflects the address.
    assert!(
        beta.body
            .contains("name=\"project\" value=\"beta\" checked")
    );
    assert!(
        !beta
            .body
            .contains("name=\"project\" value=\"alpha\" checked")
    );
    assert!(done.body.contains("name=\"status\" value=\"done\" checked"));
    assert!(
        page.body
            .contains("name=\"status\" value=\"draft\" checked")
    );
    assert!(!page.body.contains("name=\"status\" value=\"done\" checked"));
    server.stop().await
}

#[tokio::test]
async fn the_board_filter_panel_has_a_header_line_pills_and_a_picker() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &'static str| {
        let (server, cookie) = (&server, cookie.clone());
        async move {
            server
                .get(&format!("/admin/board?{query}"), Some(&cookie))
                .await
        }
    };
    let find = |body: &str, attribute: &str| -> Option<Tag> {
        tags(body).into_iter().find(|t| t.get(attribute).is_some())
    };
    let bare = get("").await?;
    let body = &bare.body;
    // The View controls sit on the header line, before the panel body.
    let bar = body.find("data-filter-bar").ok_or("no header line")?;
    let panel = body.find("data-filter-panel").ok_or("no panel body")?;
    for control in [
        "name=\"group\" value=\"type\" checked",
        "name=\"dir\" value=\"desc\" checked",
        "<select name=\"sort\"",
    ] {
        let at = body.find(control).ok_or(control)?;
        assert!(bar < at && at < panel, "{control} on the header line");
    }
    assert!(body.contains("type=\"radio\" name=\"group\""));
    // No reset on the header line: the actions menu has it (amendment 03).
    let reset = body.find("data-reset-view").ok_or("no reset")?;
    assert!(reset > panel, "the reset is not on the header line");
    // They sit in a popover behind one compact View button that names the
    // view (JD-71 amendment 01, as JD-70's Tab D).
    let opener = find(body, "data-view-open").ok_or("no View button")?;
    assert_eq!(opener.get("aria-expanded"), Some("false"));
    assert_eq!(opener.get("aria-controls"), Some("bf-view"));
    let pop = find(body, "data-view-pop").ok_or("no View popover")?;
    assert!(pop.get("popover").is_some());
    assert_eq!(pop.get("id"), Some("bf-view"));
    let pop_at = body.find("data-view-pop").ok_or("pop")?;
    for control in ["name=\"group\"", "<select name=\"sort\"", "name=\"dir\""] {
        let at = body.find(control).ok_or(control)?;
        assert!(pop_at < at && at < panel, "{control} in the View popover");
    }
    assert!(body.contains("data-view-summary>Rows by type · Last updated ↓<"));
    let ungrouped = get("group=none&sort=id&dir=asc").await?;
    assert!(
        ungrouped
            .body
            .contains("data-view-summary>No rows · Document ID ↑<")
    );
    // Nothing active: no count, no Clear all.
    assert!(
        find(body, "data-filter-count")
            .ok_or("count")?
            .get("hidden")
            .is_some()
    );
    assert!(
        find(body, "data-filter-clear")
            .ok_or("clear")?
            .get("hidden")
            .is_some()
    );
    // Projects are a picker; types and statuses are pills.
    let picker = find(body, "data-filter-picker").ok_or("no picker")?;
    assert_eq!(picker.get("data-filter-picker"), Some("project"));
    let opener = find(body, "data-picker-open").ok_or("no picker button")?;
    assert_eq!(opener.get("aria-expanded"), Some("false"));
    assert!(body.contains(">All projects<"));
    assert!(body.contains("aria-label=\"Search 2 projects\""));
    assert!(body.contains("aria-label=\"Only Alpha\""));
    assert!(body.contains("<span class=\"picker-meta\">alpha · AL</span>"));
    let all = find(body, "data-pills-all").ok_or("no All pill")?;
    assert_eq!(all.get("aria-pressed"), Some("true"));
    assert!(body.contains("class=\"pill st-review\""));
    assert!(body.contains("data-filter-default=\"draft,review,approved,in-progress\""));
    assert!(body.contains(">Active only<"));
    // The attention switch.
    assert!(body.contains("role=\"switch\" name=\"attention\" value=\"1\""));
    // Filters in force: the count, Clear all, the All pill released, and
    // the picker's button names the choice.
    let chosen = get("project=beta&type=plans&status=done&attention=1").await?;
    let count = find(&chosen.body, "data-filter-count").ok_or("count")?;
    assert!(count.get("hidden").is_none());
    assert!(chosen.body.contains("data-filter-count>4<"));
    assert!(
        find(&chosen.body, "data-filter-clear")
            .ok_or("clear")?
            .get("hidden")
            .is_none()
    );
    assert_eq!(
        find(&chosen.body, "data-pills-all")
            .ok_or("All")?
            .get("aria-pressed"),
        Some("false")
    );
    assert!(chosen.body.contains(">Add or remove projects<"));
    server.stop().await
}

#[tokio::test]
async fn status_shortcuts_and_clear_all_show_only_when_they_do_something() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &'static str| {
        let (server, cookie) = (&server, cookie.clone());
        async move {
            server
                .get(&format!("/admin/board?{query}"), Some(&cookie))
                .await
        }
    };
    let find = |body: &str, attribute: &str| -> Option<Tag> {
        tags(body).into_iter().find(|t| t.get(attribute).is_some())
    };
    // Status shortcuts show only when they would change something, and
    // Clear all only from two chips (amendment 03, as JD-70 option E).
    let hidden = |body: &str, attribute: &str| -> Result<bool, String> {
        Ok(find(body, attribute)
            .ok_or_else(|| attribute.to_owned())?
            .get("hidden")
            .is_some())
    };
    let bare = get("").await?;
    let body = &bare.body;
    assert!(
        hidden(body, "data-pills-default")?,
        "Active only at the default"
    );
    assert!(!hidden(body, "data-pills-every")?);
    assert!(!hidden(body, "data-pills-tools")?);
    let every =
        get("status=draft,review,approved,in-progress,done,parked,superseded,rejected").await?;
    assert!(!hidden(&every.body, "data-pills-default")?);
    assert!(
        hidden(&every.body, "data-pills-every")?,
        "All with every status"
    );
    let done = get("status=done").await?;
    assert!(!hidden(&done.body, "data-pills-default")?);
    assert!(!hidden(&done.body, "data-pills-every")?);
    for (query, shown) in [
        ("type=plans", false),
        ("status=done", false),
        ("type=plans&attention=1", true),
        ("project=beta&type=plans&status=done&attention=1", true),
    ] {
        let page = get(query).await?;
        assert_eq!(!hidden(&page.body, "data-filter-clear")?, shown, "{query}");
    }
    server.stop().await
}

#[tokio::test]
async fn status_shortcuts_hide_when_every_status_is_active() -> TestResult<()> {
    // Every status active: every status is then the default, and Active
    // only and All would both do nothing (JD-128 REQ-14; was
    // `status_shortcuts_hide_when_nothing_is_closed`, when the default was
    // every status not closed).
    let server = start_full(
        |config| config.documents.active_statuses = config.documents.statuses.clone(),
        board_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    for attribute in ["data-pills-tools", "data-pills-default", "data-pills-every"] {
        let tag = tags(&page.body)
            .into_iter()
            .find(|t| t.get(attribute).is_some())
            .ok_or(attribute)?;
        assert!(tag.get("hidden").is_some(), "{attribute} hidden");
    }
    server.stop().await
}

#[tokio::test]
async fn a_long_status_list_is_a_picker() -> TestResult<()> {
    let server = start_full(
        |config| {
            config.documents.statuses.extend(
                [
                    "extra-1", "extra-2", "extra-3", "extra-4", "extra-5", "extra-6",
                ]
                .map(String::from),
            );
        },
        board_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert!(page.body.contains("data-filter-picker=\"status\""));
    assert!(!page.body.contains("data-pills-default"));
    // Eight types stay pills.
    assert!(page.body.contains("data-pills-all"));
    assert!(
        page.body
            .contains("name=\"status\" value=\"draft\" checked")
    );
    server.stop().await
}

#[tokio::test]
async fn the_board_refuses_unknown_filter_values() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    for (query, named) in [
        ("project=zzz", "project: zzz"),
        ("project=alpha,zzz", "project: zzz"),
        ("type=zzz", "type: zzz"),
        ("status=zzz", "status: zzz"),
        ("group=zzz", "group: zzz"),
        ("sort=zzz", "sort: zzz"),
        ("dir=zzz", "dir: zzz"),
        ("fragment=1&project=zzz", "project: zzz"),
    ] {
        let before = server.audit()?.len();
        let reply = server
            .get(&format!("/admin/board?{query}"), Some(&cookie))
            .await?;
        assert_eq!(reply.status, 400, "{query}: {}", reply.body);
        assert!(
            reply.body.contains(named),
            "{query} names {named}: {}",
            reply.body
        );
        let rows = server.audit()?;
        assert!(
            rows[before..]
                .iter()
                .any(|(t, _, o)| t == "admin:documents.board" && o == "invalid_argument"),
            "{query} audited: {:?}",
            &rows[before..]
        );
    }
    // The refusal page offers to reset the Board's remembered filters.
    let page = server.get("/admin/board?type=zzz", Some(&cookie)).await?;
    assert!(
        tags(&page.body).iter().any(|t| t.name == "a"
            && t.get("href") == Some("/admin/board")
            && t.get("data-reset-view") == Some("board")),
        "{}",
        page.body
    );
    // askama escapes the apostrophe.
    assert!(page.body.contains(">Reset the Board&#39;s view</a>"));
    // Empty parts and unknown fold keys are not refusals.
    for query in [
        "project=",
        "project=alpha,,beta",
        "collapse=zzz",
        "attention=yes",
    ] {
        let reply = server
            .get(&format!("/admin/board?{query}"), Some(&cookie))
            .await?;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
    }
    server.stop().await
}

#[tokio::test]
async fn only_projects_take_project_titles_on_the_board() -> TestResult<()> {
    let server = start_full(
        |_| {},
        |store| {
            board_fixture(store)?;
            store.add_project("notes", "NO", Some("Notes project"))?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    // The type pill shows the type, the picker row the project's title.
    assert!(
        page.body.contains("id=\"bf-type-notes\">notes</label>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("<span class=\"picker-name\">Notes project</span>")
    );
    assert!(!page.body.contains("id=\"bf-type-notes\">Notes project"));
    server.stop().await
}

#[tokio::test]
async fn the_board_reads_comma_separated_filters() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &'static str| {
        let (server, cookie) = (&server, cookie.clone());
        async move {
            server
                .get(&format!("/admin/board?{query}"), Some(&cookie))
                .await
        }
    };
    // One key with commas, repeated keys, and both mixed name the same
    // projects.
    let repeated = board_cards(&get("project=alpha&project=beta").await?.body);
    assert!(repeated.iter().any(|id| id.starts_with("AL-")));
    assert!(repeated.iter().any(|id| id.starts_with("BE-")));
    assert_eq!(
        board_cards(&get("project=alpha,beta").await?.body),
        repeated
    );
    assert_eq!(
        board_cards(&get("project=alpha,beta&project=beta").await?.body),
        repeated
    );
    assert_eq!(
        board_cards(&get("project=beta,,beta").await?.body),
        board_cards(&get("project=beta").await?.body),
        "empty parts and duplicates are dropped"
    );
    // A comma sent as %2C stays inside the value: one name, no project.
    assert_eq!(
        board_cards(&get("project=alpha%2Cbeta").await?.body),
        Vec::<String>::new()
    );
    assert_eq!(
        data_values(&get("type=plans,notes").await?.body, "row-key"),
        data_values(&get("type=plans&type=notes").await?.body, "row-key")
    );
    let statuses = get("status=draft,done").await?;
    assert_eq!(data_values(&statuses.body, "column"), ["draft", "done"]);
    let folded = get("group=type&collapse=notes,plans").await?;
    for key in ["notes", "plans"] {
        assert!(
            board_row(&folded.body, key)
                .starts_with("<section class=\"board-row board-row-folded\""),
            "{key} folded"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn the_board_form_ticks_only_the_named_projects_and_types() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &'static str| {
        let (server, cookie) = (&server, cookie.clone());
        async move {
            server
                .get(&format!("/admin/board?{query}"), Some(&cookie))
                .await
        }
    };
    // Nothing named: every project and type shows, and none is ticked.
    let bare = get("").await?;
    assert!(
        !bare
            .body
            .contains("name=\"project\" value=\"alpha\" checked")
    );
    assert!(
        !bare
            .body
            .contains("name=\"project\" value=\"beta\" checked")
    );
    assert!(!bare.body.contains("name=\"type\" value=\"plans\" checked"));
    // Statuses are lit when shown: the open ones by default.
    assert!(
        bare.body
            .contains("name=\"status\" value=\"draft\" checked")
    );
    assert!(!bare.body.contains("name=\"status\" value=\"done\" checked"));
    let plans = get("type=plans").await?;
    assert!(plans.body.contains("name=\"type\" value=\"plans\" checked"));
    assert!(!plans.body.contains("name=\"type\" value=\"notes\" checked"));
    // Every project named is the same as none.
    let all = get("project=alpha,beta").await?;
    assert!(
        !all.body
            .contains("name=\"project\" value=\"alpha\" checked")
    );
    assert!(!all.body.contains("name=\"project\" value=\"beta\" checked"));
    server.stop().await
}

/// A document body with every kind of block the preview must flatten.
const PREVIEW_BODY: &str = "# Rich plan\n\nOpening <script>alert(1)</script> paragraph\nwrapped on two lines.\n\n- first item\n- second item\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n```plantuml\n@startuml\nA -> B\n@enduml\n```\n\n```rust\nfn main() {}\n```\n\n> [!note] A callout\n> Callout text.\n";

/// The Board fixture plus BE-3, a plan with every kind of block and
/// `attention`, BE-4, a long note, and AL-4 archived.
fn preview_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    board_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    store.create(
        &actor,
        NewDocument {
            project: "beta".into(),
            doc_type: Some("plans".into()),
            title: "Rich plan".into(),
            content: PREVIEW_BODY.into(),
            front_matter: front(serde_json::json!({"attention": "Approve me"})),
            ..NewDocument::default()
        },
    )?;
    store.create(
        &actor,
        NewDocument {
            project: "beta".into(),
            title: "Long note".into(),
            content: "word ".repeat(400),
            ..NewDocument::default()
        },
    )?;
    store.archive(&actor, "AL-4", "gone")?;
    Ok(())
}

#[tokio::test]
async fn the_board_preview_shows_facts_and_opening_text_without_drawing() -> TestResult<()> {
    let server = start_full(
        |config| config.admin.web_plantuml_url = "https://plantuml.example.net/plantuml".into(),
        preview_fixture,
    )
    .await?;
    let anonymous = server.get("/admin/board/preview/BE-3", None).await?;
    assert_eq!(anonymous.status, 303);
    let cookie = server.login().await?;
    let before = server.audit()?.len();
    let preview = server
        .get("/admin/board/preview/BE-3", Some(&cookie))
        .await?;
    assert_eq!(preview.status, 200, "{}", preview.body);
    let rows = server.audit()?;
    assert_eq!(
        rows[before..]
            .iter()
            .map(|(t, _, o)| (t.as_str(), o.as_str()))
            .collect::<Vec<_>>(),
        [("admin:documents.get", "ok")]
    );
    let home = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(
        preview.header("content-security-policy"),
        home.header("content-security-policy")
    );
    let body = &preview.body;
    assert!(!body.contains("<html"), "a fragment: {body}");
    for part in [
        "data-preview-id=\"BE-3\"",
        ">Rich plan<",
        ">BE-3<",
        ">beta<",
        ">plans<",
        ">draft<",
        ">r1<",
        ">laptop-key<",
        "Approve me",
        "<p>Opening &#60;script&#62;alert(1)&#60;/script&#62; paragraph wrapped on two lines.</p>",
        "<p>first item</p>",
        "<p>second item</p>",
        "<p>[code]</p>",
        "A callout Callout text.",
        "href=\"/admin/documents/BE-3\"",
    ] {
        assert!(body.contains(part), "{part}: {body}");
    }
    assert_eq!(body.matches("<p>[diagram]</p>").count(), 2, "{body}");
    assert!(!body.contains("<script"), "{body}");
    assert!(!body.contains("<img"), "nothing is drawn: {body}");
    assert!(
        !body.contains("plantuml.example.net"),
        "nothing is sent: {body}"
    );
    assert!(!body.contains("flowchart"), "no diagram source: {body}");
    let long = server
        .get("/admin/board/preview/BE-4", Some(&cookie))
        .await?;
    let section = long
        .body
        .split("<div class=\"board-preview-text\">")
        .nth(1)
        .and_then(|rest| rest.split("</div>").next())
        .unwrap_or_default();
    let text: usize = section
        .split("<p>")
        .skip(1)
        .filter_map(|p| p.split("</p>").next())
        .map(|p| p.chars().count())
        .sum();
    assert!(text > 0 && text <= 700, "{text}: {}", long.body);
    assert!(long.body.contains("…"), "a cut is shown: {}", long.body);
    // As on the document page: unknown is 404, archived 409 `archived`.
    for (id, status) in [("NOPE-1", 404), ("AL-4", 409)] {
        let refused = server
            .get(&format!("/admin/board/preview/{id}"), Some(&cookie))
            .await?;
        assert_eq!(refused.status, status, "{id}: {}", refused.body);
    }
    server.stop().await
}

/// An open Board stream: the reply's status and head, and what has been
/// read of its body so far.
struct EventStream {
    status: u16,
    head: String,
    stream: TcpStream,
    seen: String,
}

impl EventStream {
    /// Reads until `needle` appears after what earlier waits consumed, or
    /// `within` passes, or the stream ends. Whether it appeared.
    async fn wait_for(&mut self, needle: &str, within: std::time::Duration) -> TestResult<bool> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if let Some(at) = self.seen.find(needle) {
                self.seen.drain(..at + needle.len());
                return Ok(true);
            }
            let mut chunk = [0_u8; 4096];
            match tokio::time::timeout_at(deadline, self.stream.read(&mut chunk)).await {
                Err(_) | Ok(Ok(0)) => return Ok(false),
                Ok(Ok(n)) => self.seen.push_str(&String::from_utf8_lossy(&chunk[..n])),
                Ok(Err(error)) => return Err(error.into()),
            }
        }
    }

    /// Whether the server ends the stream within `within`: the last chunk
    /// of the reply (the connection may stay open for another request), or
    /// the connection closed.
    async fn ends_within(&mut self, within: std::time::Duration) -> TestResult<bool> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if self.seen.contains("\r\n0\r\n\r\n") || self.seen.starts_with("0\r\n\r\n") {
                return Ok(true);
            }
            let mut chunk = [0_u8; 4096];
            match tokio::time::timeout_at(deadline, self.stream.read(&mut chunk)).await {
                Err(_) => return Ok(false),
                Ok(Ok(0) | Err(_)) => return Ok(true),
                Ok(Ok(n)) => self.seen.push_str(&String::from_utf8_lossy(&chunk[..n])),
            }
        }
    }
}

impl Server {
    /// Opens `/admin/board/stream?<query>` with `cookie` and extra header
    /// lines, and reads the reply head.
    async fn open_stream(
        &self,
        query: &str,
        cookie: &str,
        headers: &str,
    ) -> TestResult<EventStream> {
        self.open_stream_at(&format!("/admin/board/stream?{query}"), cookie, headers)
            .await
    }

    /// Opens the event stream at `target` (a path and query) with `cookie`
    /// and extra header lines, and reads the reply head.
    async fn open_stream_at(
        &self,
        target: &str,
        cookie: &str,
        headers: &str,
    ) -> TestResult<EventStream> {
        let request = format!(
            "GET {target} HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n{headers}\r\n",
            self.host()
        );
        let mut stream = TcpStream::connect(self.addr).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut raw = Vec::new();
        let head_end = loop {
            let mut chunk = [0_u8; 4096];
            let n =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk))
                    .await??;
            if n == 0 {
                break raw.len();
            }
            raw.extend_from_slice(&chunk[..n]);
            if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
        };
        let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
        let seen =
            String::from_utf8_lossy(raw.get(head_end + 4..).unwrap_or_default()).into_owned();
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        Ok(EventStream {
            status,
            head,
            stream,
            seen,
        })
    }
}

/// The value of header `name` in a reply head.
fn head_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then_some(value.trim())
    })
}

/// The Board fixture, with AL-4 archived (for a restore by another process).
fn stream_fixture(store: &mut Store) -> TestResult<()> {
    board_fixture(store)?;
    store.archive(
        &joedocs::store::Actor::new("laptop-key", "claude-code"),
        "AL-4",
        "gone",
    )?;
    Ok(())
}

#[tokio::test]
async fn the_board_stream_needs_a_session_and_the_same_site() -> TestResult<()> {
    let server = start_full(|_| {}, stream_fixture).await?;
    let before = server.audit()?.len();
    let anonymous = server.get("/admin/board/stream", None).await?;
    assert_eq!(anonymous.status, 303, "{}", anonymous.body);
    let cookie = server.login().await?;
    let cross = server
        .send(
            "GET",
            "/admin/board/stream",
            &format!("Cookie: {cookie}\r\nSec-Fetch-Site: cross-site\r\n"),
            "",
        )
        .await?;
    assert_eq!(cross.status, 403, "{}", cross.body);
    let foreign = server
        .send(
            "GET",
            "/admin/board/stream",
            &format!("Cookie: {cookie}\r\nOrigin: https://evil.example\r\n"),
            "",
        )
        .await?;
    assert_eq!(foreign.status, 403, "{}", foreign.body);
    let outcomes: Vec<String> = server.audit()?[before..]
        .iter()
        .filter(|(t, _, _)| t == "admin:documents.board_stream")
        .map(|(_, _, o)| o.clone())
        .collect();
    assert_eq!(outcomes, ["no_session", "forbidden", "forbidden"]);
    server.stop().await
}

#[tokio::test]
async fn the_board_stream_signals_writes_from_this_server_and_other_processes() -> TestResult<()> {
    let server = start_full(|config| config.admin.board_refresh_ms = 500, stream_fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    let marker = data_values(&page.body, "marker").pop().ok_or("no marker")?;
    let same_site = "Sec-Fetch-Site: same-origin\r\n";
    let mut stream = server
        .open_stream(&format!("marker={marker}"), &cookie, same_site)
        .await?;
    assert_eq!(stream.status, 200, "{}", stream.head);
    assert_eq!(
        head_value(&stream.head, "content-type"),
        Some("text/event-stream")
    );
    assert_eq!(head_value(&stream.head, "x-accel-buffering"), Some("no"));
    assert_eq!(head_value(&stream.head, "cache-control"), Some("no-store"));
    let wait = std::time::Duration::from_millis(1500);
    assert!(stream.wait_for("retry: 2000", wait).await?);
    assert!(
        !stream
            .wait_for("data: ", std::time::Duration::from_millis(700))
            .await?,
        "nothing changed since the page: {}",
        stream.seen
    );
    // A write through the web interface (this process).
    let csrf = server.csrf(&cookie).await?;
    let archived = server
        .post_form(
            "/admin/documents/AL-1/archive",
            &cookie,
            Some(&csrf),
            &[("reason", "done")],
        )
        .await?;
    assert!(archived.status < 400, "{}", archived.body);
    assert!(
        stream.wait_for("id: 1\ndata: 1 ", wait).await?,
        "{}",
        stream.seen
    );
    // A write by another process: a local joedocs command.
    joedocs_cli(server.dir.path(), &["archive", "restore", "AL-4"])?;
    assert!(
        stream.wait_for("id: 2\ndata: 2 ", wait).await?,
        "{}",
        stream.seen
    );
    assert!(!stream.seen.contains("Draft plan"), "no document content");
    // A stream opened with an old marker hears at once.
    let mut stale = server
        .open_stream(&format!("marker={marker}"), &cookie, same_site)
        .await?;
    assert!(
        stale
            .wait_for("data: ", std::time::Duration::from_millis(500))
            .await?
    );
    let rows = server.audit()?;
    let streams = rows
        .iter()
        .filter(|(t, _, o)| t == "admin:documents.board_stream" && o == "ok")
        .count();
    assert_eq!(streams, 2);
    drop((stream, stale));
    server.stop().await
}

#[tokio::test]
async fn the_board_stream_ends_at_session_expiry_and_server_shutdown() -> TestResult<()> {
    let server = start_options(
        |_| {},
        |options| {
            if let Some(web) = &mut options.web {
                web.board.keep_alive = std::time::Duration::from_millis(200);
            }
        },
        stream_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let same_site = "Sec-Fetch-Site: same-origin\r\n";
    let mut stream = server.open_stream("", &cookie, same_site).await?;
    assert_eq!(stream.status, 200);
    assert!(
        stream
            .wait_for(": keep-alive", std::time::Duration::from_secs(2))
            .await?
    );
    // Past the idle limit, 24 hours by default: the stream's own checks
    // are not the session's use (JD-148 D-07), so it ends.
    server.clock.advance(25 * 3600);
    assert!(
        stream
            .wait_for("event: expired", std::time::Duration::from_secs(2))
            .await?,
        "{}",
        stream.seen
    );
    assert!(
        stream
            .ends_within(std::time::Duration::from_secs(2))
            .await?
    );
    let cookie = server.login().await?;
    let mut open = server.open_stream("", &cookie, same_site).await?;
    assert_eq!(open.status, 200);
    let started = std::time::Instant::now();
    server.stop().await?;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(open.ends_within(std::time::Duration::from_secs(1)).await?);
    Ok(())
}

#[tokio::test]
async fn a_document_stream_needs_a_session_the_same_site_and_a_live_document() -> TestResult<()> {
    let server = start_full(|_| {}, stream_fixture).await?;
    let before = server.audit()?.len();
    let path = "/admin/documents/AL-7/stream?revision=1";
    let anonymous = server.get(path, None).await?;
    assert_eq!(anonymous.status, 303, "{}", anonymous.body);
    let cookie = server.login().await?;
    let cross = server
        .send(
            "GET",
            path,
            &format!("Cookie: {cookie}\r\nSec-Fetch-Site: cross-site\r\n"),
            "",
        )
        .await?;
    assert_eq!(cross.status, 403, "{}", cross.body);
    let missing = server
        .open_stream_at("/admin/documents/AL-99/stream", &cookie, "")
        .await?;
    assert_eq!(missing.status, 404, "{}", missing.head);
    let archived = server
        .open_stream_at("/admin/documents/AL-4/stream", &cookie, "")
        .await?;
    assert_eq!(archived.status, 409, "{}", archived.head);
    let outcomes: Vec<String> = server.audit()?[before..]
        .iter()
        .filter(|(t, _, _)| t == "admin:documents.stream")
        .map(|(_, _, o)| o.clone())
        .collect();
    assert_eq!(
        outcomes,
        ["no_session", "forbidden", "not_found", "archived"]
    );
    drop((missing, archived));
    server.stop().await
}

#[tokio::test]
async fn a_document_stream_signals_only_that_documents_new_revisions() -> TestResult<()> {
    let server = start_full(|config| config.admin.board_refresh_ms = 500, stream_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let same_site = "Sec-Fetch-Site: same-origin\r\n";
    let wait = std::time::Duration::from_millis(1500);
    // AL-7 is at revision 1.
    let mut stream = server
        .open_stream_at(
            "/admin/documents/AL-7/stream?revision=1",
            &cookie,
            same_site,
        )
        .await?;
    assert_eq!(stream.status, 200, "{}", stream.head);
    assert_eq!(
        head_value(&stream.head, "content-type"),
        Some("text/event-stream")
    );
    assert_eq!(head_value(&stream.head, "x-accel-buffering"), Some("no"));
    assert!(stream.wait_for("retry: 2000", wait).await?);
    // A write to another document says nothing here.
    let other = server
        .post_form(
            "/admin/documents/AL-8/archive",
            &cookie,
            Some(&csrf),
            &[("reason", "done")],
        )
        .await?;
    assert!(other.status < 400, "{}", other.body);
    assert!(
        !stream.wait_for("event:", wait).await?,
        "another document's write: {}",
        stream.seen
    );
    // A write to this one: its new revision, and nothing else.
    let converted = server
        .post_form("/admin/documents/AL-7/convert", &cookie, Some(&csrf), &[])
        .await?;
    assert!(converted.status < 400, "{}", converted.body);
    assert!(
        stream.wait_for("event: revision\ndata: 2\n", wait).await?,
        "{}",
        stream.seen
    );
    assert!(!stream.seen.contains("Filler"), "no document content");
    // A page behind the document hears at once.
    let mut behind = server
        .open_stream_at(
            "/admin/documents/AL-7/stream?revision=1",
            &cookie,
            same_site,
        )
        .await?;
    assert!(
        behind
            .wait_for(
                "event: revision\ndata: 2\n",
                std::time::Duration::from_millis(500)
            )
            .await?,
        "{}",
        behind.seen
    );
    // The document archived: the stream says so and ends.
    let gone = server
        .post_form(
            "/admin/documents/AL-7/archive",
            &cookie,
            Some(&csrf),
            &[("reason", "done")],
        )
        .await?;
    assert!(gone.status < 400, "{}", gone.body);
    assert!(
        stream.wait_for("event: gone", wait).await?,
        "{}",
        stream.seen
    );
    assert!(stream.ends_within(wait).await?);
    let opened = server
        .audit()?
        .iter()
        .filter(|(t, _, o)| t == "admin:documents.stream" && o == "ok")
        .count();
    assert_eq!(opened, 2);
    drop((stream, behind));
    server.stop().await
}

#[tokio::test]
async fn the_board_refuses_more_than_32_open_streams() -> TestResult<()> {
    let server = start_full(|_| {}, stream_fixture).await?;
    let cookie = server.login().await?;
    let mut open = Vec::new();
    for _ in 0..32 {
        let stream = server.open_stream("", &cookie, "").await?;
        assert_eq!(stream.status, 200, "{}", stream.head);
        open.push(stream);
    }
    let refused = server.get("/admin/board/stream", Some(&cookie)).await?;
    assert_eq!(refused.status, 503, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("Too many open live pages; close one and reload"),
        "{}",
        refused.body
    );
    let rows = server.audit()?;
    assert_eq!(
        rows.last().map(|(t, _, o)| (t.as_str(), o.as_str())),
        Some(("admin:documents.board_stream", "busy"))
    );
    // Document streams share the same places.
    let document = server
        .open_stream_at("/admin/documents/AL-7/stream?revision=1", &cookie, "")
        .await?;
    assert_eq!(document.status, 503, "{}", document.head);
    assert_eq!(
        server
            .audit()?
            .last()
            .map(|(t, _, o)| (t.clone(), o.clone())),
        Some(("admin:documents.stream".to_owned(), "busy".to_owned()))
    );
    drop(document);
    drop(open.pop());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let again = server.open_stream("", &cookie, "").await?;
    assert_eq!(again.status, 200, "a closed stream frees its place");
    drop(again);
    drop(open);
    server.stop().await
}

#[tokio::test]
async fn the_latest_revision_of_a_document_is_live_and_an_older_one_is_not() -> TestResult<()> {
    let server = start_full(|_| {}, files_tree_fixture).await?;
    let cookie = server.login().await?;
    // The script, a cached asset served under its hash.
    let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let at = page
        .body
        .find("/document.js\"")
        .ok_or("document.js not linked")?;
    let start = page.body[..at]
        .rfind("/admin/assets/")
        .ok_or("no asset path")?;
    let path = &page.body[start..at + "/document.js".len()];
    assert!(page.body[..start].ends_with("<script src=\""), "{path}");
    let script = server.get(path, None).await?;
    assert_eq!(script.status, 200, "{path}");
    assert_eq!(
        script.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    // The latest revision, rendered, as source and as a file, carries the
    // stream and the revision it shows (the document's, for a file too).
    for (target, revision) in [
        ("/admin/documents/JD-1", 2),
        ("/admin/documents/JD-1?view=source", 2),
        ("/admin/documents/JD-3?file=sources/S-001-one", 5),
    ] {
        let page = server.get(target, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{target}");
        let live = tags(&page.body)
            .into_iter()
            .find(|t| t.get("data-doc-page").is_some())
            .ok_or("no page wrapper")?;
        let id = if target.contains("JD-3") {
            "JD-3"
        } else {
            "JD-1"
        };
        assert_eq!(
            live.get("data-live"),
            Some(format!("/admin/documents/{id}/stream").as_str()),
            "{target}"
        );
        assert_eq!(
            live.get("data-revision"),
            Some(revision.to_string().as_str()),
            "{target}"
        );
    }
    // An older revision stays as it was: no stream, no script.
    let old = server
        .get("/admin/documents/JD-1?version=1", Some(&cookie))
        .await?;
    assert_eq!(old.status, 200);
    assert!(old.body.contains("data-doc-page"));
    assert!(
        !old.body.contains("data-live"),
        "an old revision is not live"
    );
    assert!(!old.body.contains("document.js"));
    // Other pages do not load it.
    for other in ["/admin/", "/admin/board", "/admin/documents"] {
        let page = server.get(other, Some(&cookie)).await?;
        assert!(!page.body.contains("document.js"), "{other}");
    }
    server.stop().await
}

#[tokio::test]
async fn only_the_board_loads_its_script_which_is_a_cached_asset() -> TestResult<()> {
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let board = server.get("/admin/board", Some(&cookie)).await?;
    let at = board
        .body
        .find("/board.js\"")
        .ok_or("board.js not linked")?;
    let start = board.body[..at]
        .rfind("/admin/assets/")
        .ok_or("no asset path")?;
    let path = &board.body[start..at + "/board.js".len()];
    assert!(
        board.body[..start].ends_with("<script src=\""),
        "a script: {path}"
    );
    let script = server.get(path, None).await?;
    assert_eq!(script.status, 200, "{path}");
    assert!(
        script
            .header("content-type")
            .is_some_and(|t| t.starts_with("text/javascript"))
    );
    assert_eq!(
        script.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    for other in ["/admin/", "/admin/documents", "/admin/audit"] {
        let page = server.get(other, Some(&cookie)).await?;
        assert!(!page.body.contains("board.js"), "{other} does not load it");
    }
    let home = server.get("/admin/", Some(&cookie)).await?;
    assert!(!home.body.contains("filters.js"), "the overview does not");
    // The filter parts (JD-71) are their own cached script, loaded before
    // the Board's.
    let parts = board
        .body
        .find("/filters.js\"")
        .ok_or("filters.js not linked")?;
    assert!(parts < at, "filters.js before board.js");
    let start = board.body[..parts]
        .rfind("/admin/assets/")
        .ok_or("no asset path")?;
    let path = &board.body[start..parts + "/filters.js".len()];
    let script = server.get(path, None).await?;
    assert_eq!(script.status, 200, "{path}");
    assert!(
        script.body.contains("data-filter-form"),
        "the parts' script"
    );
    // The page carries what the script needs: settings, the status
    // indicator, Pause, both menus and the preview container.
    for part in [
        "data-refresh-ms=\"1000\"",
        "data-preview-ms=\"2000\"",
        "data-board-live",
        "data-board-pause",
        "data-board-actions",
        "data-board-menu",
        "data-board-actions-menu",
        "data-board-preview",
        "data-card-menu",
        "aria-label=\"Actions for AL-1\"",
    ] {
        assert!(board.body.contains(part), "{part}");
    }
    assert!(
        !board.body.contains(">Apply<"),
        "filters apply as they change"
    );
    server.stop().await
}

#[tokio::test]
async fn the_board_works_when_plans_is_not_a_type() -> TestResult<()> {
    let server = start_full(
        |config| {
            config.documents.types = vec!["notes".into()];
            config.documents.default_type = "notes".into();
        },
        |store| {
            store.add_project("alpha", "AL", Some("Alpha"))?;
            board_doc(
                store,
                ("alpha", "notes", "draft"),
                "Only note",
                serde_json::json!({}),
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    for path in ["/admin/board", "/admin/board?fragment=1"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_eq!(board_cards(&page.body), ["AL-1"], "{path}");
        assert!(!page.body.contains("data-building"), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn archive_chooses_projects_with_the_picker() -> TestResult<()> {
    // Search (JD-100 REQ-14) and Archive (REQ-16) take several projects:
    // the one-choice picker Archive had is gone.
    let server = start_full(|_| {}, board_fixture).await?;
    let cookie = server.login().await?;
    let path = "/admin/archive?project=beta";
    let page = server.get(path, Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{path}");
    let body = &page.body;
    assert!(body.contains("/filters.js\""), "loads the filter parts");
    let page_tags = tags(body);
    let form = page_tags
        .iter()
        .find(|t| t.name == "form" && t.get("data-filter-form").is_some())
        .ok_or("no filter form")?;
    assert!(form.get("hx-get").is_some(), "still refreshes its results");
    let picker = page_tags
        .iter()
        .find(|t| t.get("data-filter-picker").is_some())
        .ok_or("no picker")?;
    assert_eq!(picker.get("data-filter-picker"), Some("project"));
    assert!(
        picker.get("data-picker-single").is_none(),
        "several choices"
    );
    assert!(
        !page_tags
            .iter()
            .any(|t| t.name == "select" && t.get("name") == Some("project")),
        "no project select"
    );
    let boxes: Vec<&Tag> = page_tags
        .iter()
        .filter(|t| t.name == "input" && t.get("name") == Some("project"))
        .collect();
    assert!(boxes.iter().all(|r| r.get("type") == Some("checkbox")));
    let values: Vec<&str> = boxes.iter().filter_map(|r| r.get("value")).collect();
    assert_eq!(values, ["alpha", "beta"]);
    let checked: Vec<&str> = boxes
        .iter()
        .filter(|r| r.get("checked").is_some())
        .filter_map(|r| r.get("value"))
        .collect();
    assert_eq!(checked, ["beta"]);
    // Choosing a project still sends `project`; none chosen is every
    // project.
    let chosen = server
        .get("/admin/archive?project=alpha", Some(&cookie))
        .await?;
    assert_eq!(chosen.status, 200);
    let bare = server.get("/admin/archive", Some(&cookie)).await?;
    let none_checked = tags(&bare.body)
        .iter()
        .filter(|t| t.name == "input" && t.get("name") == Some("project"))
        .all(|t| t.get("checked").is_none());
    assert!(none_checked, "all projects");
    server.stop().await
}

#[tokio::test]
async fn audit_quick_filters_are_pills_and_its_negations_are_chips() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    let pills = |body: &str| -> Vec<(String, bool)> {
        tags(body)
            .into_iter()
            .filter(|t| t.name == "a" && t.get("class") == Some("pill"))
            .map(|t| {
                (
                    t.get("href").unwrap_or("").to_owned(),
                    t.get("aria-current") == Some("true"),
                )
            })
            .collect()
    };
    let current = |body: &str| -> Vec<String> {
        pills(body)
            .into_iter()
            .filter(|(_, on)| *on)
            .map(|(href, _)| href)
            .collect()
    };
    let all = server.get("/admin/audit", Some(&cookie)).await?;
    assert_eq!(all.status, 200);
    let hrefs: Vec<String> = pills(&all.body).into_iter().map(|(h, _)| h).collect();
    assert_eq!(hrefs.len(), 5, "{hrefs:?}");
    assert_eq!(hrefs[0], "/admin/audit");
    for quick in [
        "/admin/audit?tool=admin%3A*",
        "/admin/audit?outcome_not=ok",
        "/admin/audit?tool_not=admin%3Adocuments.board*",
    ] {
        assert!(hrefs.iter().any(|h| h == quick), "{quick} in {hrefs:?}");
    }
    assert_eq!(current(&all.body), ["/admin/audit"], "All is lit");
    assert!(
        !all.body.contains("class=\"fchip\""),
        "no chips without filters"
    );

    // Refusals: its pill is lit, and the hint is a chip whose removal
    // leads where the hint's "Show all" did.
    let refusals = server
        .get("/admin/audit?outcome_not=ok", Some(&cookie))
        .await?;
    assert_eq!(current(&refusals.body), ["/admin/audit?outcome_not=ok"]);
    assert!(!refusals.body.contains("Showing outcomes other than"));
    let removers: Vec<Tag> = tags(&refusals.body)
        .into_iter()
        .filter(|t| t.get("data-chip-remove").is_some())
        .collect();
    assert_eq!(removers.len(), 1);
    assert_eq!(removers[0].get("href"), Some("/admin/audit"));
    assert_eq!(
        removers[0].get("aria-label"),
        Some("Remove the filter: outcomes other than ok")
    );
    assert!(
        refusals
            .body
            .contains("<span class=\"fchip-facet\">Outcome:</span>")
    );
    // The form still carries the value, so the results keep it.
    assert!(
        refusals
            .body
            .contains("type=\"hidden\" name=\"outcome_not\" value=\"ok\"")
    );

    // Two chips: each removal drops its own parameter only.
    let both = server
        .get(
            "/admin/audit?key=ci-bot&outcome_not=ok&tool_not=admin%3Adocuments.board*&limit=20",
            Some(&cookie),
        )
        .await?;
    assert_eq!(both.status, 200);
    assert_eq!(
        current(&both.body),
        Vec::<String>::new(),
        "no preset matches"
    );
    let removers: Vec<String> = tags(&both.body)
        .into_iter()
        .filter(|t| t.get("data-chip-remove").is_some())
        .filter_map(|t| t.get("href").map(|h| h.replace("&#38;", "&")))
        .collect();
    assert_eq!(
        removers,
        [
            "/admin/audit?key=ci-bot&tool_not=admin%3Adocuments.board*&limit=20",
            "/admin/audit?key=ci-bot&outcome_not=ok&limit=20",
        ]
    );
    for href in &removers {
        let page = server.get(href, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{href}");
    }
    server.stop().await
}

/// Two projects, four documents of several types and statuses.
fn documents_filter_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    let actor = Actor::new("laptop-key", "claude-code");
    store.add_project("alpha", "AL", Some("Alpha"))?;
    store.add_project("beta", "BE", None)?;
    for (project, doc_type, status, title) in [
        ("alpha", "plans", "draft", "Alpha plan"),
        ("alpha", "notes", "approved", "Alpha note"),
        ("beta", "plans", "review", "Beta plan"),
        ("beta", "ideas", "draft", "Beta idea"),
    ] {
        store.create(
            &actor,
            NewDocument {
                project: project.into(),
                doc_type: Some(doc_type.into()),
                status: Some(status.into()),
                title: title.into(),
                content: "x\n".into(),
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// The document IDs a Documents page lists, in order.
fn listed_ids(body: &str) -> Vec<String> {
    tags(body)
        .into_iter()
        .filter(|t| t.name == "a")
        .filter_map(|t| t.get("href").map(str::to_owned))
        .filter_map(|href| href.strip_prefix("/admin/documents/").map(str::to_owned))
        // The create and upload pages, beside the title, are no documents.
        .filter(|id| !id.contains('/') && !id.contains('?') && id != "new" && id != "upload")
        .fold(Vec::new(), |mut ids, id| {
            if ids.last() != Some(&id) {
                ids.push(id);
            }
            ids
        })
}

/// The Documents page's filter bar, panel and View menu, on a page of the
/// two projects of `documents_filter_fixture` (JD-81).
fn documents_bar_markup(body: &str) -> TestResult<()> {
    let page_tags = tags(body);
    let form = page_tags
        .iter()
        .find(|t| t.get("id") == Some("documents-filters"))
        .ok_or("no form")?;
    for attribute in ["data-filter-form", "data-filter-address", "hx-get"] {
        assert!(form.get(attribute).is_some(), "{attribute}");
    }
    for part in [
        "data-filter-toggle",
        "data-filter-count",
        "data-filter-chips",
        "data-filter-clear",
        "data-view-menu",
        "data-filter-panel",
    ] {
        assert!(page_tags.iter().any(|t| t.get(part).is_some()), "{part}");
    }
    let picker = page_tags
        .iter()
        .find(|t| t.get("data-filter-picker") == Some("project"))
        .ok_or("no project picker")?;
    assert!(
        picker.get("data-picker-single").is_none(),
        "several projects"
    );
    let values = |name: &str| -> Vec<String> {
        page_tags
            .iter()
            .filter(|t| t.name == "input" && t.get("name") == Some(name))
            .filter(|t| t.get("type") == Some("checkbox"))
            .filter_map(|t| t.get("value").map(str::to_owned))
            .collect()
    };
    assert_eq!(values("project"), ["alpha", "beta"]);
    assert!(values("type").contains(&"plans".to_owned()));
    assert!(values("status").contains(&"draft".to_owned()));
    assert!(
        page_tags
            .iter()
            .filter(|t| t.get("data-filter-pills").is_some())
            .count()
            >= 2,
        "types and statuses are pills"
    );
    let sorts: Vec<&str> = page_tags
        .iter()
        .skip_while(|t| !(t.name == "select" && t.get("name") == Some("sort")))
        .take_while(|t| t.name != "fieldset")
        .filter(|t| t.name == "option")
        .filter_map(|t| t.get("value"))
        .collect();
    assert_eq!(
        sorts,
        ["updated", "id", "title", "type", "status", "revision"]
    );
    assert!(body.contains("name=\"dir\" value=\"desc\" checked"));
    assert!(body.contains(">Project</th>"), "a Project column");
    Ok(())
}

#[tokio::test]
async fn documents_have_the_boards_filters_bar_and_view_menu() -> TestResult<()> {
    let server = start_full(|_| {}, documents_filter_fixture).await?;
    let cookie = server.login().await?;
    let get = |query: &str| {
        let path = format!("/admin/documents{query}");
        let server = &server;
        let cookie = &cookie;
        async move { server.get(&path, Some(cookie)).await }
    };

    // The bare page: every project, the bar, the panel and the View menu.
    let bare = get("").await?;
    assert_eq!(bare.status, 200, "{}", bare.body);
    let mut ids = listed_ids(&bare.body);
    ids.sort();
    assert_eq!(ids, ["AL-1", "AL-2", "BE-1", "BE-2"]);
    documents_bar_markup(&bare.body)?;

    // Several values, as comma lists or repeated keys.
    for query in [
        "?project=alpha,beta&type=plans,ideas&status=draft,review",
        "?project=alpha&project=beta&type=plans&type=ideas&status=draft&status=review",
    ] {
        let page = get(query).await?;
        assert_eq!(page.status, 200, "{query}");
        let mut ids = listed_ids(&page.body);
        ids.sort();
        assert_eq!(ids, ["AL-1", "BE-1", "BE-2"], "{query}");
        assert!(
            page.body.contains("data-filter-count>2<"),
            "{query}: two filters in force"
        );
    }

    // A 0.5.6 address keeps its meaning, with the View menu showing its order.
    let old = get("?project=alpha&type=plans&sort=title&dir=desc").await?;
    assert_eq!(listed_ids(&old.body), ["AL-1"]);
    assert!(
        !old.body.contains(">Project</th>"),
        "one project: no Project column"
    );
    assert!(old.body.contains("<code>AL</code>"), "the project line");
    assert!(old.body.contains("<option value=\"title\" selected"));
    assert!(old.body.contains("name=\"dir\" value=\"desc\" checked"));
    // Headers and paging keep the filters, in the comma form.
    let paged = get("?project=alpha,beta&type=plans,ideas&limit=1&filters=closed").await?;
    assert!(
        paged.body.contains(
            "href=\"/admin/documents?type=plans,ideas&#38;filters=closed&#38;start=2&#38;limit=1\""
        ),
        "{}",
        paged.body
    );
    let panel = tags(&paged.body)
        .into_iter()
        .find(|t| t.get("data-filter-panel").is_some())
        .ok_or("no panel")?;
    assert!(
        panel.get("hidden").is_some(),
        "filters=closed shuts the panel"
    );

    // Unknown values are refused, with a way back.
    for (query, named) in [
        ("?project=nope", "nope"),
        ("?type=plans,memo", "memo"),
        ("?status=open", "open"),
        ("?sort=sideways", "sideways"),
        ("?dir=up", "up"),
    ] {
        let refused = get(query).await?;
        assert_eq!(refused.status, 400, "{query}");
        assert!(refused.body.contains(named), "{query}: {}", refused.body);
    }
    let refused = get("?project=nope").await?;
    assert!(
        refused.body.contains("Reset the Documents view"),
        "{}",
        refused.body
    );
    server.stop().await
}

// --- Stars (JD-84 STEP-08) ---------------------------------------------------

/// The web fixture's documents, and users `alice` and `bob`; returns their
/// one-time passwords.
async fn start_with_two_users() -> TestResult<(Server, String, String)> {
    start_with_two_users_on(fixture).await
}

/// As [`start_with_two_users`], on a store `fill` sets up.
async fn start_with_two_users_on(
    fill: fn(&mut Store) -> TestResult<()>,
) -> TestResult<(Server, String, String)> {
    start_with_two_users_configured(|_| {}, fill).await
}

/// [`start_with_two_users_on`] with `edit` applied to the configuration.
async fn start_with_two_users_configured(
    edit: impl FnOnce(&mut Config),
    fill: fn(&mut Store) -> TestResult<()>,
) -> TestResult<(Server, String, String)> {
    start_with_users_named(["alice", "bob"], edit, fill).await
}

/// [`start_with_two_users_configured`], with users of these `names`.
async fn start_with_users_named(
    names: [&'static str; 2],
    edit: impl FnOnce(&mut Config),
    fill: fn(&mut Store) -> TestResult<()>,
) -> TestResult<(Server, String, String)> {
    let initial = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(edit, move |store| {
        fill(store)?;
        for name in names {
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            store.create_user(name, &hash, &joedocs::auth::OsRandom)?;
            if let Ok(mut slot) = keep.lock() {
                slot.push(password.expose_secret().to_owned());
            }
        }
        Ok(())
    })
    .await?;
    let passwords = initial.lock().map(|p| p.clone()).unwrap_or_default();
    let [alice, bob]: [String; 2] = passwords.try_into().map_err(|_| "two passwords")?;
    Ok((server, alice, bob))
}

/// Whether `page` shows the star toggle, and pressed.
fn star_state(page: &Reply) -> Option<bool> {
    let at = page.body.find("class=\"star-toggle\"")?;
    let rest = &page.body[at..];
    Some(rest.split('>').next()?.contains("aria-pressed=\"true\""))
}

#[tokio::test]
async fn a_user_stars_a_document_privately() -> TestResult<()> {
    let (server, alice_initial, bob_initial) = start_with_two_users().await?;
    let (alice, alice_csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(star_state(&page), Some(false), "{}", page.body);
    assert!(page.body.contains("aria-label=\"Star this document\""));
    let audited = server.audit()?.len();

    // Without the CSRF token: refused.
    let refused = server
        .post_form(
            "/admin/documents/JD-1/star",
            &alice,
            None,
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let starred = server
        .post_form(
            "/admin/documents/JD-1/star",
            &alice,
            Some(&alice_csrf),
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(starred.status, 303, "{}", starred.body);
    assert_eq!(starred.header("location"), Some("/admin/documents/JD-1"));
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(star_state(&page), Some(true), "{}", page.body);
    assert!(page.body.contains("aria-label=\"Unstar this document\""));
    // A star that is set is never in the audit log; a refused one is
    // (JD-84 D-A01). The page views around them are, as a control.
    let rows = server.audit()?;
    let written = &rows[audited..];
    let stars: Vec<&str> = written
        .iter()
        .filter(|(tool, _, _)| tool == "admin:web.star")
        .map(|(_, _, outcome)| outcome.as_str())
        .collect();
    assert_eq!(stars, ["forbidden"], "{written:?}");
    assert!(
        written
            .iter()
            .any(|(tool, _, outcome)| tool == "admin:documents.get" && outcome == "ok"),
        "{written:?}"
    );
    // Nor in the document: its front matter and history are unchanged.
    let source = server
        .get("/admin/documents/JD-1?view=source", Some(&alice))
        .await?;
    let text = source
        .body
        .split("<pre class=\"source\"><code>")
        .nth(1)
        .and_then(|rest| rest.split("</code></pre>").next())
        .ok_or("no source")?;
    assert!(!text.contains("starred"), "{text}");

    // htmx gets the toggle back, not a redirect.
    let unstar = server
        .send(
            "POST",
            "/admin/documents/JD-1/star",
            &format!(
                "Cookie: {alice}\r\nOrigin: {}\r\nSec-Fetch-Site: same-origin\r\nHX-Request: true\r\ncontent-type: application/x-www-form-urlencoded\r\n",
                server.origin()
            ),
            &form(&[("starred", "0"), ("csrf", &alice_csrf)]),
        )
        .await?;
    assert_eq!(unstar.status, 200, "{}", unstar.body);
    assert!(
        unstar.body.starts_with("<form class=\"star-form\""),
        "{}",
        unstar.body
    );
    assert_eq!(star_state(&unstar), Some(false), "{}", unstar.body);
    server
        .post_form(
            "/admin/documents/JD-1/star",
            &alice,
            Some(&alice_csrf),
            &[("starred", "1")],
        )
        .await?;

    // Bob does not see Alice's star.
    let (bob, _, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let page = server.get("/admin/documents/JD-1", Some(&bob)).await?;
    assert_eq!(star_state(&page), Some(false), "{}", page.body);

    // An unknown document is refused.
    let missing = server
        .post_form(
            "/admin/documents/JD-99/star",
            &alice,
            Some(&alice_csrf),
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(missing.status, 404, "{}", missing.body);
    // The unstar and the second star wrote nothing either; the unknown
    // document's refusal did.
    let rows = server.audit()?;
    let stars: Vec<&str> = rows[audited..]
        .iter()
        .filter(|(tool, _, _)| tool == "admin:web.star")
        .map(|(_, _, outcome)| outcome.as_str())
        .collect();
    assert_eq!(stars, ["forbidden", "not_found"], "{rows:?}");
    server.stop().await
}

#[tokio::test]
async fn a_star_without_htmx_returns_to_the_file_shown() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users().await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // The toggle on a file's page carries the file (JD-84 amendment 01,
    // D-A04); the main file's does not.
    let page = server
        .get("/admin/documents/JD-3?file=items%2Fone", Some(&alice))
        .await?;
    assert!(
        page.body
            .contains("<input type=\"hidden\" name=\"file\" value=\"items/one\">"),
        "{}",
        page.body
    );
    let main = server.get("/admin/documents/JD-3", Some(&alice)).await?;
    assert!(!main.body.contains("name=\"file\""), "{}", main.body);

    let starred = server
        .post_form(
            "/admin/documents/JD-3/star",
            &alice,
            Some(&csrf),
            &[("starred", "1"), ("file", "items/one")],
        )
        .await?;
    assert_eq!(starred.status, 303, "{}", starred.body);
    assert_eq!(
        starred.header("location"),
        Some("/admin/documents/JD-3?file=items%2Fone")
    );
    for file in [None, Some("")] {
        let mut fields = vec![("starred", "0")];
        if let Some(file) = file {
            fields.push(("file", file));
        }
        let unstarred = server
            .post_form("/admin/documents/JD-3/star", &alice, Some(&csrf), &fields)
            .await?;
        assert_eq!(unstarred.status, 303, "{}", unstarred.body);
        assert_eq!(unstarred.header("location"), Some("/admin/documents/JD-3"));
    }
    // A file name never leaves the document's own address.
    let odd = server
        .post_form(
            "/admin/documents/JD-3/star",
            &alice,
            Some(&csrf),
            &[("starred", "1"), ("file", "//elsewhere.example/x?y=1&z")],
        )
        .await?;
    assert_eq!(
        odd.header("location"),
        Some("/admin/documents/JD-3?file=%2F%2Felsewhere.example%2Fx%3Fy%3D1%26z")
    );
    server.stop().await
}

#[tokio::test]
async fn unstarring_on_the_overview_returns_to_it() -> TestResult<()> {
    // JD-156 REQ-01: six starred, so five rows and "View more…".
    let (server, alice_initial, _) = start_with_two_users_on(|store| lit_fixture(store, 6)).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for n in 5..11 {
        let starred = server
            .post_form(
                &format!("/admin/documents/JD-{n}/star"),
                &alice,
                Some(&csrf),
                &[("starred", "1")],
            )
            .await?;
        assert_eq!(starred.status, 303, "{}", starred.body);
    }
    let page = server.get("/admin/", Some(&alice)).await?;
    let before = panel_ids(&page.body, "ov-starred");
    assert_eq!(before.len(), 5, "{}", page.body);
    let panel = segment(
        &page.body,
        "aria-labelledby=\"starred-heading\"",
        "</section>",
    );
    assert!(panel.contains("View more"), "{panel}");
    // Each row ends with a button that opens its own question, whose form
    // unstars the document and comes back here.
    for id in &before {
        for part in [
            format!(
                "popovertarget=\"unstar-{id}\" aria-haspopup=\"dialog\" aria-label=\"Unstar {id}\""
            ),
            format!(
                "<div class=\"confirm-pop\" id=\"unstar-{id}\" popover role=\"dialog\" aria-labelledby=\"unstar-{id}-title\" data-confirm-pop>"
            ),
            format!(
                "<form method=\"post\" action=\"/admin/documents/{id}/star\" hx-post=\"/admin/documents/{id}/star?set=all\" hx-target=\"closest .ov-pair\" hx-swap=\"outerHTML\">"
            ),
            format!("<p id=\"unstar-{id}-title\">Unstar {id}?</p>"),
        ] {
            assert!(panel.contains(&part), "{part}: {panel}");
        }
    }
    assert_eq!(
        panel
            .matches("<input type=\"hidden\" name=\"back\" value=\"overview\">")
            .count(),
        5,
        "{panel}"
    );
    assert_eq!(
        panel
            .matches("<button type=\"submit\" autofocus>Unstar</button>")
            .count(),
        5,
        "{panel}"
    );
    // The footer spans the new column too.
    assert!(panel.contains("<tfoot><tr><td colspan=\"5\">"), "{panel}");

    let unstarred = server
        .post_form(
            &format!("/admin/documents/{}/star", before[0]),
            &alice,
            Some(&csrf),
            &[("starred", "0"), ("back", "overview")],
        )
        .await?;
    assert_eq!(unstarred.status, 303, "{}", unstarred.body);
    assert_eq!(unstarred.header("location"), Some("/admin/"));
    // The next starred document moves up, and nothing more is left.
    let page = server.get("/admin/", Some(&alice)).await?;
    let after = panel_ids(&page.body, "ov-starred");
    assert_eq!(after.len(), 5, "{}", page.body);
    assert_eq!(after[..4], before[1..], "{}", page.body);
    assert!(!before.contains(&after[4]), "{before:?} {after:?}");
    assert!(
        !page.body.contains("/admin/documents?starred=1\">View more"),
        "{}",
        page.body
    );
    server.stop().await
}

/// An unstar of `id` as the Overview's form sends it through htmx, from a
/// page shown under the set `set` names.
async fn unstar_in_place(
    server: &Server,
    (cookie, csrf): (&str, &str),
    id: &str,
    set: Option<&str>,
) -> TestResult<Reply> {
    let set = set.map(|set| format!("?set={set}")).unwrap_or_default();
    server
        .send(
            "POST",
            &format!("/admin/documents/{id}/star{set}"),
            &format!(
                "Cookie: {cookie}\r\nOrigin: {}\r\nSec-Fetch-Site: same-origin\r\nHX-Request: true\r\ncontent-type: application/x-www-form-urlencoded\r\n",
                server.origin()
            ),
            &form(&[("starred", "0"), ("back", "overview"), ("csrf", csrf)]),
        )
        .await
}

#[tokio::test]
async fn an_htmx_unstar_on_the_overview_gets_only_the_two_panels() -> TestResult<()> {
    // JD-156 AMD01-REQ-06.
    let (server, alice_initial, _) = start_with_two_users_on(|store| lit_fixture(store, 6)).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for n in 5..11 {
        server
            .post_form(
                &format!("/admin/documents/JD-{n}/star"),
                &alice,
                Some(&csrf),
                &[("starred", "1")],
            )
            .await?;
    }
    server.get("/admin/documents/JD-5", Some(&alice)).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    let before = panel_ids(&page.body, "ov-starred");
    let reply = unstar_in_place(&server, (&alice, &csrf), &before[0], Some("all")).await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.starts_with("<div class=\"ov-pair\">"),
        "{}",
        reply.body
    );
    assert!(!reply.body.contains("<h1"), "{}", reply.body);
    let after = panel_ids(&reply.body, "ov-starred");
    assert_eq!(after.len(), 5, "{}", reply.body);
    assert_eq!(after[..4], before[1..], "{}", reply.body);
    assert_eq!(panel_ids(&reply.body, "ov-viewed"), ["JD-5"]);
    // The page shows exactly these panels from now on.
    let page = server.get("/admin/", Some(&alice)).await?;
    assert!(page.body.contains(reply.body.trim_end()), "{}", page.body);

    // A refused unstar removes nothing.
    let refused = unstar_in_place(&server, (&alice, &csrf), "JD-99", Some("all")).await?;
    assert_eq!(refused.status, 404, "{}", refused.body);
    let page = server.get("/admin/", Some(&alice)).await?;
    assert_eq!(panel_ids(&page.body, "ov-starred"), after);

    // The last star takes its panel with it.
    let mut last = reply;
    for id in &after {
        last = unstar_in_place(&server, (&alice, &csrf), id, Some("all")).await?;
    }
    assert!(!last.body.contains("ov-starred"), "{}", last.body);
    assert_eq!(panel_ids(&last.body, "ov-viewed"), ["JD-5"]);
    server.stop().await
}

/// Every star of the overview fixture, whatever the set: the Overview's
/// Starred panel under All Projects.
async fn stars_under_all(server: &Server, cookie: &str, csrf: &str) -> TestResult<Vec<String>> {
    let to = server
        .post_form(
            "/admin/account/project-set",
            cookie,
            Some(csrf),
            &[("set", "all"), ("back", "/admin/")],
        )
        .await?;
    if to.status != 303 {
        return Err(format!("{}: {}", to.status, to.body).into());
    }
    let page = server.get("/admin/", Some(cookie)).await?;
    Ok(panel_ids(&page.body, "ov-starred"))
}

#[tokio::test]
async fn an_unstar_gets_the_reload_notice_when_the_set_changed() -> TestResult<()> {
    // JD-156 AMD02-REQ-01: nothing of either set, and the star stays.
    let (server, initial) = start_overview_leak().await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let user = (cookie.as_str(), csrf.as_str());
    let page = server.get("/admin/", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    let sent = format!("hx-post=\"/admin/documents/AAI-2/star?set={token}\"");
    assert!(page.body.contains(&sent), "{sent}: {}", page.body);

    let notice = |what: &str, reply: &Reply| {
        assert_eq!(reply.status, 200, "{what}: {}", reply.body);
        assert!(
            reply.body.contains("data-set-changed"),
            "{what}: {}",
            reply.body
        );
        for word in [IN_TITLE, OUT_TITLE, "AAI-", "ZZO-", "ov-pair"] {
            assert!(!reply.body.contains(word), "{what}, {word}: {}", reply.body);
        }
    };
    // A page from before the pages sent their set.
    let bare = unstar_in_place(&server, user, "AAI-2", None).await?;
    notice("no set", &bare);
    // Another set is active now.
    assert_eq!(
        stars_under_all(&server, &cookie, &csrf).await?,
        ["AAI-2", "ZZO-2"]
    );
    let switched = unstar_in_place(&server, user, "AAI-2", Some(&token)).await?;
    notice("another set", &switched);
    assert_eq!(
        stars_under_all(&server, &cookie, &csrf).await?,
        ["AAI-2", "ZZO-2"]
    );
    // The same set, with another project in it.
    let id = token.split('.').next().ok_or("no set")?;
    let back = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", id), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(back.status, 303, "{}", back.body);
    let edited = server
        .post_form(
            &format!("/admin/account/sets/{id}"),
            &cookie,
            Some(&csrf),
            &[
                ("name", "Both"),
                ("project", IN_NAME),
                ("project", OUT_NAME),
            ],
        )
        .await?;
    assert_eq!(edited.status, 303, "{}", edited.body);
    let other_projects = unstar_in_place(&server, user, "AAI-2", Some(&token)).await?;
    notice("other projects", &other_projects);

    // After a reload it works, twice in a row: each reply carries the set.
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(panel_ids(&page.body, "ov-starred"), ["AAI-2", "ZZO-2"]);
    let token = page_set(&page.body)?;
    let first = unstar_in_place(&server, user, "AAI-2", Some(&token)).await?;
    assert_eq!(panel_ids(&first.body, "ov-starred"), ["ZZO-2"]);
    let sent = format!("hx-post=\"/admin/documents/ZZO-2/star?set={token}\"");
    assert!(first.body.contains(&sent), "{sent}: {}", first.body);
    let second = unstar_in_place(&server, user, "ZZO-2", Some(&token)).await?;
    assert!(second.body.contains("ov-viewed"), "{}", second.body);
    assert!(!second.body.contains("ov-starred"), "{}", second.body);
    server.stop().await
}

#[tokio::test]
async fn an_unstar_with_nothing_viewed_leaves_an_empty_hidden_pair() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users().await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    server
        .post_form(
            "/admin/documents/JD-1/star",
            &alice,
            Some(&csrf),
            &[("starred", "1")],
        )
        .await?;
    let reply = unstar_in_place(&server, (&alice, &csrf), "JD-1", Some("all")).await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.starts_with("<div class=\"ov-pair\" hidden>"),
        "{}",
        reply.body
    );
    assert!(!reply.body.contains("<section"), "{}", reply.body);
    let page = server.get("/admin/", Some(&alice)).await?;
    assert!(!page.body.contains("ov-pair"), "{}", page.body);
    server.stop().await
}

#[tokio::test]
async fn a_star_returns_only_to_the_overview_or_the_document() -> TestResult<()> {
    // JD-156 D-16: the return field has one value, so it can never send
    // the browser anywhere else.
    let (server, alice_initial, _) = start_with_two_users().await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for back in ["", "Overview", "/admin/", "//elsewhere.example/", "board"] {
        let reply = server
            .post_form(
                "/admin/documents/JD-1/star",
                &alice,
                Some(&csrf),
                &[("starred", "0"), ("back", back)],
            )
            .await?;
        assert_eq!(reply.status, 303, "{back}: {}", reply.body);
        assert_eq!(
            reply.header("location"),
            Some("/admin/documents/JD-1"),
            "{back}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn bad_starred_addresses_are_refused_on_every_library() -> TestResult<()> {
    // An empty library, then the populated one: the same refusals
    // (JD-84 amendment 01, D-A03).
    let (empty, alice_initial, _) = start_with_two_users_on(|_| Ok(())).await?;
    let (alice, _, _) = signed_in_as(&empty, "alice", &alice_initial).await?;
    let token = empty.login().await?;
    for (address, cookie) in [
        ("/admin/documents?starred=1", &token),
        ("/admin/documents?starred=", &token),
        ("/admin/documents?starred=2", &alice),
        ("/admin/documents?starred=", &alice),
        // The Board's the same (JD-88 REQ-06).
        ("/admin/board?starred=1", &token),
        ("/admin/board?starred=", &token),
        ("/admin/board?starred=2", &alice),
        ("/admin/board?starred=", &alice),
    ] {
        let reply = empty.get(address, Some(cookie)).await?;
        assert_eq!(reply.status, 400, "{address}: {}", reply.body);
    }
    let fine = empty
        .get("/admin/documents?starred=1", Some(&alice))
        .await?;
    assert_eq!(fine.status, 200, "{}", fine.body);
    empty.stop().await?;

    let (server, alice_initial, _) = start_with_two_users().await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let token = server.login().await?;
    for cookie in [&alice, &token] {
        let reply = server
            .get("/admin/documents?starred=", Some(cookie))
            .await?;
        assert_eq!(reply.status, 400, "{}", reply.body);
        // Other keys still read an empty value as no filter.
        let reply = server
            .get("/admin/documents?project=&sort=", Some(cookie))
            .await?;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    let fine = server
        .get("/admin/documents?starred=1", Some(&alice))
        .await?;
    assert_eq!(fine.status, 200, "{}", fine.body);
    // The Documents menu link says whether the session has stars, so the
    // script restores a remembered "Only starred" only where it is allowed.
    let board = server.get("/admin/board", Some(&alice)).await?;
    assert!(
        board
            .body
            .contains("href=\"/admin/documents\" data-remember=\"documents\" data-stars>"),
        "{}",
        board.body
    );
    let board = server.get("/admin/board", Some(&token)).await?;
    assert!(
        board
            .body
            .contains("href=\"/admin/documents\" data-remember=\"documents\">"),
        "{}",
        board.body
    );
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_session_cannot_star() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(star_state(&page), None, "no toggle: {}", page.body);
    let csrf = server.csrf(&cookie).await?;
    let refused = server
        .post_form(
            "/admin/documents/JD-1/star",
            &cookie,
            Some(&csrf),
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(
        refused.body.contains("needs a signed-in user"),
        "{}",
        refused.body
    );
    server.stop().await
}

/// JD-84 REQ-12: `starred=1` lists the user's starred documents, with the
/// switch, its chip and a ★ on starred rows; for an admin token's session
/// the switch is not there and the key is refused.
#[tokio::test]
async fn the_documents_page_filters_to_the_users_stars() -> TestResult<()> {
    let (server, alice_initial, bob_initial) = start_with_two_users().await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for id in ["JD-1", "JD-3"] {
        let starred = server
            .post_form(
                &format!("/admin/documents/{id}/star"),
                &alice,
                Some(&csrf),
                &[("starred", "1")],
            )
            .await?;
        assert_eq!(starred.status, 303, "{}", starred.body);
    }
    let all = server.get("/admin/documents", Some(&alice)).await?;
    assert_eq!(all.status, 200, "{}", all.body);
    assert!(
        all.body.contains(
            "<input type=\"checkbox\" role=\"switch\" name=\"starred\" value=\"1\" id=\"df-starred\">"
        ),
        "{}",
        all.body
    );
    assert_eq!(
        all.body.matches("class=\"star-mark\"").count(),
        2,
        "{}",
        all.body
    );
    assert!(
        all.body
            .contains("<span class=\"visually-hidden\">Starred</span>")
    );

    let starred = server
        .get("/admin/documents?starred=1", Some(&alice))
        .await?;
    assert_eq!(starred.status, 200, "{}", starred.body);
    assert_eq!(
        listed_ids(&starred.body),
        ["JD-3", "JD-1"],
        "{}",
        starred.body
    );
    assert!(
        starred.body.contains("id=\"df-starred\" checked"),
        "{}",
        starred.body
    );
    // With other filters, and paged: the address keeps `starred=1`.
    let paged = server
        .get("/admin/documents?starred=1&limit=1", Some(&alice))
        .await?;
    assert_eq!(listed_ids(&paged.body).len(), 1);
    assert!(
        paged
            .body
            .contains("href=\"/admin/documents?starred=1&#38;start=2&#38;limit=1&#38;set=all\""),
        "{}",
        paged.body
    );
    // One row a page: a ★ on exactly the starred document's own page, read
    // from that page's rows only.
    let mut start = 1;
    let mut seen = 0;
    loop {
        let page = server
            .get(
                &format!("/admin/documents?start={start}&limit=1"),
                Some(&alice),
            )
            .await?;
        let ids = listed_ids(&page.body);
        let Some(id) = ids.first() else { break };
        let marked = page.body.matches("class=\"star-mark\"").count();
        assert_eq!(marked, usize::from(id == "JD-1" || id == "JD-3"), "{id}");
        seen += 1;
        start += 1;
    }
    assert!(seen >= 3, "{seen} pages");
    let refused = server
        .get("/admin/documents?starred=2", Some(&alice))
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);

    // Bob starred nothing.
    let (bob, _, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let none = server.get("/admin/documents?starred=1", Some(&bob)).await?;
    assert_eq!(
        listed_ids(&none.body),
        Vec::<String>::new(),
        "{}",
        none.body
    );

    // An admin token's session: no switch, and the key is unknown.
    let token = server.login().await?;
    let page = server.get("/admin/documents", Some(&token)).await?;
    assert!(!page.body.contains("df-starred"), "{}", page.body);
    let refused = server
        .get("/admin/documents?starred=1", Some(&token))
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

/// The part of `body` from `start` to the next `end`, or "" when `start`
/// is missing.
fn segment<'a>(body: &'a str, start: &str, end: &str) -> &'a str {
    body.find(start).map_or("", |at| {
        let rest = &body[at..];
        &rest[..rest.find(end).unwrap_or(rest.len())]
    })
}

/// [`converted_fixture`] with comments: two live on JD-3, one on JD-2, and
/// JD-1's only one removed; JD-3 asks for attention and JD-1 links to
/// JD-2 and JD-3 (JD-138 STEP-05).
fn comments_mark_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment};
    converted_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
    for (id, content) in [
        ("JD-3", "First."),
        ("JD-3", "Second."),
        ("JD-2", "Only one."),
        ("JD-1", "Removed next."),
    ] {
        store.add_comment(
            &actor,
            &NewComment {
                document_id: id,
                content,
                reply_to: None,
            },
        )?;
    }
    store.remove_comment(&Actor::new("ops", "joedocs-cli"), "JD-1-1", "off topic")?;
    let fields = |value: serde_json::Value| -> joedocs::document::front_matter::Fields {
        match value {
            serde_json::Value::Object(map) => map.into_iter().collect(),
            _ => joedocs::document::front_matter::Fields::new(),
        }
    };
    store.change_front_matter(
        &actor,
        "JD-3",
        &fields(serde_json::json!({"attention": "Read the comments"})),
        &[],
        None,
    )?;
    store.change_front_matter(
        &actor,
        "JD-1",
        &fields(serde_json::json!({"x_related": ["JD-2", "JD-3"]})),
        &[],
        None,
    )?;
    Ok(())
}

/// The 💬 mark with its count, or none.
fn comments_mark(count: u64) -> String {
    let label = if count == 1 {
        "1 comment".to_owned()
    } else {
        format!("{count} comments")
    };
    format!(
        "<span class=\"comments-mark\" role=\"img\" aria-label=\"{label}\" title=\"{label}\">💬</span>"
    )
}

#[tokio::test]
async fn a_document_with_comments_is_marked_beside_its_id() -> TestResult<()> {
    let server = start_full(|_| {}, comments_mark_fixture).await?;
    let cookie = server.login().await?;
    let marked = |part: &str, count: u64| part.contains(&comments_mark(count));
    // The Board's cards, which carry the count for the live refresh.
    for address in ["/admin/board", "/admin/board?fragment=1"] {
        let board = server.get(address, Some(&cookie)).await?;
        assert_eq!(board.status, 200, "{}", board.body);
        let three = segment(&board.body, "id=\"card-JD-3\"", "</article>");
        let two = segment(&board.body, "id=\"card-JD-2\"", "</article>");
        let one = segment(&board.body, "id=\"card-JD-1\"", "</article>");
        assert!(
            marked(three, 2) && three.contains("data-comments=\"2\""),
            "{three}"
        );
        assert!(
            marked(two, 1) && two.contains("data-comments=\"1\""),
            "{two}"
        );
        assert!(!one.is_empty(), "{}", board.body);
        assert!(
            !one.contains("comments-mark") && !one.contains("data-comments"),
            "{one}"
        );
        assert!(
            !board.body.contains("Multi-file document"),
            "{}",
            board.body
        );
    }
    // The Documents rows.
    let list = server.get("/admin/documents", Some(&cookie)).await?;
    assert_eq!(list.status, 200, "{}", list.body);
    let row = |id: &str| segment(&list.body, &format!("<code>{id}</code>"), "</tr>").to_owned();
    assert!(marked(&row("JD-3"), 2), "{}", list.body);
    assert!(marked(&row("JD-2"), 1), "{}", list.body);
    assert!(!row("JD-1").contains("comments-mark"), "{}", list.body);
    assert!(!list.body.contains("Multi-file document"), "{}", list.body);
    // The Overview's tables: JD-3 needs attention.
    let overview = server.get("/admin/", Some(&cookie)).await?;
    let attention = segment(
        &overview.body,
        "aria-labelledby=\"attention-heading\"",
        "</section>",
    );
    assert!(marked(attention, 2), "{attention}");
    assert!(
        !overview.body.contains("Multi-file document"),
        "{}",
        overview.body
    );
    // The link map's cards.
    let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let card = |id: &str| {
        let at = page
            .body
            .find(&format!("<span class=\"bcard-id\">{id}"))
            .unwrap_or(page.body.len());
        page.body[at..]
            .split("</p>")
            .next()
            .unwrap_or("")
            .to_owned()
    };
    assert!(marked(&card("JD-3"), 2), "{}", page.body);
    assert!(marked(&card("JD-2"), 1), "{}", page.body);
    assert!(!page.body.contains("Multi-file document"), "{}", page.body);
    server.stop().await
}

/// [`fixture`], with JD-1's main file asking for attention.
fn attention_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::Actor;
    fixture(store)?;
    let set: joedocs::document::front_matter::Fields = [(
        "attention".to_owned(),
        serde_json::json!("Decide the rollout"),
    )]
    .into_iter()
    .collect();
    store.change_front_matter(
        &Actor::new("laptop-key", "claude-code"),
        "JD-1",
        &set,
        &[],
        None,
    )?;
    Ok(())
}

/// The IDs of the cards on a Board page, in order.
fn card_ids(body: &str) -> Vec<String> {
    body.split("<article class=\"bcard")
        .skip(1)
        .filter_map(|card| {
            let at = card.find("data-id=\"")? + "data-id=\"".len();
            card[at..].split('"').next().map(str::to_owned)
        })
        .collect()
}

#[tokio::test]
async fn the_board_filters_to_the_users_stars() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_on(attention_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for id in ["JD-1", "JD-3"] {
        let starred = server
            .post_form(
                &format!("/admin/documents/{id}/star"),
                &alice,
                Some(&csrf),
                &[("starred", "1")],
            )
            .await?;
        assert_eq!(starred.status, 303, "{}", starred.body);
    }
    // The switch beside Only needing attention, and a ★ on starred cards
    // (JD-88 REQ-06).
    let board = server.get("/admin/board", Some(&alice)).await?;
    assert_eq!(board.status, 200, "{}", board.body);
    assert!(
        board.body.contains(
            "<input type=\"checkbox\" role=\"switch\" name=\"starred\" value=\"1\" id=\"bf-starred\">"
        ),
        "{}",
        board.body
    );
    assert!(
        board.body.find("id=\"bf-attention\"") < board.body.find("id=\"bf-starred\""),
        "{}",
        board.body
    );
    for (id, starred) in [("JD-1", true), ("JD-2", false), ("JD-3", true)] {
        let card = segment(&board.body, &format!("id=\"card-{id}\""), "</article>");
        assert!(!card.is_empty(), "{id}: {}", board.body);
        assert_eq!(
            card.contains("class=\"star-mark\""),
            starred,
            "{id}: {card}"
        );
    }
    // The Board link (from another page) carries the session's stars.
    let documents = server.get("/admin/documents", Some(&alice)).await?;
    assert!(
        documents
            .body
            .contains("href=\"/admin/board\" data-remember=\"board\" data-stars>"),
        "{}",
        documents.body
    );
    // Only the starred cards, on the page and in the grid the script
    // fetches; with Only needing attention too, only cards that are both.
    for address in [
        "/admin/board?starred=1",
        "/admin/board?starred=1&fragment=1&set=all",
    ] {
        let only = server.get(address, Some(&alice)).await?;
        assert_eq!(only.status, 200, "{address}: {}", only.body);
        let mut ids = card_ids(&only.body);
        ids.sort();
        assert_eq!(ids, ["JD-1", "JD-3"], "{address}: {}", only.body);
    }
    let checked = server.get("/admin/board?starred=1", Some(&alice)).await?;
    assert!(
        checked.body.contains("id=\"bf-starred\" checked"),
        "{}",
        checked.body
    );
    let both = server
        .get("/admin/board?starred=1&attention=1", Some(&alice))
        .await?;
    assert_eq!(card_ids(&both.body), ["JD-1"], "{}", both.body);
    // A signed-in user's bad values are refused.
    for address in ["/admin/board?starred=", "/admin/board?starred=2"] {
        let refused = server.get(address, Some(&alice)).await?;
        assert_eq!(refused.status, 400, "{address}: {}", refused.body);
        assert!(refused.body.contains("Reset the Board"), "{}", refused.body);
    }
    // An admin token's session has no stars: no switch, no ★, `starred`
    // refused, and a Board link that does not carry them.
    let token = server.login().await?;
    let plain = server.get("/admin/board", Some(&token)).await?;
    assert_eq!(plain.status, 200, "{}", plain.body);
    assert!(!plain.body.contains("bf-starred"), "{}", plain.body);
    assert!(
        !plain.body.contains("class=\"star-mark\""),
        "{}",
        plain.body
    );
    let documents = server.get("/admin/documents", Some(&token)).await?;
    assert!(
        documents
            .body
            .contains("href=\"/admin/board\" data-remember=\"board\">"),
        "{}",
        documents.body
    );
    for address in ["/admin/board?starred=1", "/admin/board?starred="] {
        let refused = server.get(address, Some(&token)).await?;
        assert_eq!(refused.status, 400, "{address}: {}", refused.body);
    }
    server.stop().await
}

#[tokio::test]
async fn opening_a_document_records_a_signed_in_users_view() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_on(structure_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // A main file, a file of a multi-file document and an old revision all
    // count as opening the document (JD-88 REQ-03).
    for address in [
        "/admin/documents/JD-1?version=1",
        "/admin/documents/JD-3?file=items%2Fsecond",
    ] {
        let page = server.get(address, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{address}: {}", page.body);
    }
    let mut views = server.views()?;
    views.sort();
    assert_eq!(
        views,
        [
            ("alice".to_owned(), "JD-1".to_owned()),
            ("alice".to_owned(), "JD-3".to_owned())
        ]
    );
    // An unknown or archived document records nothing; nor does an admin
    // token's session (JD-83 Q-04).
    for address in ["/admin/documents/JD-99", "/admin/documents/JD-4"] {
        let page = server.get(address, Some(&alice)).await?;
        assert_ne!(page.status, 200, "{address}");
    }
    let token = server.login().await?;
    let page = server.get("/admin/documents/JD-2", Some(&token)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(server.views()?.len(), 2, "{:?}", server.views()?);
    // No audit row of its own: the page's read is all the log holds.
    let rows = server.audit()?;
    assert!(
        rows.iter().all(|(tool, _, _)| !tool.contains("view")),
        "{rows:?}"
    );
    server.stop().await
}

/// [`attention_fixture`], with JD-2 closed (`done`) though it asks for
/// attention: a closed document never needs it.
fn overview_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::Actor;
    attention_fixture(store)?;
    let set: joedocs::document::front_matter::Fields = [
        ("status".to_owned(), serde_json::json!("done")),
        ("attention".to_owned(), serde_json::json!("Old news")),
    ]
    .into_iter()
    .collect();
    store.change_front_matter(
        &Actor::new("laptop-key", "claude-code"),
        "JD-2",
        &set,
        &[],
        None,
    )?;
    Ok(())
}

#[tokio::test]
async fn the_overview_shows_stars_attention_and_recently_viewed() -> TestResult<()> {
    let (server, alice_initial, bob_initial) = start_with_two_users_on(overview_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let (bob, bob_csrf, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let star = |cookie: String, csrf: String, id: &'static str| {
        let server = &server;
        async move {
            let reply = server
                .post_form(
                    &format!("/admin/documents/{id}/star"),
                    &cookie,
                    Some(&csrf),
                    &[("starred", "1")],
                )
                .await?;
            assert_eq!(reply.status, 303, "{}", reply.body);
            TestResult::Ok(())
        }
    };
    star(alice.clone(), csrf.clone(), "JD-3").await?;
    star(bob.clone(), bob_csrf.clone(), "JD-1").await?;
    server.get("/admin/documents/JD-2", Some(&alice)).await?;
    server.get("/admin/documents/JD-3", Some(&alice)).await?;

    let page = server.get("/admin/", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    // JD-88 REQ-05: no INDEX.md claim since 0.6.0 retired them.
    assert!(!page.body.contains("INDEX.md"), "{}", page.body);
    let panel = |name: &str| {
        segment(
            &page.body,
            &format!("aria-labelledby=\"{name}-heading\""),
            "</section>",
        )
        .to_owned()
    };
    // Needs attention (REQ-02): JD-1 with its reason; JD-2 is closed.
    let attention = panel("attention");
    assert!(attention.contains("<code>JD-1</code>"), "{attention}");
    assert!(attention.contains("Decide the rollout"), "{attention}");
    assert!(!attention.contains("JD-2"), "{attention}");
    // One lit document: no View more... (AMD01-REQ-04).
    assert!(!attention.contains("<tfoot>"), "{attention}");
    // Starred (REQ-01): alice's own; no multi-file mark since 0.7.2, and
    // no comments to mark (JD-138 D-11).
    let starred = panel("starred");
    assert!(starred.contains("<code>JD-3</code>"), "{starred}");
    assert!(!starred.contains("<code>JD-1</code>"), "{starred}");
    assert!(!starred.contains("Multi-file document"), "{starred}");
    assert!(!starred.contains("comments-mark"), "{starred}");
    assert!(!starred.contains("<tfoot>"), "{starred}");
    // Recently viewed (REQ-03): newest first.
    let viewed = panel("viewed");
    let (two, three) = (
        viewed.find("<code>JD-2</code>"),
        viewed.find("<code>JD-3</code>"),
    );
    assert!(two.is_some() && three.is_some(), "{viewed}");
    // Needs attention first, above Projects.
    let at = |needle: &str| page.body.find(needle).unwrap_or(usize::MAX);
    assert!(
        at("attention-heading") < at("starred-heading")
            && at("starred-heading") < at("viewed-heading")
            && at("viewed-heading") < at("projects-heading"),
        "{}",
        page.body
    );
    // Another user's lists are their own: bob has viewed nothing, so he
    // has no Recently viewed panel at all (JD-88 AMD01-REQ-03).
    let bobs = server.get("/admin/", Some(&bob)).await?;
    assert!(!bobs.body.contains("viewed-heading"), "{}", bobs.body);
    let starred = segment(
        &bobs.body,
        "aria-labelledby=\"starred-heading\"",
        "</section>",
    );
    assert!(
        starred.contains("<code>JD-1</code>") && !starred.contains("JD-3"),
        "{starred}"
    );
    // An admin token's session: only Needs attention (JD-83 Q-04).
    let token = server.login().await?;
    let plain = server.get("/admin/", Some(&token)).await?;
    assert_eq!(plain.status, 200, "{}", plain.body);
    assert!(plain.body.contains("attention-heading"), "{}", plain.body);
    assert!(!plain.body.contains("starred-heading"), "{}", plain.body);
    assert!(!plain.body.contains("viewed-heading"), "{}", plain.body);
    server.stop().await
}

#[tokio::test]
async fn the_health_card_holds_the_index_state() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let health = |body: &str| segment(body, "<h2>Health</h2>", "</article>").to_owned();
    // JD-88 AMD01-REQ-01: no Index card; Health says Check, Index and
    // Listening on.
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains("<h2>Index</h2>"), "{}", page.body);
    let card = health(&page.body);
    for expected in ["Check", "Index", "current", "Listening on"] {
        assert!(card.contains(expected), "{expected}: {card}");
    }
    // A commit the index has not seen puts it behind the history.
    let status = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(server.dir.path().join("state/history.git"))
        .arg("--work-tree")
        .arg(server.dir.path().join("vault"))
        .args(["-c", "user.name=t", "-c", "user.email=t@example.net"])
        .args(["commit", "--allow-empty", "-q", "-m", "outside JoeDocs"])
        .status()?;
    assert!(status.success());
    let page = server.get("/admin/", Some(&cookie)).await?;
    let card = health(&page.body);
    assert!(card.contains("behind the history"), "{card}");
    assert!(card.contains("href=\"/admin/maintenance\""), "{card}");
    server.stop().await
}

/// [`fixture`], with `n` more plans asking for attention, `Lit 1` to
/// `Lit n`.
fn lit_fixture(store: &mut Store, n: usize) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    fixture(store)?;
    for i in 1..=n {
        store.create(
            &Actor::new("laptop-key", "claude-code"),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("plans".into()),
                title: format!("Lit {i}"),
                content: "Waiting.\n".into(),
                front_matter: [("attention".to_owned(), serde_json::json!("Decide"))]
                    .into_iter()
                    .collect(),
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// The Overview with `lit` documents asking for attention (5 or 6) and
/// the first `starred` of them starred by alice: the attention panel, the
/// starred panel and the page.
async fn overview_with(lit: usize, starred: usize) -> TestResult<(String, String, String)> {
    let fill: fn(&mut Store) -> TestResult<()> = if lit == 5 {
        |store| lit_fixture(store, 5)
    } else {
        |store| lit_fixture(store, 6)
    };
    let (server, alice_initial, _) = start_with_two_users_on(fill).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // The fixture's four documents come first: the lit ones are JD-5 on.
    for n in 5..5 + starred {
        let reply = server
            .post_form(
                &format!("/admin/documents/JD-{n}/star"),
                &alice,
                Some(&csrf),
                &[("starred", "1")],
            )
            .await?;
        assert_eq!(reply.status, 303, "{}", reply.body);
    }
    // One document opened, so Recently viewed shows too.
    server.get("/admin/documents/JD-1", Some(&alice)).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let panel = |name: &str| {
        segment(
            &page.body,
            &format!("aria-labelledby=\"{name}-heading\""),
            "</section>",
        )
        .to_owned()
    };
    let out = (panel("attention"), panel("starred"), page.body.clone());
    server.stop().await?;
    Ok(out)
}

/// How many rows the body of the table in `panel` has.
fn body_rows(panel: &str) -> usize {
    segment(panel, "<tbody>", "</tbody>")
        .matches("<tr>")
        .count()
}

#[tokio::test]
async fn the_overview_panels_show_five_then_view_more() -> TestResult<()> {
    // Six of each: five rows and View more... in the footer (JD-88
    // AMD01-REQ-04); every header sorts as the Projects table's do (REQ-02).
    let (attention, starred, page) = overview_with(6, 6).await?;
    assert_eq!(body_rows(&attention), 5, "{attention}");
    assert!(
        attention.contains("<tfoot>")
            && attention.contains(
                "href=\"/admin/board?status=draft,review,approved,in-progress,parked&#38;attention=1\">View more"
            ),
        "{attention}"
    );
    assert_eq!(body_rows(&starred), 5, "{starred}");
    assert!(
        starred.contains("<tfoot>")
            && starred.contains("href=\"/admin/documents?starred=1\">View more"),
        "{starred}"
    );
    for panel in [&attention, &starred] {
        assert!(panel.contains("<table data-sortable>"), "{panel}");
        // Every header sorts but the one over the stars (JD-156 REQ-01).
        let unsorted = panel.matches("<th scope=\"col\">").count();
        let stars = panel
            .matches("<th scope=\"col\"><span class=\"visually-hidden\">Unstar</span></th>")
            .count();
        assert_eq!(unsorted, stars, "{panel}");
    }
    // Starred and Recently viewed have no Last updated column (REQ-06).
    assert!(!starred.contains("Last updated"), "{starred}");
    assert!(!page.contains("Rebuild it"), "the index is current");
    // Five of each: no footer.
    let (attention, starred, _) = overview_with(5, 5).await?;
    assert_eq!(body_rows(&attention), 5, "{attention}");
    assert!(!attention.contains("<tfoot>"), "{attention}");
    assert_eq!(body_rows(&starred), 5, "{starred}");
    assert!(!starred.contains("<tfoot>"), "{starred}");
    // Nothing lit and nothing starred or viewed: no panel at all (REQ-03).
    let (server, alice_initial, _) = start_with_two_users().await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    for heading in ["attention-heading", "starred-heading", "viewed-heading"] {
        assert!(!page.body.contains(heading), "{heading}: {}", page.body);
    }
    server.stop().await
}

#[tokio::test]
async fn needs_attention_says_how_long_ago_each_was_updated() -> TestResult<()> {
    // JD-156 REQ-02: the age by the server's clock, the full time in the
    // element and on hover, and the sort by time.
    let (server, alice_initial, _) = start_with_two_users_on(|store| lit_fixture(store, 6)).await?;
    server.clock.advance(2 * 86_400 + 5);
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    let panel = segment(
        &page.body,
        "aria-labelledby=\"attention-heading\"",
        "</section>",
    );
    assert!(
        panel.contains(
            "<th scope=\"col\" data-sort>Reason</th><th scope=\"col\" data-sort>Updated</th></tr>"
        ),
        "{panel}"
    );
    let cells: Vec<&str> = panel
        .split("<td class=\"nowrap\" data-sort-value=\"")
        .skip(1)
        .collect();
    assert_eq!(cells.len(), 5, "{panel}");
    for cell in cells {
        let at = cell.split('"').next().unwrap_or_default();
        assert_eq!(at.len(), "2026-10-26T07:33:20Z".len(), "{cell}");
        assert!(
            cell.starts_with(&format!(
                "{at}\"><time datetime=\"{at}\" title=\"{at}\">2 d</time></td>"
            )),
            "{cell}"
        );
    }
    assert!(panel.contains("<tfoot><tr><td colspan=\"6\">"), "{panel}");
    server.stop().await
}

#[tokio::test]
async fn the_overview_panels_are_colour_coded_and_paired() -> TestResult<()> {
    // Each panel has its class (yellow, blue, green borders in app.css),
    // and Starred and Recently viewed share a row (JD-88 AMD01-REQ-05,
    // REQ-06).
    let (server, alice_initial, _) = start_with_two_users_on(attention_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let reply = server
        .post_form(
            "/admin/documents/JD-3/star",
            &alice,
            Some(&csrf),
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    server.get("/admin/documents/JD-2", Some(&alice)).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    for (class, heading) in [
        ("ov-panel ov-attention", "attention-heading"),
        ("ov-panel ov-starred", "starred-heading"),
        ("ov-panel ov-viewed", "viewed-heading"),
    ] {
        assert!(
            page.body.contains(&format!(
                "<section class=\"{class}\" aria-labelledby=\"{heading}\">"
            )),
            "{class}: {}",
            page.body
        );
    }
    let pair = segment(
        &page.body,
        "<div class=\"ov-pair\">",
        "<section aria-labelledby=\"projects-heading\">",
    );
    assert!(
        pair.contains("starred-heading") && pair.contains("viewed-heading"),
        "{}",
        page.body
    );
    assert!(!pair.contains("attention-heading"), "{pair}");
    server.stop().await
}

#[tokio::test]
async fn the_overview_panel_titles_carry_their_emoji() -> TestResult<()> {
    // JD-88 AMD02-REQ-01: an emoji after each title, hidden from screen
    // readers so each heading's name is its words.
    let (server, alice_initial, _) = start_with_two_users_on(attention_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let reply = server
        .post_form(
            "/admin/documents/JD-3/star",
            &alice,
            Some(&csrf),
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    server.get("/admin/documents/JD-2", Some(&alice)).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    for heading in [
        "<h2 id=\"attention-heading\">Needs attention <span aria-hidden=\"true\">⚠️</span></h2>",
        "<h2 id=\"starred-heading\">Starred <span aria-hidden=\"true\">⭐</span></h2>",
        "<h2 id=\"viewed-heading\">Recently viewed <span aria-hidden=\"true\">👁️</span></h2>",
    ] {
        assert!(page.body.contains(heading), "{heading}: {}", page.body);
    }
    server.stop().await
}

/// The rows of `panel`'s hidden padding body.
fn padding_rows(panel: &str) -> usize {
    segment(
        panel,
        "<tbody class=\"ov-filler\" aria-hidden=\"true\">",
        "</tbody>",
    )
    .matches("<tr>")
    .count()
}

#[tokio::test]
async fn starred_and_recently_viewed_keep_five_rows() -> TestResult<()> {
    // JD-88 AMD02-REQ-02: two stars and one view, padded to five each in
    // a body hidden from screen readers and left alone by the sort.
    let (server, alice_initial, _) = start_with_two_users_on(attention_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for id in ["JD-1", "JD-3"] {
        let reply = server
            .post_form(
                &format!("/admin/documents/{id}/star"),
                &alice,
                Some(&csrf),
                &[("starred", "1")],
            )
            .await?;
        assert_eq!(reply.status, 303, "{}", reply.body);
    }
    server.get("/admin/documents/JD-2", Some(&alice)).await?;
    let page = server.get("/admin/", Some(&alice)).await?;
    let panel = |name: &str| {
        segment(
            &page.body,
            &format!("aria-labelledby=\"{name}-heading\""),
            "</section>",
        )
        .to_owned()
    };
    let (starred, viewed) = (panel("starred"), panel("viewed"));
    assert_eq!(
        (body_rows(&starred), padding_rows(&starred)),
        (2, 3),
        "{starred}"
    );
    assert_eq!(
        (body_rows(&viewed), padding_rows(&viewed)),
        (1, 4),
        "{viewed}"
    );
    // No View more... on Starred: no footer on either.
    assert!(
        !starred.contains("<tfoot") && !viewed.contains("<tfoot"),
        "{viewed}"
    );
    server.stop().await?;

    // Six stars: Starred has View more..., and Recently viewed an empty
    // footer of the same height; five real rows need no padding.
    let (_, starred, page) = overview_with(6, 6).await?;
    assert_eq!(padding_rows(&starred), 0, "{starred}");
    assert!(starred.contains("View more"), "{starred}");
    let viewed = segment(&page, "aria-labelledby=\"viewed-heading\"", "</section>");
    assert!(viewed.contains("<tfoot aria-hidden=\"true\">"), "{viewed}");
    Ok(())
}

// --- JD-89 STEP-05: the Project page ----------------------------------------------

/// [`attention_fixture`], plus `AGENTS.md` for `joedocs` (a wiki link and a
/// Mermaid diagram) and a read key `ci` on it.
fn project_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, ProjectFile, ProjectWrite};
    attention_fixture(store)?;
    store.write_project_file(
        &Actor::new("laptop-key", "claude-code"),
        &ProjectWrite {
            project: "joedocs",
            file: ProjectFile::Agents,
            content: "# Rules\n\nFollow [[Rollout plan]].\n\n```mermaid\ngraph TD\n  A --> B\n```\n",
            expected_revision: 0,
            summary: None,
        },
    )?;
    store.create_key("ci", &["joedocs:read".parse()?], &joedocs::auth::OsRandom)?;
    Ok(())
}

/// [`project_fixture`] with two more revisions: `ABOUT.md` (2) and a new
/// `AGENTS.md` (3).
fn project_history_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, ProjectFile, ProjectWrite};
    project_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    for (file, content, expected, summary) in [
        (ProjectFile::About, "About JoeDocs.\n", 1, "Say what it is"),
        (
            ProjectFile::Agents,
            "# Rules\n\nBe brief.\n",
            2,
            "Shorter rules",
        ),
    ] {
        store.write_project_file(
            &actor,
            &ProjectWrite {
                project: "joedocs",
                file,
                content,
                expected_revision: expected,
                summary: Some(summary),
            },
        )?;
    }
    Ok(())
}

/// The Project page's Actions menu, as on a document's page (JD-89
/// STEP-09): View board, View document list and Change title.
fn assert_project_actions_menu(body: &str) {
    // The project's board and documents, then Change title.
    assert!(
        body.contains("popovertarget=\"project-actions\" aria-haspopup=\"menu\""),
        "{body}"
    );
    let menu = segment(body, "id=\"project-actions\" popover", "</div>");
    assert!(
        menu.contains(
            "<a role=\"menuitem\" href=\"/admin/board?project=joedocs\">View board</a>\n    <a role=\"menuitem\" href=\"/admin/documents?project=joedocs\">"
        ),
        "{menu}"
    );
    assert!(
        menu.contains(
            "<a role=\"menuitem\" href=\"/admin/documents?project=joedocs\">View document list</a>"
        ),
        "{menu}"
    );
    assert!(
        menu.contains("role=\"menuitem\" commandfor=\"project-title\" command=\"show-modal\">Change title</button>"),
        "{menu}"
    );
}

#[tokio::test]
async fn the_project_page_shows_its_details_files_and_documents() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("<h1>JoeDocs</h1>"), "{}", page.body);
    let details = segment(&page.body, "<dl class=\"facts\"", "</dl>");
    for fact in ["joedocs", "<code>JD</code>", "2026-10-26T07:33:20Z"] {
        assert!(details.contains(fact), "{fact}: {details}");
    }
    assert!(!details.contains("Documents"), "{details}");
    // The Documents panel (JD-89 STEP-09): live, archived and needing
    // attention, each linking its list; Starred only for a signed-in user.
    let documents = segment(
        &page.body,
        "aria-labelledby=\"documents-heading\"",
        "</article>",
    );
    for link in [
        "<a href=\"/admin/documents?project=joedocs\">3</a>",
        "<a href=\"/admin/archive?project=joedocs\">1</a>",
        "<a href=\"/admin/board?project=joedocs&#38;status=draft,review,approved,in-progress,parked&#38;attention=1\">1</a>",
    ] {
        assert!(documents.contains(link), "{link}: {documents}");
    }
    assert!(!documents.contains("Starred"), "{documents}");
    // ABOUT.md comes first.
    assert!(
        page.body.find("id=\"about-heading\"") < page.body.find("id=\"agents-heading\""),
        "{}",
        page.body
    );
    let keys = segment(&page.body, "aria-labelledby=\"keys-heading\"", "</section>");
    assert!(
        keys.contains("<td><a href=\"/admin/keys/ci\">ci</a></td>") && keys.contains("read"),
        "{keys}"
    );
    let agents = segment(
        &page.body,
        "aria-labelledby=\"agents-heading\"",
        "</section>",
    );
    assert!(
        agents.contains("href=\"/admin/documents/JD-1\""),
        "{agents}"
    );
    assert!(agents.contains("data-diagram=\"mermaid\""), "{agents}");
    assert!(
        page.body.contains("/pele.global.js\""),
        "Pele loads for the diagram"
    );
    let about = segment(
        &page.body,
        "aria-labelledby=\"about-heading\"",
        "</section>",
    );
    assert!(about.contains("No ABOUT.md yet"), "{about}");
    assert_project_actions_menu(&page.body);
    assert!(!page.body.contains("attention-heading"), "{}", page.body);
    assert!(
        page.body
            .contains("href=\"/admin/projects/joedocs/history\"")
    );
    // The notice, without Reviewed for an admin token's session.
    let notice = segment(&page.body, "class=\"notice warn agents-notice\"", "</div>");
    assert!(
        notice.contains("AGENTS.md</code> changed by laptop-key"),
        "{notice}"
    );
    assert!(
        notice.contains("href=\"/admin/projects/joedocs/diff?file=AGENTS&#38;from=0&#38;to=1\""),
        "{notice}"
    );
    assert!(!notice.contains("agents-reviewed"), "{notice}");

    let missing = server.get("/admin/projects/nowhere", Some(&cookie)).await?;
    assert_eq!(missing.status, 404, "{}", missing.body);
    // Every project name links its page.
    for path in ["/admin/", "/admin/projects"] {
        let listing = server.get(path, Some(&cookie)).await?;
        assert!(
            listing
                .body
                .contains("<a href=\"/admin/projects/joedocs\">joedocs</a>"),
            "{path}: {}",
            listing.body
        );
    }
    let empty = server.get("/admin/projects/notes", Some(&cookie)).await?;
    assert!(empty.body.contains("No AGENTS.md yet"), "{}", empty.body);
    assert!(!empty.body.contains("agents-notice"), "{}", empty.body);
    server.stop().await
}

#[tokio::test]
async fn the_project_history_lists_its_revisions_and_diffs_them() -> TestResult<()> {
    let server = start_full(|_| {}, project_history_fixture).await?;
    let cookie = server.login().await?;
    let history = server
        .get("/admin/projects/joedocs/history", Some(&cookie))
        .await?;
    assert_eq!(history.status, 200, "{}", history.body);
    assert_eq!(rows(&history.body), [3, 2, 1], "{}", history.body);
    let newest = segment(&history.body, "data-revision=\"3\"", "</tr>");
    assert!(
        newest.contains("AGENTS.md") && newest.contains("Shorter rules"),
        "{newest}"
    );
    assert!(
        newest.contains("href=\"/admin/projects/joedocs/diff?file=AGENTS&#38;from=2&#38;to=3\""),
        "{newest}"
    );

    let diff = server
        .get(
            "/admin/projects/joedocs/diff?file=AGENTS&from=1&to=3",
            Some(&cookie),
        )
        .await?;
    assert_eq!(diff.status, 200, "{}", diff.body);
    assert!(
        diff.body
            .contains("<span class=\"diff-line diff-add\">+Be brief.</span>"),
        "{}",
        diff.body
    );
    assert!(
        diff.body
            .contains("<span class=\"diff-line diff-del\">-Follow [[Rollout plan]].</span>"),
        "{}",
        diff.body
    );
    // From revision 0, before the file: all of it is added.
    let whole = server
        .get(
            "/admin/projects/joedocs/diff?file=ABOUT&from=0&to=3",
            Some(&cookie),
        )
        .await?;
    assert!(
        whole
            .body
            .contains("<span class=\"diff-line diff-add\">+About JoeDocs.</span>"),
        "{}",
        whole.body
    );
    let same = server
        .get(
            "/admin/projects/joedocs/diff?file=ABOUT&from=2&to=3",
            Some(&cookie),
        )
        .await?;
    assert!(same.body.contains("No changes"), "{}", same.body);
    for query in [
        "file=README&from=1",
        "file=AGENTS",
        "file=AGENTS&from=1&to=9",
        "file=AGENTS&from=x",
    ] {
        let refused = server
            .get(
                &format!("/admin/projects/joedocs/diff?{query}"),
                Some(&cookie),
            )
            .await?;
        assert_eq!(refused.status, 400, "{query}: {}", refused.body);
    }
    server.stop().await
}

/// JD-89 STEP-09: the Documents panel counts a signed-in user's own
/// starred documents of the project, and links them.
#[tokio::test]
async fn the_project_page_counts_the_users_starred_documents() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users().await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let starred = server
        .post_form(
            "/admin/documents/JD-1/star",
            &alice,
            Some(&csrf),
            &[("starred", "1")],
        )
        .await?;
    assert_eq!(starred.status, 303, "{}", starred.body);
    let page = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    let documents = segment(
        &page.body,
        "aria-labelledby=\"documents-heading\"",
        "</article>",
    );
    assert!(
        documents.contains("<a href=\"/admin/documents?project=joedocs&#38;starred=1\">1</a>"),
        "{documents}"
    );
    server.stop().await
}

#[tokio::test]
async fn the_project_page_changes_the_title() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let path = "/admin/projects/joedocs/title";
    let changed = server
        .post_form(path, &cookie, Some(&csrf), &[("title", "JoeDocs server")])
        .await?;
    assert_eq!(changed.status, 303, "{}", changed.body);
    assert_eq!(
        changed.header("location"),
        Some("/admin/projects/joedocs?titled=1")
    );
    let page = server
        .get("/admin/projects/joedocs?titled=1", Some(&cookie))
        .await?;
    assert!(
        page.body.contains("<h1>JoeDocs server</h1>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("Changed the title of project joedocs to: JoeDocs server"),
        "{}",
        page.body
    );
    let bad = server
        .post_form(path, &cookie, Some(&csrf), &[("title", " ")])
        .await?;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(
        bad.body.contains("invalid title: must not be empty"),
        "{}",
        bad.body
    );
    let forged = server
        .post_form(path, &cookie, None, &[("title", "Forged")])
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let titles: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:projects.title")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(titles, ["ok", "invalid_argument", "forbidden"]);
    server.stop().await
}

fn project_two_users(store: &mut Store) -> TestResult<()> {
    project_fixture(store)
}

#[tokio::test]
async fn only_a_signed_in_user_marks_agents_reviewed() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_on(project_two_users).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    let notice = segment(&page.body, "class=\"notice warn agents-notice\"", "</div>");
    assert!(
        notice.contains("action=\"/admin/projects/joedocs/agents-reviewed\"")
            && notice.contains("name=\"revision\" value=\"1\""),
        "{notice}"
    );
    let path = "/admin/projects/joedocs/agents-reviewed";
    let forged = server
        .post_form(path, &alice, None, &[("revision", "1")])
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    // An admin token's session is refused.
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let refused = server
        .post_form(path, &token, Some(&token_csrf), &[("revision", "1")])
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(refused.body.contains("signed-in user"), "{}", refused.body);
    let bad = server
        .post_form(path, &alice, Some(&csrf), &[("revision", "9")])
        .await?;
    assert_eq!(bad.status, 400, "{}", bad.body);
    let reviewed = server
        .post_form(path, &alice, Some(&csrf), &[("revision", "1")])
        .await?;
    assert_eq!(reviewed.status, 303, "{}", reviewed.body);
    assert_eq!(
        reviewed.header("location"),
        Some("/admin/projects/joedocs?reviewed=1")
    );
    let after = server
        .get("/admin/projects/joedocs?reviewed=1", Some(&alice))
        .await?;
    assert!(!after.body.contains("agents-notice"), "{}", after.body);
    assert!(
        after.body.contains("Marked AGENTS.md reviewed"),
        "{}",
        after.body
    );
    let outcomes: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:projects.agents_reviewed")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(
        outcomes,
        ["forbidden", "user_required", "invalid_argument", "ok"]
    );
    server.stop().await
}

// --- JD-89 STEP-06: the AGENTS.md notice on the Board and the Overview ------------

/// The AGENTS.md notices on a page, each as its markup.
fn agents_notices(body: &str) -> Vec<&str> {
    body.split("class=\"notice warn agents-notice\"")
        .skip(1)
        .map(|rest| &rest[..rest.find("</div>").unwrap_or(rest.len())])
        .collect()
}

#[tokio::test]
async fn the_board_and_overview_show_the_agents_notice_until_it_is_reviewed() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_on(project_two_users).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let diff = "href=\"/admin/projects/joedocs/diff?file=AGENTS&#38;from=0&#38;to=1\"";
    for path in ["/admin/board", "/admin/board?fragment=1&set=all", "/admin/"] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let notices = agents_notices(&page.body);
        assert_eq!(notices.len(), 1, "{path}: {}", page.body);
        assert!(
            notices[0].contains(
                "of <a href=\"/admin/projects/joedocs\">joedocs</a> changed by laptop-key"
            ),
            "{path}: {}",
            notices[0]
        );
        assert!(notices[0].contains(diff), "{path}: {}", notices[0]);
        // Reviewed is on the project's page only.
        assert!(!notices[0].contains("<form"), "{path}: {}", notices[0]);
    }
    // The fragment is still the grid first, the notices after it.
    let fragment = server
        .get("/admin/board?fragment=1&set=all", Some(&alice))
        .await?;
    assert!(
        fragment
            .body
            .trim_start()
            .starts_with("<div class=\"board-grid"),
        "{}",
        fragment.body
    );
    assert!(
        fragment.body.contains("data-board-notices"),
        "{}",
        fragment.body
    );
    // A project out of the Board's view shows none; the Overview shows all.
    let other = server
        .get("/admin/board?project=notes", Some(&alice))
        .await?;
    assert_eq!(agents_notices(&other.body).len(), 0, "{}", other.body);
    assert!(other.body.contains("data-board-notices"), "{}", other.body);

    let reviewed = server
        .post_form(
            "/admin/projects/joedocs/agents-reviewed",
            &alice,
            Some(&csrf),
            &[("revision", "1")],
        )
        .await?;
    assert_eq!(reviewed.status, 303, "{}", reviewed.body);
    for path in ["/admin/board", "/admin/"] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(agents_notices(&page.body).len(), 0, "{path}: {}", page.body);
    }
    server.stop().await
}

/// Every dialog (JD-89 STEP-09, the maintainer's rule): Enter accepts the
/// highlighted button and Escape cancels. So Cancel is not a submit
/// button (Enter in a field sends the form with its one submit button,
/// not Cancel); it closes its own dialog by an invoker command; and a
/// dialog with no field opens with focus on that submit button. A dialog
/// that only informs (the editor's Markdown help, JD-141 amendment 01
/// D-08) has no field and one button, Close, its submit, focused: Escape
/// and Close do the same, so it has no Cancel.
#[test]
fn every_dialog_accepts_on_enter_and_cancels_without_submitting() -> TestResult<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
    let mut dialogs = 0;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let text = std::fs::read_to_string(&path)?;
        let name = path.display();
        assert!(!text.contains("formmethod=\"dialog\""), "{name}");
        for block in text.split("<dialog id=\"").skip(1) {
            dialogs += 1;
            let id = block.split('"').next().ok_or("no id")?;
            let body = block.split("</dialog>").next().ok_or("no end")?;
            let cancel = format!(
                "<button type=\"button\" class=\"secondary\" commandfor=\"{id}\" command=\"close\">Cancel</button>"
            );
            let informs = body.contains("<button type=\"submit\" autofocus>Close</button>")
                && body.matches("<button").count() == 1;
            assert!(informs || body.contains(&cancel), "{name} {id}: {body}");
            // Upload's sends as soon as a file is chosen (JD-159
            // AMD01-REQ-04).
            let chooses = body.contains(" data-upload-dialog ");
            assert_eq!(
                body.matches("type=\"submit\"").count(),
                usize::from(!chooses),
                "{name} {id}: one submit button"
            );
            let has_field = body.contains("<select")
                || body.contains("<textarea")
                || body
                    .split("<input")
                    .skip(1)
                    .any(|input| !input.starts_with(" type=\"hidden\""));
            let focused = body.contains("<button type=\"submit\" autofocus");
            assert_eq!(focused, !has_field, "{name} {id}: autofocus");
        }
    }
    // JD-137 added the Remove and Restore dialogs of a comment; JD-141 the
    // editor's quick-link picker and Revert, and its amendment 01 the
    // Markdown help; JD-159's amendment 01 Upload; JD-179 the check before
    // sending answers, and Revoke.
    assert_eq!(dialogs, 34, "every dialog is checked");
    Ok(())
}

// --- Project sets (JD-100) ----------------------------------------------------

/// A project set to make for `alice` before the server starts: its name
/// and projects.
type SetSpec = (&'static str, &'static [&'static str]);

/// The web fixture's documents (projects `joedocs` and `notes`), and the
/// user `alice` with `sets`, the one named `active` active; returns her
/// one-time password.
async fn start_with_sets(
    sets: &'static [SetSpec],
    active: Option<&'static str>,
) -> TestResult<(Server, String)> {
    start_with_sets_on(fixture, sets, active).await
}

/// [`start_with_sets`] on the documents `documents` makes.
async fn start_with_sets_on(
    documents: fn(&mut Store) -> TestResult<()>,
    sets: &'static [SetSpec],
    active: Option<&'static str>,
) -> TestResult<(Server, String)> {
    start_with_sets_of("alice", documents, sets, active).await
}

/// [`start_with_sets_on`] for a user called `name`.
async fn start_with_sets_of(
    name: &'static str,
    documents: fn(&mut Store) -> TestResult<()>,
    sets: &'static [SetSpec],
    active: Option<&'static str>,
) -> TestResult<(Server, String)> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(
        |_| {},
        move |store| {
            documents(store)?;
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            let user = store.create_user(name, &hash, &joedocs::auth::OsRandom)?;
            for (name, projects) in sets {
                let projects: Vec<String> = projects.iter().map(|p| (*p).to_owned()).collect();
                let id = store.create_project_set(
                    &user.row.id,
                    name,
                    &projects,
                    &joedocs::auth::OsRandom,
                )?;
                if active == Some(*name) {
                    store.set_active_project_set(&user.row.id, Some(&id))?;
                }
            }
            if let Ok(mut slot) = keep.lock() {
                password.expose_secret().clone_into(&mut slot);
            }
            Ok(())
        },
    )
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    Ok((server, password))
}

/// The username menu of `body`: the popover's markup.
fn session_menu(body: &str) -> &str {
    let start = body.find("id=\"session-menu\"").unwrap_or(body.len());
    let end = body[start..]
        .find("</div>")
        .map_or(body.len(), |e| start + e);
    &body[start..end]
}

/// The set choices in the username menu: `(value, name, checked)`.
fn set_choices(body: &str) -> Vec<(String, String, bool)> {
    let menu = session_menu(body);
    let mut out = Vec::new();
    for (at, _) in menu.match_indices("role=\"menuitemradio\"") {
        let open = menu[..at].rfind('<').unwrap_or(0);
        let close = menu[at..].find('>').map_or(menu.len(), |e| at + e);
        let tag = &tags(&menu[open..=close.min(menu.len() - 1)])[0];
        let text_end = menu[close..].find('<').map_or(menu.len(), |e| close + e);
        out.push((
            tag.get("value").unwrap_or("").to_owned(),
            menu[close + 1..text_end].to_owned(),
            tag.get("aria-checked") == Some("true"),
        ));
    }
    out
}

/// The username button of `body`.
fn session_button(body: &str) -> Option<Tag> {
    tags(body)
        .into_iter()
        .find(|t| t.get("popovertarget") == Some("session-menu"))
}

#[tokio::test]
async fn the_username_menu_is_a_popover_that_switches_project_sets() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"]), ("Home", &["notes"])];
    let (server, initial) = start_with_sets(SETS, Some("Work")).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    // JD-98: a popover, not a <details> that stays open.
    assert!(
        !page.body.contains("class=\"session-menu\""),
        "{}",
        page.body
    );
    let button = session_button(&page.body).ok_or("no username button")?;
    assert_eq!(button.name, "button");
    assert_eq!(button.get("aria-haspopup"), Some("menu"));
    assert_eq!(button.get("aria-label"), Some("alice, project set Work"));
    assert!(
        page.body
            .contains("<span class=\"session-set\">· Work</span>")
    );
    let menu = session_menu(&page.body);
    assert!(
        menu.contains(" popover") && menu.contains("role=\"menu\""),
        "{menu}"
    );
    assert!(menu.contains("data-menu"), "{menu}");
    let order = [
        "Signed in as",
        "Session ends",
        "Your account",
        "Project set",
        "Sign out",
    ]
    .map(|text| menu.find(text));
    assert!(order.iter().all(Option::is_some), "{order:?} in {menu}");
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?} in {menu}");
    assert!(
        menu.contains("action=\"/admin/account/project-set\""),
        "{menu}"
    );
    assert!(menu.contains("name=\"back\" value=\"/admin/\""), "{menu}");
    let choices = set_choices(&page.body);
    let names: Vec<(&str, bool)> = choices.iter().map(|(_, n, c)| (n.as_str(), *c)).collect();
    assert_eq!(
        names,
        [("All Projects", false), ("Home", false), ("Work", true)]
    );
    assert_eq!(choices[0].0, "all");
    let home = choices[1].0.clone();

    // Switching saves, returns to the page's own path without its query,
    // and writes no audit row.
    let audited = server.audit()?.len();
    let switched = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", &home), ("back", "/admin/documents?project=notes")],
        )
        .await?;
    assert_eq!(switched.status, 303, "{}", switched.body);
    assert_eq!(switched.header("location"), Some("/admin/documents"));
    assert_eq!(server.audit()?.len(), audited);
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    let checked: Vec<String> = set_choices(&page.body)
        .into_iter()
        .filter(|(_, _, c)| *c)
        .map(|(_, n, _)| n)
        .collect();
    assert_eq!(checked, ["Home"]);
    assert!(
        page.body
            .contains("name=\"back\" value=\"/admin/documents\"")
    );

    // All Projects: the button says so, for a user with sets.
    let all = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/board")],
        )
        .await?;
    assert_eq!(all.header("location"), Some("/admin/board"));
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(
        session_button(&page.body)
            .ok_or("no button")?
            .get("aria-label"),
        Some("alice, project set All Projects")
    );
    assert!(
        page.body
            .contains("<span class=\"session-set\">· All Projects</span>")
    );

    server.stop().await
}

#[tokio::test]
async fn the_project_set_switch_returns_only_to_admin_pages() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets(SETS, Some("Work")).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    // A return path outside /admin/ goes to /admin/.
    for back in [
        "https://example.net/",
        "//example.net/admin/",
        "/elsewhere",
        "",
    ] {
        let reply = server
            .post_form(
                "/admin/account/project-set",
                &cookie,
                Some(&csrf),
                &[("set", "all"), ("back", back)],
            )
            .await?;
        assert_eq!(reply.header("location"), Some("/admin/"), "{back}");
    }

    // A set that is not hers is refused, and audited.
    let refused = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "s000000000000"), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let last = server.audit()?.pop().ok_or("no audit row")?;
    assert_eq!(
        (last.0.as_str(), last.2.as_str()),
        ("admin:me.project_set", "invalid_argument")
    );
    server.stop().await
}

#[tokio::test]
async fn without_sets_the_username_menu_has_no_switch() -> TestResult<()> {
    let (server, initial) = start_with_sets(&[], None).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    let button = session_button(&page.body).ok_or("no username button")?;
    assert_eq!(button.get("aria-label"), None);
    assert!(!page.body.contains("session-set"), "{}", page.body);
    assert!(!page.body.contains("menuitemradio"), "{}", page.body);
    assert!(!session_menu(&page.body).contains("Project set"));

    // An admin token's session: no sets, no name, and the route refuses it.
    let admin = server.login().await?;
    let page = server.get("/admin/", Some(&admin)).await?;
    assert!(session_button(&page.body).is_some(), "{}", page.body);
    assert!(!page.body.contains("menuitemradio"), "{}", page.body);
    assert!(!page.body.contains("session-set"), "{}", page.body);
    let csrf = server.csrf(&admin).await?;
    let refused = server
        .post_form(
            "/admin/account/project-set",
            &admin,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let last = server.audit()?.pop().ok_or("no audit row")?;
    assert_eq!(
        (last.0.as_str(), last.2.as_str()),
        ("admin:me.project_set", "user_required")
    );
    server.stop().await
}

/// Whether `body` has a card (`<section class="card">`) headed `heading`,
/// labelled by its `<h2>`.
fn has_card(body: &str, heading: &str) -> bool {
    let all = tags(body);
    all.iter().any(|t| {
        t.name == "section"
            && t.get("class")
                .is_some_and(|c| c.split(' ').any(|c| c == "card"))
            && t.get("aria-labelledby")
                .is_some_and(|id| body.contains(&format!("<h2 id=\"{id}\">{heading}</h2>")))
    })
}

#[tokio::test]
async fn the_account_page_is_cards_in_three_tabs() -> TestResult<()> {
    let (server, initial) = start_with_sets(&[], None).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let sets = server.get("/admin/account", Some(&cookie)).await?;
    assert_eq!(sets.status, 200, "{}", sets.body);
    assert_eq!(html_problems(&sets.body), Vec::<String>::new());
    assert!(
        sets.body.contains("<dl class=\"facts account-summary\">"),
        "{}",
        sets.body
    );
    for fact in ["Signed in as", "Authenticator", "Session ends"] {
        assert!(sets.body.contains(&format!("<dt>{fact}</dt>")), "{fact}");
    }
    // Both of the session's ends (JD-148 REQ-10).
    assert!(
        sets.body.contains(" at the latest; <time datetime=\"")
            && sets.body.contains("</time> if unused</dd>"),
        "{}",
        sets.body
    );
    let tabs: Vec<(String, bool)> =
        tags(&sets.body[sets.body.find("aria-label=\"Account\"").ok_or("no tabs")?..])
            .into_iter()
            .take_while(|t| t.name != "div")
            .filter(|t| t.name == "a")
            .map(|t| {
                (
                    t.get("href").unwrap_or("").to_owned(),
                    t.get("aria-current") == Some("page"),
                )
            })
            .collect();
    assert_eq!(
        tabs,
        [
            ("/admin/account".to_owned(), true),
            ("/admin/account?tab=security".to_owned(), false),
            ("/admin/account?tab=appearance".to_owned(), false),
        ]
    );
    assert!(has_card(&sets.body, "Project sets"), "{}", sets.body);
    assert!(sets.body.contains("What a set protects"));
    assert!(
        !has_card(&sets.body, "Password"),
        "only the open tab's cards"
    );

    let security = server
        .get("/admin/account?tab=security", Some(&cookie))
        .await?;
    assert_eq!(html_problems(&security.body), Vec::<String>::new());
    assert!(
        security
            .body
            .contains("href=\"/admin/account?tab=security\" aria-current=\"page\"")
    );
    for card in ["Password", "Authenticator", "Devices"] {
        assert!(has_card(&security.body, card), "{card}: {}", security.body);
    }
    assert!(!has_card(&security.body, "Project sets"));
    // The password form is in a modal dialog, opened by its button.
    let dialog = security
        .body
        .find("<dialog id=\"password-dialog\"")
        .ok_or("no dialog")?;
    let form = security
        .body
        .find("action=\"/admin/account/password\"")
        .ok_or("no form")?;
    assert!(dialog < form, "the form is inside the dialog");
    assert!(
        security
            .body
            .contains("commandfor=\"password-dialog\" command=\"show-modal\"")
    );
    // Any other tab value is the Project Sets tab.
    let other = server.get("/admin/account?tab=nope", Some(&cookie)).await?;
    assert!(has_card(&other.body, "Project sets"));

    server.stop().await
}

#[tokio::test]
async fn account_security_actions_return_to_the_security_tab() -> TestResult<()> {
    let (server, initial) = start_with_sets(&[], None).await?;
    let (cookie, csrf, secret) = signed_in_user(&server, &initial).await?;
    // A revoked device returns to the Security tab with its notice.
    let body = serde_json::json!({
        "user": "alice", "password": USER_PASSWORD, "code": code_for(&server, &secret), "device": "laptop"
    })
    .to_string();
    let api = server
        .send(
            "POST",
            "/admin/v1/auth/login",
            "content-type: application/json\r\n",
            &body,
        )
        .await?;
    assert_eq!(api.status, 200, "{}", api.body);
    server.clock.advance(30);
    let revoked = server
        .post_form(
            "/admin/account/devices/laptop/revoke",
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(revoked.status, 303, "{}", revoked.body);
    let back = revoked.header("location").ok_or("no location")?;
    assert_eq!(back, "/admin/account?tab=security&revoked=laptop");
    let after = server.get(back, Some(&cookie)).await?;
    assert!(has_card(&after.body, "Devices"));
    assert!(
        after.body.contains("Revoked the device laptop"),
        "{}",
        after.body
    );

    // A refused change comes back on the Security tab with its dialog open.
    let refused = server
        .post_form(
            "/admin/account/password",
            &cookie,
            Some(&csrf),
            &[
                ("password", USER_PASSWORD),
                ("code", &code_for(&server, &secret)),
                ("new_password", "a fresh passphrase here"),
                ("new_password_again", "a different one"),
            ],
        )
        .await?;
    assert_eq!(refused.status, 400);
    assert!(
        refused.body.contains(
            "<dialog id=\"password-dialog\" aria-labelledby=\"password-dialog-heading\" open>"
        ),
        "{}",
        refused.body
    );
    assert!(has_card(&refused.body, "Devices"));
    server.stop().await
}

/// The Project sets table's rows, each as its text with the tags taken
/// out and the spaces collapsed.
fn set_rows(body: &str) -> TestResult<Vec<String>> {
    let start = body.find("<tbody data-sets>").ok_or("no sets table")?;
    let table = &body[start..];
    let table = &table[..table.find("</tbody>").ok_or("no end")?];
    Ok(table
        .split("<tr")
        .skip(1)
        .map(|row| {
            let mut text = String::new();
            let mut in_tag = true;
            for c in row.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => {
                        in_tag = false;
                        text.push(' ');
                    }
                    c if !in_tag => text.push(c),
                    _ => {}
                }
            }
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .collect())
}

/// The IDs of the sets whose editor forms the page has, in order.
fn set_ids(body: &str) -> Vec<String> {
    body.split("action=\"/admin/account/sets/")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|id| !id.ends_with("/delete"))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn the_project_sets_card_lists_the_sets_and_their_editors() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets(SETS, Some("Work")).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/account", Some(&cookie)).await?;
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    assert_eq!(
        set_rows(&page.body)?,
        [
            "All Projects built in 2 Not active Cannot be changed",
            "Work joedocs 1 Active Edit Delete",
        ]
    );
    assert!(page.body.contains("In no set: notes."), "{}", page.body);
    // The editors: a new one and one per set, the name's hint tied to it.
    assert!(page.body.contains("<dialog id=\"set-new\""));
    assert!(page.body.contains("id=\"set-name-new\" name=\"name\""));
    assert!(page.body.contains("aria-describedby=\"set-name-new-hint\""));
    assert!(page.body.contains("id=\"set-name-new-hint\""));
    assert!(
        page.body
            .contains("commandfor=\"set-new\" command=\"show-modal\"")
    );
    assert_eq!(set_ids(&page.body).len(), 1);
    server.stop().await
}

#[tokio::test]
async fn project_sets_are_made_edited_and_deleted() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets(SETS, Some("Work")).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/account", Some(&cookie)).await?;
    let work = set_ids(&page.body)[0].clone();

    // New set.
    let made = server
        .post_form(
            "/admin/account/sets",
            &cookie,
            Some(&csrf),
            &[("name", " Notes only "), ("project", "notes")],
        )
        .await?;
    assert_eq!(made.status, 303, "{}", made.body);
    let back = made.header("location").ok_or("no location")?.to_owned();
    assert!(back.starts_with("/admin/account?"), "{back}");
    let page = server.get(&back, Some(&cookie)).await?;
    assert!(
        page.body
            .contains("<p class=\"notice ok\" role=\"status\">Saved the new set Notes only."),
        "{}",
        page.body
    );
    assert_eq!(
        set_rows(&page.body)?,
        [
            "All Projects built in 2 Not active Cannot be changed",
            "Notes only notes 1 Not active Edit Delete",
            "Work joedocs 1 Active Edit Delete",
        ]
    );
    assert!(page.body.contains("Every project is in at least one set."));

    // Edit: a new name and both projects.
    let edited = server
        .post_form(
            &format!("/admin/account/sets/{work}"),
            &cookie,
            Some(&csrf),
            &[
                ("name", "Everything"),
                ("project", "notes"),
                ("project", "joedocs"),
            ],
        )
        .await?;
    assert_eq!(edited.status, 303, "{}", edited.body);
    let back = edited.header("location").ok_or("no location")?.to_owned();
    let page = server.get(&back, Some(&cookie)).await?;
    assert!(
        page.body.contains("Saved the set Everything."),
        "{}",
        page.body
    );
    assert!(
        set_rows(&page.body)?
            .contains(&"Everything joedocs, notes 2 Active Edit Delete".to_owned()),
        "{:?}",
        set_rows(&page.body)
    );
    // The button shows the new name.
    let button = session_button(&page.body).ok_or("no button")?;
    assert_eq!(
        button.get("aria-label"),
        Some("alice, project set Everything")
    );

    // Delete the active set: All Projects is active again.
    let deleted = server
        .post_form(
            &format!("/admin/account/sets/{work}/delete"),
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(deleted.status, 303, "{}", deleted.body);
    let back = deleted.header("location").ok_or("no location")?.to_owned();
    let page = server.get(&back, Some(&cookie)).await?;
    assert!(
        page.body
            .contains("Deleted the set Everything. Pages show every project again."),
        "{}",
        page.body
    );
    assert_eq!(
        set_rows(&page.body)?,
        [
            "All Projects built in 2 Active Cannot be changed",
            "Notes only notes 1 Not active Edit Delete",
        ]
    );
    // Saves are not audited.
    let audit = server.audit()?;
    assert!(
        !audit.iter().any(|(t, _, _)| t.starts_with("admin:me.sets")),
        "{audit:?}"
    );
    server.stop().await
}

/// A refused set save: the path, the form, the status and words of the
/// message.
type RefusedSave = (
    &'static str,
    &'static [(&'static str, &'static str)],
    u16,
    &'static str,
);

#[tokio::test]
async fn a_refused_project_set_save_changes_nothing_and_says_why() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets(SETS, None).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let before = server.get("/admin/account", Some(&cookie)).await?;
    let rows = set_rows(&before.body)?;
    let work = set_ids(&before.body)[0].clone();
    let cases: &[RefusedSave] = &[
        (
            "/admin/account/sets",
            &[("name", "all projects")],
            400,
            "is built in",
        ),
        (
            "/admin/account/sets",
            &[("name", "WORK")],
            409,
            "a project set named",
        ),
        (
            "/admin/account/sets",
            &[("name", "")],
            400,
            "give the set a name",
        ),
        (
            "/admin/account/sets",
            &[("name", "Lost"), ("project", "nowhere")],
            404,
            "nowhere",
        ),
        (
            "/admin/account/sets/s0123456789ab",
            &[("name", "Other")],
            400,
            "no such project set",
        ),
        (
            "/admin/account/sets/s0123456789ab/delete",
            &[],
            400,
            "no such project set",
        ),
    ];
    for (path, form, status, message) in cases {
        let refused = server.post_form(path, &cookie, Some(&csrf), form).await?;
        assert_eq!(refused.status, *status, "{path} {form:?}: {}", refused.body);
        assert!(refused.body.contains(message), "{path}: {}", refused.body);
        let after = server.get("/admin/account", Some(&cookie)).await?;
        assert_eq!(
            set_rows(&after.body)?,
            rows,
            "{path} {form:?} changed nothing"
        );
    }
    // A refused editor comes back open, with the values typed.
    let refused = server
        .post_form(
            &format!("/admin/account/sets/{work}"),
            &cookie,
            Some(&csrf),
            &[("name", "All Projects"), ("project", "notes")],
        )
        .await?;
    assert_eq!(refused.status, 400);
    assert!(
        refused
            .body
            .contains("aria-labelledby=\"set-edit-1-heading\" open>"),
        "{}",
        refused.body
    );
    assert!(refused.body.contains("value=\"All Projects\""));
    assert!(
        refused
            .body
            .contains("value=\"notes\" checked id=\"se1-project-notes\"")
    );
    assert!(
        !refused
            .body
            .contains("value=\"joedocs\" checked id=\"se1-project-joedocs\"")
    );
    server.stop().await
}

#[tokio::test]
async fn the_twenty_first_set_is_refused_and_refusals_are_audited() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets(SETS, None).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/account", Some(&cookie)).await?;
    let work = set_ids(&page.body)[0].clone();
    let renamed = server
        .post_form(
            &format!("/admin/account/sets/{work}"),
            &cookie,
            Some(&csrf),
            &[("name", "All Projects")],
        )
        .await?;
    assert_eq!(renamed.status, 400);
    let gone = server
        .post_form(
            "/admin/account/sets/s0123456789ab/delete",
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(gone.status, 400);
    // The twenty-first set is refused.
    for n in 2..=20 {
        let made = server
            .post_form(
                "/admin/account/sets",
                &cookie,
                Some(&csrf),
                &[("name", &format!("Set {n}"))],
            )
            .await?;
        assert_eq!(made.status, 303, "set {n}: {}", made.body);
    }
    let too_many = server
        .post_form(
            "/admin/account/sets",
            &cookie,
            Some(&csrf),
            &[("name", "One more")],
        )
        .await?;
    assert_eq!(too_many.status, 400);
    assert!(
        too_many.body.contains("at most 20 project sets"),
        "{}",
        too_many.body
    );
    // Refusals are audited.
    let audit = server.audit()?;
    for tool in [
        "admin:me.sets.create",
        "admin:me.sets.update",
        "admin:me.sets.delete",
    ] {
        assert!(
            audit.iter().any(|(t, _, o)| t == tool && o != "ok"),
            "{tool}: {audit:?}"
        );
        assert!(!audit.iter().any(|(t, _, o)| t == tool && o == "ok"));
    }
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_has_no_project_sets() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    for path in [
        "/admin/account/sets",
        "/admin/account/sets/s0123456789ab",
        "/admin/account/sets/s0123456789ab/delete",
    ] {
        let refused = server
            .post_form(path, &cookie, Some(&csrf), &[("name", "Work")])
            .await?;
        assert_eq!(refused.status, 403, "{path}");
        assert!(
            refused.body.contains("user_required") || refused.body.contains("signed-in user"),
            "{}",
            refused.body
        );
    }
    server.stop().await
}

// --- Leak tests: a project set's pages hold nothing from outside it -----------

/// The leak tests' project inside the set, and its documents' titles.
const IN_NAME: &str = "aa-inside";
const IN_TITLE: &str = "Visible vole";
/// The project outside the set: none of these may be in a reply.
const OUT_NAME: &str = "zz-outside";
const OUT_KEY: &str = "ZZO";
const OUT_PROJECT_TITLE: &str = "Quokka holdings";
const OUT_TITLE: &str = "Quarantined quokka";

/// Two projects, `aa-inside` (`AAI`) and `zz-outside` (`ZZO`), each with a
/// lit document (`-1`), a starred one (`-2`), a viewed one (`-3`), an
/// archived one (`-4`) and an `AGENTS.md` change; the user `alice` with
/// her stars and views on both, and the set "Inside" of `in_set`, active.
/// Gives the server and alice's one-time password.
async fn start_leak(in_set: &'static [&'static str]) -> TestResult<(Server, String)> {
    start_leak_with(in_set, |_| Ok(())).await
}

/// As [`start_leak`], then `more` seeds the store further.
async fn start_leak_with(
    in_set: &'static [&'static str],
    more: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<(Server, String)> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(
        |_| {},
        move |store| {
            use joedocs::store::{Actor, NewDocument, ProjectFile, ProjectWrite};
            let actor = Actor::new("laptop-key", "claude-code");
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            let user = store.create_user("alice", &hash, &joedocs::auth::OsRandom)?;
            for (name, key, project_title, title) in [
                (IN_NAME, "AAI", "Inside works", IN_TITLE),
                (OUT_NAME, OUT_KEY, OUT_PROJECT_TITLE, OUT_TITLE),
            ] {
                store.add_project(name, key, Some(project_title))?;
                for (n, what) in ["lit", "starred", "viewed", "archived"].iter().enumerate() {
                    let mut front_matter = joedocs::document::front_matter::Fields::new();
                    if n == 0 {
                        front_matter.insert(
                            "attention".to_owned(),
                            serde_json::Value::String(format!("{title} needs you")),
                        );
                    }
                    let made = store.create(
                        &actor,
                        NewDocument {
                            project: name.into(),
                            doc_type: Some("plans".into()),
                            title: format!("{title} {what}"),
                            content: format!("{title}: the {what} one.\n"),
                            front_matter,
                            ..NewDocument::default()
                        },
                    )?;
                    match n {
                        1 => {
                            store.set_mark(
                                &user.row.id,
                                &made.id,
                                joedocs::store::STARRED,
                                true,
                            )?;
                        }
                        2 => store.record_view(&user.row.id, &made.id)?,
                        3 => {
                            store.archive(&actor, &made.id, "done with it")?;
                        }
                        _ => {}
                    }
                }
                store.write_project_file(
                    &actor,
                    &ProjectWrite {
                        project: name,
                        file: ProjectFile::Agents,
                        content: &format!("# Rules for {title}\n"),
                        expected_revision: 0,
                        summary: None,
                    },
                )?;
            }
            let projects: Vec<String> = in_set.iter().map(|p| (*p).to_owned()).collect();
            let id = store.create_project_set(
                &user.row.id,
                "Inside",
                &projects,
                &joedocs::auth::OsRandom,
            )?;
            store.set_active_project_set(&user.row.id, Some(&id))?;
            if let Ok(mut slot) = keep.lock() {
                password.expose_secret().clone_into(&mut slot);
            }
            more(store)
        },
    )
    .await?;
    let password = initial.lock().map_err(|_| "poisoned")?.clone();
    Ok((server, password))
}

/// Fails when `body` names the project outside the set: its name, key (so
/// any of its document IDs), title or a document title.
fn assert_no_leak(body: &str, what: &str) -> TestResult<()> {
    for word in [OUT_NAME, OUT_KEY, OUT_PROJECT_TITLE, OUT_TITLE] {
        if body.contains(word) {
            return Err(format!("{what} names {word:?}:\n{body}").into());
        }
    }
    Ok(())
}

/// The set token a page carries (`data-project-set` on `<main>`).
fn page_set(body: &str) -> TestResult<String> {
    let at = body
        .find("data-project-set=\"")
        .ok_or("no data-project-set")?;
    let rest = &body[at + "data-project-set=\"".len()..];
    Ok(rest.split('"').next().ok_or("no end")?.to_owned())
}

#[tokio::test]
async fn the_board_under_a_set_shows_only_its_projects() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    // B1 to B6: the picker, rows, counts, cards (stars, attention), folded
    // counts and AGENTS.md notices, in every grouping.
    for path in [
        "/admin/board",
        "/admin/board?group=project",
        "/admin/board?group=none&attention=1",
        "/admin/board?group=project&collapse=aa-inside",
        "/admin/board?starred=1",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_no_leak(&page.body, path)?;
        assert!(page.body.contains(IN_NAME), "{path}: {}", page.body);
    }
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert!(page.body.contains(&format!("{IN_TITLE} lit")));
    assert!(page.body.contains("Rules for") || page.body.contains("AGENTS.md"));
    // B7: the grid fragment, with the page's token.
    let token = page_set(&page.body)?;
    let grid = server
        .get(
            &format!("/admin/board?fragment=1&set={token}"),
            Some(&cookie),
        )
        .await?;
    assert_eq!(grid.status, 200);
    assert_no_leak(&grid.body, "the grid fragment")?;
    assert!(
        grid.body.contains(&format!("{IN_TITLE} lit")),
        "{}",
        grid.body
    );
    // B8: the card preview; a document outside the set gets the neutral
    // reply, not its content.
    let inside = server
        .get(
            &format!("/admin/board/preview/AAI-1?set={token}"),
            Some(&cookie),
        )
        .await?;
    assert!(inside.body.contains(IN_TITLE), "{}", inside.body);
    let outside = server
        .get(
            &format!("/admin/board/preview/ZZO-1?set={token}"),
            Some(&cookie),
        )
        .await?;
    assert_eq!(outside.status, 200);
    assert_no_leak(&outside.body, "the outside preview")?;
    assert!(
        outside.body.contains("outside your project set"),
        "{}",
        outside.body
    );
    // B10: a project outside the set gets the neutral page; no project at
    // all keeps the 400 page.
    let neutral = server
        .get("/admin/board?project=zz-outside", Some(&cookie))
        .await?;
    assert_eq!(neutral.status, 200);
    assert_no_leak(&neutral.body, "the neutral page")?;
    assert!(neutral.body.contains("<h1>Outside your project set</h1>"));
    let unknown = server
        .get("/admin/board?project=nowhere", Some(&cookie))
        .await?;
    assert_eq!(unknown.status, 400);
    server.stop().await
}

#[tokio::test]
async fn the_boards_later_requests_get_the_reload_notice_when_the_set_changed() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    let account = server.get("/admin/account", Some(&cookie)).await?;
    let id = set_ids(&account.body)[0].clone();
    let stale = |label: &'static str| {
        let server = &server;
        let cookie = cookie.clone();
        let token = token.clone();
        async move {
            for path in [
                format!("/admin/board?fragment=1&set={token}"),
                format!("/admin/board/preview/AAI-1?set={token}"),
            ] {
                let reply = server.get(&path, Some(&cookie)).await?;
                assert_eq!(reply.status, 200, "{label} {path}");
                assert!(
                    reply.body.contains("data-set-changed"),
                    "{label} {path}: {}",
                    reply.body
                );
                assert!(!reply.body.contains(IN_TITLE), "{label}: no content");
                assert_no_leak(&reply.body, label)?;
            }
            TestResult::Ok(())
        }
    };
    // No key from a signed-in user's page is a change too.
    let bare = server.get("/admin/board?fragment=1", Some(&cookie)).await?;
    assert!(bare.body.contains("data-set-changed"), "{}", bare.body);
    // A different set: switched to All Projects (then back).
    let switch = |set: String| {
        let server = &server;
        let cookie = cookie.clone();
        let csrf = csrf.clone();
        async move {
            let to = server
                .post_form(
                    "/admin/account/project-set",
                    &cookie,
                    Some(&csrf),
                    &[("set", &set), ("back", "/admin/board")],
                )
                .await?;
            assert_eq!(to.status, 303);
            TestResult::Ok(())
        }
    };
    switch("all".to_owned()).await?;
    stale("switched").await?;
    switch(id.clone()).await?;
    // The same set with other projects.
    let edited = server
        .post_form(
            &format!("/admin/account/sets/{id}"),
            &cookie,
            Some(&csrf),
            &[
                ("name", "Inside"),
                ("project", IN_NAME),
                ("project", OUT_NAME),
            ],
        )
        .await?;
    assert_eq!(edited.status, 303);
    stale("changed").await?;
    // The set deleted.
    let deleted = server
        .post_form(
            &format!("/admin/account/sets/{id}/delete"),
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(deleted.status, 303);
    stale("deleted").await?;
    server.stop().await
}

#[tokio::test]
async fn an_empty_set_shows_an_empty_board_and_overview_and_says_why() -> TestResult<()> {
    let (server, initial) = start_leak(&[]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "the empty Board")?;
    assert!(!page.body.contains(IN_TITLE));
    assert!(
        page.body.contains("This set has no projects."),
        "{}",
        page.body
    );
    // The Overview likewise.
    let overview = server.get("/admin/", Some(&cookie)).await?;
    assert_no_leak(&overview.body, "the empty Overview")?;
    assert!(!overview.body.contains(IN_NAME), "{}", overview.body);
    assert!(overview.body.contains("This set has no projects."));
    server.stop().await
}

#[tokio::test]
async fn without_a_set_the_board_shows_every_project() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let to = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/board")],
        )
        .await?;
    assert_eq!(to.status, 303);
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert!(page.body.contains(OUT_TITLE) && page.body.contains(IN_TITLE));
    assert_eq!(page_set(&page.body)?, "all");
    // An admin token's session: every project, no token, and `set` refused.
    let admin = server.login().await?;
    let page = server.get("/admin/board", Some(&admin)).await?;
    assert!(page.body.contains(OUT_TITLE) && page.body.contains(IN_TITLE));
    assert!(!page.body.contains("data-project-set"));
    let refused = server
        .get("/admin/board?fragment=1&set=all", Some(&admin))
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

/// [`start_leak`] with more: six lit documents outside the set, and a
/// further one inside it (two inside in all).
async fn start_overview_leak() -> TestResult<(Server, String)> {
    start_leak_with(&[IN_NAME], |store| {
        use joedocs::store::{Actor, NewDocument};
        let actor = Actor::new("laptop-key", "claude-code");
        for (project, title, count) in [(OUT_NAME, OUT_TITLE, 6), (IN_NAME, IN_TITLE, 1)] {
            for n in 0..count {
                let mut front_matter = joedocs::document::front_matter::Fields::new();
                front_matter.insert(
                    "attention".to_owned(),
                    serde_json::Value::String(format!("{title} more {n}")),
                );
                store.create(
                    &actor,
                    NewDocument {
                        project: project.into(),
                        doc_type: Some("plans".into()),
                        title: format!("{title} extra {n}"),
                        content: "More.\n".into(),
                        front_matter,
                        ..NewDocument::default()
                    },
                )?;
            }
        }
        Ok(())
    })
    .await
}

/// The rows of the Overview panel `class` (`ov-attention`, `ov-starred`,
/// `ov-viewed`): each row's document ID.
fn panel_ids(body: &str, class: &str) -> Vec<String> {
    let Some(at) = body.find(&format!("class=\"ov-panel {class}\"")) else {
        return Vec::new();
    };
    let rest = &body[at..];
    let end = rest.find("</section>").unwrap_or(rest.len());
    rest[..end]
        .split("<code>")
        .skip(1)
        .filter_map(|part| part.split("</code>").next())
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn the_overview_under_a_set_shows_only_its_projects() -> TestResult<()> {
    let (server, initial) = start_overview_leak().await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    // O1 to O9: nothing names the project outside the set.
    assert_no_leak(&page.body, "the Overview")?;
    // O1: the inside project's AGENTS.md notice only.
    assert!(
        page.body.contains("href=\"/admin/projects/aa-inside\""),
        "{}",
        page.body
    );
    // O2, O3: two lit inside, so two rows and no "View more…" though six
    // more are lit outside.
    assert_eq!(panel_ids(&page.body, "ov-attention"), ["AAI-1", "AAI-5"]);
    assert!(
        !page.body.contains("attention=1\">View more"),
        "{}",
        page.body
    );
    // O4, O5: the star inside, though the one outside is as new.
    assert_eq!(panel_ids(&page.body, "ov-starred"), ["AAI-2"]);
    assert!(!page.body.contains("/admin/documents?starred=1\">View more"));
    // O6: the view inside only.
    assert_eq!(panel_ids(&page.body, "ov-viewed"), ["AAI-3"]);
    // O7: the Projects table.
    assert!(page.body.contains("/admin/archive?project=aa-inside"));
    // O8: no Recent activity; O9: the hash, not the last change.
    assert!(!page.body.contains("Recent activity"), "{}", page.body);
    assert!(!page.body.contains("Last change"), "{}", page.body);
    assert!(page.body.contains("class=\"hash\""));
    // An unstar's reply keeps to the set too (JD-156 AMD01-REQ-06).
    let panels = unstar_in_place(
        &server,
        (&cookie, &csrf),
        "AAI-2",
        Some(&page_set(&page.body)?),
    )
    .await?;
    assert_eq!(panels.status, 200, "{}", panels.body);
    assert_no_leak(&panels.body, "the unstar's reply")?;
    assert!(!panels.body.contains("ov-starred"), "{}", panels.body);
    assert_eq!(panel_ids(&panels.body, "ov-viewed"), ["AAI-3"]);
    server.stop().await
}

#[tokio::test]
async fn the_overview_under_all_projects_is_as_before() -> TestResult<()> {
    let (server, initial) = start_overview_leak().await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let to = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(to.status, 303);
    let page = server.get("/admin/", Some(&cookie)).await?;
    for word in [OUT_NAME, OUT_TITLE, "Recent activity", "Last change"] {
        assert!(page.body.contains(word), "{word}: {}", page.body);
    }
    assert_eq!(panel_ids(&page.body, "ov-attention").len(), 5);
    assert!(page.body.contains("attention=1\">View more"));
    assert_eq!(panel_ids(&page.body, "ov-starred"), ["AAI-2", "ZZO-2"]);
    assert_eq!(panel_ids(&page.body, "ov-viewed"), ["AAI-3", "ZZO-3"]);
    // An admin token's session sees every project too.
    let admin = server.login().await?;
    let page = server.get("/admin/", Some(&admin)).await?;
    assert!(page.body.contains(OUT_NAME) && page.body.contains("Recent activity"));
    server.stop().await
}

/// The Documents rows' IDs (`<code>` in the results' table body).
fn document_rows(body: &str) -> Vec<String> {
    let body = main_part(body);
    let Some(at) = body.find("<tbody") else {
        return Vec::new();
    };
    let rest = &body[at..];
    let end = rest.find("</tbody>").unwrap_or(rest.len());
    rest[..end]
        .split("<code>")
        .skip(1)
        .filter_map(|part| part.split("</code>").next())
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn documents_under_a_set_shows_only_its_projects() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    // D1 to D4: the picker, the count, paging and rows, in each order.
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "Documents")?;
    let mut rows = document_rows(&page.body);
    rows.sort();
    assert_eq!(rows, ["AAI-1", "AAI-2", "AAI-3"], "{}", page.body);
    assert!(
        page.body.contains("3 live documents match"),
        "{}",
        page.body
    );
    let token = page_set(&page.body)?;
    // The filter form carries the token; the header links too.
    assert!(page.body.contains(&format!(
        "<input type=\"hidden\" name=\"set\" value=\"{token}\">"
    )));
    assert!(
        page.body.contains(&format!(
            "href=\"/admin/documents?sort=title&#38;set={token}\""
        )),
        "{}",
        page.body
    );
    // D2: the one project in view.
    let one = server
        .get("/admin/documents?project=aa-inside", Some(&cookie))
        .await?;
    assert!(
        one.body.contains("Inside works <code>AAI</code>, 3 live"),
        "{}",
        one.body
    );
    // D5: the fragment, with the page's token, and only starred.
    for (path, want) in [
        (
            format!("/admin/documents?set={token}"),
            vec!["AAI-1", "AAI-2", "AAI-3"],
        ),
        (
            format!("/admin/documents?starred=1&set={token}"),
            vec!["AAI-2"],
        ),
        (
            format!("/admin/documents?sort=title&dir=desc&set={token}"),
            vec!["AAI-3", "AAI-2", "AAI-1"],
        ),
    ] {
        let reply = server.send("GET", &path, &htmx(&cookie), "").await?;
        assert_eq!(reply.status, 200, "{path}");
        assert_no_leak(&reply.body, &path)?;
        let mut rows = document_rows(&reply.body);
        let mut want: Vec<String> = want.into_iter().map(str::to_owned).collect();
        if !path.contains("sort=") {
            rows.sort();
            want.sort();
        }
        assert_eq!(rows, want, "{path}: {}", reply.body);
    }
    // The neutral page, and the 400 page for no project at all.
    let neutral = server
        .get("/admin/documents?project=zz-outside", Some(&cookie))
        .await?;
    assert_eq!(neutral.status, 200);
    assert_no_leak(&neutral.body, "the neutral page")?;
    assert!(neutral.body.contains("<h1>Outside your project set</h1>"));
    let unknown = server
        .get("/admin/documents?project=nowhere", Some(&cookie))
        .await?;
    assert_eq!(unknown.status, 400);
    server.stop().await
}

#[tokio::test]
async fn documents_later_requests_get_the_reload_notice_when_the_set_changed() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    // No key from a signed-in user's page is a change.
    let bare = server
        .send("GET", "/admin/documents", &htmx(&cookie), "")
        .await?;
    assert!(bare.body.contains("data-set-changed"), "{}", bare.body);
    let to = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/documents")],
        )
        .await?;
    assert_eq!(to.status, 303);
    for path in [
        format!("/admin/documents?set={token}"),
        format!("/admin/documents?project=zz-outside&set={token}"),
    ] {
        let reply = server.send("GET", &path, &htmx(&cookie), "").await?;
        assert_eq!(reply.status, 200, "{path}");
        assert!(
            reply.body.contains("data-set-changed"),
            "{path}: {}",
            reply.body
        );
        assert!(!reply.body.contains(IN_TITLE) && !reply.body.contains(OUT_TITLE));
    }
    // Under All Projects, every project, as before.
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    assert_eq!(document_rows(&page.body).len(), 6, "{}", page.body);
    let all = server
        .send("GET", "/admin/documents?set=all", &htmx(&cookie), "")
        .await?;
    assert_eq!(document_rows(&all.body).len(), 6, "{}", all.body);
    // An admin token's session: every project, and `set` refused.
    let admin = server.login().await?;
    let page = server.get("/admin/documents", Some(&admin)).await?;
    assert_eq!(document_rows(&page.body).len(), 6);
    assert!(!page.body.contains("name=\"set\""));
    let refused = server
        .send("GET", "/admin/documents?set=all", &htmx(&admin), "")
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn documents_under_an_empty_set_lists_nothing_and_says_why() -> TestResult<()> {
    let (server, initial) = start_leak(&[]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "the empty Documents")?;
    assert_eq!(document_rows(&page.body), Vec::<String>::new());
    assert!(
        page.body.contains("This set has no projects."),
        "{}",
        page.body
    );
    let token = page_set(&page.body)?;
    let reply = server
        .send(
            "GET",
            &format!("/admin/documents?starred=1&set={token}"),
            &htmx(&cookie),
            "",
        )
        .await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(document_rows(&reply.body), Vec::<String>::new());
    assert!(reply.body.contains("This set has no projects."));
    server.stop().await
}

// --- JD-100 STEP-10: full filters on Search ---------------------------------------

/// Three projects (`alpha`, `beta`, `gamma`), each with a `plans` document
/// (`draft`) and a `notes` one (`approved`, `x_state: planned`), all holding
/// the word "walrus".
fn search_filters_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    let actor = Actor::new("laptop-key", "claude-code");
    for (name, key) in [("alpha", "AL"), ("beta", "BE"), ("gamma", "GA")] {
        store.add_project(name, key, None)?;
        for (doc_type, status) in [("plans", "draft"), ("notes", "approved")] {
            let mut front_matter = joedocs::document::front_matter::Fields::new();
            front_matter.insert(
                "x_state".to_owned(),
                serde_json::Value::String("planned".to_owned()),
            );
            store.create(
                &actor,
                NewDocument {
                    project: name.into(),
                    doc_type: Some(doc_type.into()),
                    status: Some(status.into()),
                    title: format!("{name} {doc_type}"),
                    content: "A walrus.\n".into(),
                    front_matter,
                    ..NewDocument::default()
                },
            )?;
        }
    }
    Ok(())
}

/// A page's hits, sorted.
fn sorted_hits(body: &str) -> Vec<String> {
    let mut hits = page_hits(body);
    hits.sort();
    hits
}

#[tokio::test]
async fn search_filters_by_several_projects_types_and_statuses() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    for (path, want) in [
        (
            "/admin/search?q=walrus",
            &["AL-1", "AL-2", "BE-1", "BE-2", "GA-1", "GA-2"][..],
        ),
        (
            "/admin/search?q=walrus&project=alpha,beta",
            &["AL-1", "AL-2", "BE-1", "BE-2"],
        ),
        // Repeated keys are read too.
        (
            "/admin/search?q=walrus&project=alpha&project=gamma",
            &["AL-1", "AL-2", "GA-1", "GA-2"],
        ),
        (
            "/admin/search?q=walrus&project=beta&type=plans,notes",
            &["BE-1", "BE-2"],
        ),
        (
            "/admin/search?q=walrus&type=notes",
            &["AL-2", "BE-2", "GA-2"],
        ),
        (
            "/admin/search?q=walrus&status=draft,approved&project=gamma",
            &["GA-1", "GA-2"],
        ),
        (
            "/admin/search?q=walrus&status=draft&project=alpha,gamma",
            &["AL-1", "GA-1"],
        ),
        // Without words, filters alone.
        (
            "/admin/search?project=alpha,beta&type=plans",
            &["AL-1", "BE-1"],
        ),
        (
            "/admin/search?project=alpha&filter=x_state%3Dplanned",
            &["AL-1", "AL-2"],
        ),
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_eq!(sorted_hits(&page.body), want, "{path}");
    }
    // The next page keeps the lists in the comma form.
    let first = server
        .get(
            "/admin/search?q=walrus&project=alpha,beta&limit=1",
            Some(&cookie),
        )
        .await?;
    assert!(
        first.body.contains(
            "href=\"/admin/search?q=walrus&#38;project=alpha,beta&#38;start=2&#38;limit=1\""
        ),
        "{}",
        first.body
    );
    // A status given twice is refused, as on the command line.
    let twice = server
        .get(
            "/admin/search?status=draft,approved&filter=status%3Ddone",
            Some(&cookie),
        )
        .await?;
    assert_eq!(twice.status, 400, "{}", twice.body);
    assert!(twice.body.contains("given twice"), "{}", twice.body);
    server.stop().await
}

#[tokio::test]
async fn search_refuses_unknown_projects_types_and_statuses() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    for (path, named) in [
        ("/admin/search?project=alpha,nope", "project: nope"),
        ("/admin/search?q=walrus&type=wombats", "type: wombats"),
        ("/admin/search?status=sleepy", "status: sleepy"),
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 400, "{path}: {}", page.body);
        assert!(
            page.body.contains("The Search page&#39;s address")
                || page.body.contains("The Search page's address"),
            "{path}: {}",
            page.body
        );
        assert!(page.body.contains(named), "{path}: {}", page.body);
    }
    server.stop().await
}

#[tokio::test]
async fn search_has_the_filter_parts_and_chips() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    let page = server
        .get(
            "/admin/search?q=walrus&project=alpha,beta&type=notes&status=approved&filter=x_state%3Dplanned",
            Some(&cookie),
        )
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let body = &page.body;
    let page_tags = tags(body);
    let form = page_tags
        .iter()
        .find(|t| t.name == "form" && t.get("data-filter-form").is_some())
        .ok_or("no filter form")?;
    // The comma form for the address, as Documents.
    assert!(form.get("data-filter-address").is_some(), "{body}");
    for group in ["project", "type", "status"] {
        assert!(
            body.contains(&format!("data-filter-group=\"{group}\"")),
            "{group}: {body}"
        );
        let lit: Vec<&str> = page_tags
            .iter()
            .filter(|t| t.name == "input" && t.get("name") == Some(group))
            .filter(|t| t.get("type") == Some("checkbox") && t.get("checked").is_some())
            .filter_map(|t| t.get("value"))
            .collect();
        let want: &[&str] = match group {
            "project" => &["alpha", "beta"],
            "type" => &["notes"],
            _ => &["approved"],
        };
        assert_eq!(lit, want, "{group}");
    }
    // No select or one-choice picker is left.
    assert!(!page_tags.iter().any(|t| t.name == "select"));
    assert!(!body.contains("data-picker-single"));
    // The chips, with Clear all; the front matter filters are chips too.
    for needle in [
        "data-filter-chips",
        "data-filter-clear",
        "data-filter-count",
    ] {
        assert!(body.contains(needle), "{needle}");
    }
    let chipped: Vec<&str> = page_tags
        .iter()
        .filter(|t| t.get("data-filter-chip").is_some())
        .filter_map(|t| t.get("name"))
        .collect();
    assert_eq!(chipped, ["filter", "filter", "filters"], "{body}");
    // No View menu: Search sorts by relevance.
    assert!(!body.contains("data-view-menu"));
    server.stop().await
}

// --- JD-168 STEP-04: filters in the text on the Search page ----------------------

/// The Search page's results region for the query string `query`, as the
/// browser asks for it while someone types.
async fn typed_search(server: &Server, cookie: &str, query: &str) -> TestResult<Reply> {
    server
        .send("GET", &format!("/admin/search?{query}"), &htmx(cookie), "")
        .await
}

#[tokio::test]
async fn search_says_what_the_text_narrowed() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    for (query, line, want) in [
        (
            "q=type:plans+walrus",
            "type plans",
            &["AL-1", "BE-1", "GA-1"][..],
        ),
        (
            "q=status:approved+type:plans,Notes",
            "type plans or notes, status approved",
            &["AL-2", "BE-2", "GA-2"],
        ),
        (
            "q=-status:draft+type:plans+type:notes+-project:gamma",
            "type plans or notes, not status draft, not project gamma",
            &["AL-2", "BE-2"],
        ),
        ("q=TAGS:Web", "tag Web", &[]),
        // Beside the page's own filters, both hold.
        ("q=type:notes+walrus&project=alpha", "type notes", &["AL-2"]),
        (
            "q=type:notes&type=notes,plans",
            "type notes",
            &["AL-2", "BE-2", "GA-2"],
        ),
    ] {
        let page = server
            .get(&format!("/admin/search?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert_eq!(sorted_hits(&page.body), want, "{query}");
        let line = format!("<p class=\"hint from-text\">From your text: {line}</p>");
        assert!(page.body.contains(&line), "{query}: {}", page.body);
        // The page's own controls do not move.
        let types = tags(&page.body)
            .iter()
            .filter(|t| t.get("name") == Some("type") && t.get("checked").is_some())
            .count();
        assert_eq!(types, usize::from(query.contains("&type=")) * 2, "{query}");
    }
    // The words themselves narrow nothing.
    for query in [
        "q=walrus",
        "q=%22type:plans%22",
        "q=type:+plans",
        "type=plans",
    ] {
        let page = server
            .get(&format!("/admin/search?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert!(!page.body.contains("From your text"), "{query}");
    }
    server.stop().await
}

#[tokio::test]
async fn search_says_which_filters_leave_nothing() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    for (query, reason) in [
        (
            "q=type:plans&type=ideas",
            "Your text asks for plans and the Types filter for ideas.",
        ),
        (
            "q=type:plans,notes+walrus&type=ideas,issues",
            "Your text asks for plans or notes and the Types filter for ideas or issues.",
        ),
        (
            "q=status:done&status=draft",
            "Your text asks for done and the Statuses filter for draft.",
        ),
        (
            "q=project:beta&project=alpha",
            "Your text asks for beta and the Projects filter for alpha.",
        ),
        (
            "q=type:plans+-type:plans",
            "Your text asks for plans and leaves plans out.",
        ),
        (
            "q=tag:web,mcp+-tag:MCP,web",
            "Your text asks for web or mcp and leaves MCP and web out.",
        ),
        (
            "q=-type:plans,notes&type=plans",
            "Your text leaves plans out and the Types filter asks for plans.",
        ),
    ] {
        for reply in [
            server
                .get(&format!("/admin/search?{query}"), Some(&cookie))
                .await?,
            typed_search(&server, &cookie, query).await?,
        ] {
            assert_eq!(reply.status, 200, "{query}: {}", reply.body);
            assert_eq!(page_hits(&reply.body), Vec::<String>::new(), "{query}");
            let shown = format!("<p class=\"empty\">{reason}</p>");
            assert!(reply.body.contains(&shown), "{query}: {}", reply.body);
            assert!(!reply.body.contains("Nothing matches"), "{query}");
        }
    }
    // Filters that agree, with words nothing has.
    for query in ["q=type:plans+wombat&type=plans", "q=tag:nobody"] {
        let page = server
            .get(&format!("/admin/search?{query}"), Some(&cookie))
            .await?;
        assert!(page.body.contains("Nothing matches"), "{query}");
    }
    server.stop().await
}

/// Typed, an unfinished or unknown value is a hint, which is no refusal;
/// opened, its address is refused (JD-168 D-16).
#[tokio::test]
async fn search_hints_while_a_filter_is_typed_and_refuses_its_address() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    let hint_of = |body: &str| -> Option<String> {
        let (_, rest) = body.split_once("<p class=\"empty\" data-announcement>")?;
        rest.split_once("</p>").map(|(hint, _)| hint.to_owned())
    };
    let mut hints = 0;
    for text in [
        "type:plans walrus",
        "-status:done walrus",
        "-tags:web",
        "walrus -project:alpha,beta",
        "type:plans OR type:notes",
        "status:in-progress",
        "tag:v0.7",
    ] {
        for (end, _) in text.char_indices().skip(1).chain([(text.len(), ' ')]) {
            let typed = &text[..end];
            let query = form_urlencoded::Serializer::new(String::new())
                .append_pair("q", typed)
                .finish();
            let before = server.audit()?.len();
            let reply = typed_search(&server, &cookie, &query).await?;
            assert_eq!(reply.status, 200, "{typed}: {}", reply.body);
            if hint_of(&reply.body).is_some() {
                hints += 1;
                assert_eq!(server.audit()?.len(), before, "{typed}: audited");
            } else {
                assert_eq!(only_row_since(&server, before)?.1, "ok", "{typed}");
            }
            assert!(
                !reply.body.contains("role=\"alert\"") && !reply.body.contains("error"),
                "{typed}: {}",
                reply.body
            );
        }
    }
    assert!(hints > 20, "{hints} hints");

    for (query, message) in [
        (
            "q=type:pla",
            "o type &#34;pla&#34;; did you mean plans? Types: home, plans, ",
        ),
        (
            "q=project:nope",
            "o project &#34;nope&#34;. Projects: alpha, beta, gamma. To search for the words, put \
             &#34;project:nope&#34; in quotes",
        ),
        ("q=tag:v0.7", "o tag can be &#34;v0.7&#34;: tags "),
        ("q=walrus+OR+type:plans", "OR cannot join type:plans with"),
    ] {
        // Each message without its first letter, which the hint writes large.
        let before = server.audit()?.len();
        let typed = typed_search(&server, &cookie, query).await?;
        let hint = hint_of(&typed.body).unwrap_or_default();
        assert!(hint.contains(message), "{query}: {}", typed.body);
        assert!(!hint.contains("invalid query"), "{query}: {hint}");
        assert!(hint.starts_with(char::is_uppercase), "{query}: {hint}");
        assert_eq!(server.audit()?.len(), before, "{query}");

        let opened = server
            .get(&format!("/admin/search?{query}"), Some(&cookie))
            .await?;
        assert_eq!(opened.status, 400, "{query}: {}", opened.body);
        assert!(opened.body.contains(message), "{query}: {}", opened.body);
        assert!(opened.body.contains("role=\"alert\""), "{query}");
        assert_eq!(only_row_since(&server, before)?.1, "invalid_argument");
    }
    server.stop().await
}

#[tokio::test]
async fn search_lists_the_values_of_a_prefix_with_none_yet() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    for (query, values) in [
        ("q=type:", Some("Types: home, plans, ideas, ")),
        ("q=walrus+-Status:", Some("Statuses: draft, review, ")),
        ("q=-status:", Some("Statuses: draft, review, ")),
        ("q=project:", Some("Projects: alpha, beta, gamma<")),
        ("q=project:,", Some("Projects: alpha, beta, gamma<")),
        // Any tag may be one; and these are words.
        ("q=tag:", None),
        ("q=type:+walrus", None),
        ("q=%22type:", None),
        ("q=type:plans", None),
    ] {
        let typed = typed_search(&server, &cookie, query).await?;
        assert_eq!(typed.status, 200, "{query}: {}", typed.body);
        match values {
            Some(values) => assert!(
                typed
                    .body
                    .contains(&format!("<p class=\"hint filter-values\">{values}")),
                "{query}: {}",
                typed.body
            ),
            None => assert!(!typed.body.contains("filter-values"), "{query}"),
        }
    }
    server.stop().await
}

/// A project outside the set is named only when it was typed whole, and
/// then said to be outside; it is never offered.
#[tokio::test]
async fn search_filters_in_the_text_keep_to_the_project_set() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/search", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    for query in [
        "q=project:",
        "q=project:zz-",
        "q=project:zz-outsid",
        "q=-project:nope",
    ] {
        let typed = typed_search(&server, &cookie, &format!("{query}&set={token}")).await?;
        assert_eq!(typed.status, 200, "{query}: {}", typed.body);
        assert!(typed.body.contains("Projects: aa-inside"), "{query}");
        for word in [OUT_KEY, OUT_PROJECT_TITLE, OUT_TITLE] {
            assert!(!typed.body.contains(word), "{query}: {}", typed.body);
        }
        assert!(!typed.body.contains("mean zz"), "{query}: {}", typed.body);
    }
    for (query, hits) in [
        (format!("project:{OUT_NAME}"), 0),
        (format!("one+project:{OUT_NAME}"), 0),
        (format!("one+project:{OUT_NAME},{IN_NAME}"), 3),
        (format!("one+-project:{OUT_NAME}"), 3),
    ] {
        let page = server
            .get(&format!("/admin/search?q={query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert_eq!(page_hits(&page.body).len(), hits, "{query}");
        assert_eq!(
            page.body
                .contains("<p class=\"empty\">zz-outside is not in your project set.</p>"),
            hits == 0,
            "{query}: {}",
            page.body
        );
    }
    server.stop().await
}

// --- JD-100 STEP-11: Search under a set ------------------------------------------

#[tokio::test]
async fn search_under_a_set_finds_only_its_projects() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    // S1 to S3: the picker, hits, count and paging; every document's body
    // holds "one". The top bar's search box asks this same address.
    let page = server
        .get("/admin/search?q=one&limit=2", Some(&cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "Search")?;
    assert!(page.body.contains("1 to 2 of 3 matches"), "{}", page.body);
    assert!(page.body.contains("value=\"aa-inside\""));
    let token = page_set(&page.body)?;
    assert!(page.body.contains(&format!(
        "<input type=\"hidden\" name=\"set\" value=\"{token}\">"
    )));
    assert!(
        page.body.contains(&format!(
            "href=\"/admin/search?q=one&#38;start=3&#38;limit=2&#38;set={token}\""
        )),
        "{}",
        page.body
    );
    // S4: the fragment, with the page's token; filters alone too.
    for path in [
        format!("/admin/search?q=one&set={token}"),
        format!("/admin/search?type=plans&set={token}"),
        format!("/admin/search?q=one&project=aa-inside&set={token}"),
    ] {
        let reply = server.send("GET", &path, &htmx(&cookie), "").await?;
        assert_eq!(reply.status, 200, "{path}: {}", reply.body);
        assert_no_leak(&reply.body, &path)?;
        assert_eq!(
            sorted_hits(&reply.body),
            ["AAI-1", "AAI-2", "AAI-3"],
            "{path}"
        );
    }
    // The neutral page, and the 400 page for no project at all.
    let neutral = server
        .get("/admin/search?q=one&project=zz-outside", Some(&cookie))
        .await?;
    assert_eq!(neutral.status, 200);
    assert_no_leak(&neutral.body, "the neutral page")?;
    assert!(neutral.body.contains("<h1>Outside your project set</h1>"));
    let unknown = server
        .get("/admin/search?project=nowhere", Some(&cookie))
        .await?;
    assert_eq!(unknown.status, 400);
    server.stop().await
}

#[tokio::test]
async fn search_under_a_set_keeps_the_exact_id_path() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    // S5: a live document outside the set opens, as its own address does.
    let full = server.get("/admin/search?q=ZZO-1", Some(&cookie)).await?;
    assert_eq!(full.status, 303, "{}", full.body);
    assert_eq!(full.header("location"), Some("/admin/documents/ZZO-1"));
    // S6: typed into the live search, it is listed.
    let page = server.get("/admin/search", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    let listed = server
        .send(
            "GET",
            &format!("/admin/search?q=ZZO-1&set={token}"),
            &htmx(&cookie),
            "",
        )
        .await?;
    assert_eq!(listed.status, 200);
    assert!(
        listed
            .body
            .contains("class=\"id-match-link\" href=\"/admin/documents/ZZO-1\""),
        "{}",
        listed.body
    );
    // S7: an archived one is said to be archived.
    let archived = server
        .send(
            "GET",
            &format!("/admin/search?q=ZZO-4&set={token}"),
            &htmx(&cookie),
            "",
        )
        .await?;
    assert!(archived.body.contains("ZZO-4"), "{}", archived.body);
    assert!(
        archived.body.contains("/admin/archive"),
        "{}",
        archived.body
    );
    server.stop().await
}

#[tokio::test]
async fn search_later_requests_get_the_reload_notice_when_the_set_changed() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/search", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    let bare = server
        .send("GET", "/admin/search?q=one", &htmx(&cookie), "")
        .await?;
    assert!(bare.body.contains("data-set-changed"), "{}", bare.body);
    let to = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/search")],
        )
        .await?;
    assert_eq!(to.status, 303);
    for path in [
        format!("/admin/search?q=one&set={token}"),
        format!("/admin/search?q=AAI-1&set={token}"),
    ] {
        let reply = server.send("GET", &path, &htmx(&cookie), "").await?;
        assert_eq!(reply.status, 200, "{path}");
        assert!(
            reply.body.contains("data-set-changed"),
            "{path}: {}",
            reply.body
        );
        assert!(!reply.body.contains(IN_TITLE) && !reply.body.contains(OUT_TITLE));
    }
    // Under All Projects, every project, as before.
    let all = server
        .send("GET", "/admin/search?q=one&set=all", &htmx(&cookie), "")
        .await?;
    assert_eq!(page_hits(&all.body).len(), 6, "{}", all.body);
    // An admin token's session: every project, and `set` refused.
    let admin = server.login().await?;
    let page = server.get("/admin/search?q=one", Some(&admin)).await?;
    assert_eq!(page_hits(&page.body).len(), 6);
    assert!(!page.body.contains("name=\"set\""));
    let refused = server
        .send("GET", "/admin/search?q=one&set=all", &htmx(&admin), "")
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn search_under_an_empty_set_finds_nothing() -> TestResult<()> {
    let (server, initial) = start_leak(&[]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/search?q=one", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "the empty Search")?;
    assert_eq!(page_hits(&page.body), Vec::<String>::new());
    assert!(
        page.body.contains("This set has no projects."),
        "{}",
        page.body
    );
    server.stop().await
}

// --- JD-100 STEP-12: full filters on Archive --------------------------------------

/// [`search_filters_fixture`] with every document archived, one minute
/// apart, in the order made: AL-1, AL-2, BE-1, BE-2, GA-1, GA-2.
fn archive_filters_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::Actor;
    search_filters_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    for id in ["AL-1", "AL-2", "BE-1", "BE-2", "GA-1", "GA-2"] {
        store.archive(&actor, id, "done with it")?;
    }
    Ok(())
}

/// The Archive's rows, in order.
fn archive_rows(body: &str) -> Vec<String> {
    body.split("data-archived=\"")
        .skip(1)
        .filter_map(|part| part.split('"').next())
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn archive_filters_by_several_projects_and_types_and_sorts() -> TestResult<()> {
    let server = start_full(|_| {}, archive_filters_fixture).await?;
    let cookie = server.login().await?;
    for (path, want) in [
        (
            "/admin/archive?project=alpha,beta",
            &["AL-1", "AL-2", "BE-1", "BE-2"][..],
        ),
        (
            "/admin/archive?project=alpha&project=gamma",
            &["AL-1", "AL-2", "GA-1", "GA-2"],
        ),
        ("/admin/archive?type=notes", &["AL-2", "BE-2", "GA-2"]),
        (
            "/admin/archive?project=beta,gamma&type=plans,notes",
            &["BE-1", "BE-2", "GA-1", "GA-2"],
        ),
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let mut rows = archive_rows(&page.body);
        rows.sort();
        assert_eq!(rows, want, "{path}");
    }
    // The View menu's sorts and orders; the default is newest archived
    // first. Every document is archived at the fixture's one clock time,
    // so the archived order falls back to the store's (project, newest).
    for (query, want) in [
        (
            "project=alpha,beta&sort=id",
            ["AL-1", "AL-2", "BE-1", "BE-2"],
        ),
        (
            "project=alpha,beta&sort=id&dir=desc",
            ["BE-2", "BE-1", "AL-2", "AL-1"],
        ),
        (
            "project=alpha,beta&sort=title",
            ["AL-2", "AL-1", "BE-2", "BE-1"],
        ),
        (
            "project=alpha,beta&sort=project&dir=desc",
            ["BE-2", "BE-1", "AL-2", "AL-1"],
        ),
    ] {
        let page = server
            .get(&format!("/admin/archive?{query}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{query}: {}", page.body);
        assert_eq!(archive_rows(&page.body), want, "{query}");
    }
    // The fragment, as the filter parts ask for it.
    let fragment = server
        .send(
            "GET",
            "/admin/archive?type=plans&sort=id",
            &htmx(&cookie),
            "",
        )
        .await?;
    assert_eq!(archive_rows(&fragment.body), ["AL-1", "BE-1", "GA-1"]);
    assert!(!fragment.body.contains("<html"));
    // Restore still works from a filtered view.
    let csrf = server.csrf(&cookie).await?;
    let restored = server
        .post_form("/admin/archive/BE-1/restore", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);
    let after = server
        .get("/admin/archive?project=beta", Some(&cookie))
        .await?;
    assert_eq!(archive_rows(&after.body), ["BE-2"]);
    server.stop().await
}

#[tokio::test]
async fn archive_refuses_unknown_values_and_has_the_filter_parts() -> TestResult<()> {
    let server = start_full(|_| {}, archive_filters_fixture).await?;
    let cookie = server.login().await?;
    for (path, named) in [
        ("/admin/archive?project=alpha,nope", "project: nope"),
        ("/admin/archive?type=wombats", "type: wombats"),
        ("/admin/archive?sort=size", "sort: size"),
        ("/admin/archive?dir=up", "dir: up"),
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 400, "{path}: {}", page.body);
        assert!(page.body.contains(named), "{path}: {}", page.body);
    }
    let page = server
        .get(
            "/admin/archive?project=alpha,beta&type=notes&sort=title&dir=asc",
            Some(&cookie),
        )
        .await?;
    let body = &page.body;
    let page_tags = tags(body);
    let form = page_tags
        .iter()
        .find(|t| t.name == "form" && t.get("data-filter-form").is_some())
        .ok_or("no filter form")?;
    assert_eq!(form.get("data-filter-address"), Some("archived desc"));
    for (group, want) in [("project", &["alpha", "beta"][..]), ("type", &["notes"])] {
        let lit: Vec<&str> = page_tags
            .iter()
            .filter(|t| t.name == "input" && t.get("name") == Some(group))
            .filter(|t| t.get("type") == Some("checkbox") && t.get("checked").is_some())
            .filter_map(|t| t.get("value"))
            .collect();
        assert_eq!(lit, want, "{group}");
    }
    for needle in ["data-filter-chips", "data-filter-clear", "data-view-menu"] {
        assert!(body.contains(needle), "{needle}");
    }
    // The View menu holds the order asked for.
    let sort = page_tags
        .iter()
        .find(|t| t.name == "option" && t.get("selected").is_some())
        .and_then(|t| t.get("value"));
    assert_eq!(sort, Some("title"));
    assert!(body.contains("value=\"asc\" checked"), "{body}");
    assert!(
        !page_tags
            .iter()
            .any(|t| t.get("data-picker-single").is_some())
    );
    server.stop().await
}

// --- JD-100 STEP-13: Archive under a set -----------------------------------------

#[tokio::test]
async fn archive_under_a_set_shows_only_its_projects() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    // A1 and A2: the picker and the rows.
    let page = server.get("/admin/archive", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "Archive")?;
    assert_eq!(archive_rows(&page.body), ["AAI-4"]);
    assert!(page.body.contains("value=\"aa-inside\""));
    let token = page_set(&page.body)?;
    assert!(page.body.contains(&format!(
        "<input type=\"hidden\" name=\"set\" value=\"{token}\">"
    )));
    // A3: the fragment, with the page's token, whatever the filters.
    for path in [
        format!("/admin/archive?set={token}"),
        format!("/admin/archive?type=plans&sort=project&set={token}"),
        format!("/admin/archive?project=aa-inside&set={token}"),
    ] {
        let reply = server.send("GET", &path, &htmx(&cookie), "").await?;
        assert_eq!(reply.status, 200, "{path}: {}", reply.body);
        assert_no_leak(&reply.body, &path)?;
        assert_eq!(archive_rows(&reply.body), ["AAI-4"], "{path}");
    }
    // The neutral page for a project outside the set; the 400 page for no
    // project at all.
    let neutral = server
        .get("/admin/archive?project=zz-outside", Some(&cookie))
        .await?;
    assert_eq!(neutral.status, 200);
    assert_no_leak(&neutral.body, "the neutral page")?;
    assert!(neutral.body.contains("<h1>Outside your project set</h1>"));
    let unknown = server
        .get("/admin/archive?project=nowhere", Some(&cookie))
        .await?;
    assert_eq!(unknown.status, 400);
    server.stop().await
}

#[tokio::test]
async fn archive_later_requests_get_the_reload_notice_when_the_set_changed() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/archive", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    let bare = server
        .send("GET", "/admin/archive?type=plans", &htmx(&cookie), "")
        .await?;
    assert!(bare.body.contains("data-set-changed"), "{}", bare.body);
    let outside = server
        .send(
            "GET",
            &format!("/admin/archive?project=zz-outside&set={token}"),
            &htmx(&cookie),
            "",
        )
        .await?;
    assert!(outside.body.contains("data-set-changed"));
    assert_no_leak(&outside.body, "an outside fragment")?;
    let to = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/archive")],
        )
        .await?;
    assert_eq!(to.status, 303);
    let stale = server
        .send(
            "GET",
            &format!("/admin/archive?set={token}"),
            &htmx(&cookie),
            "",
        )
        .await?;
    assert_eq!(stale.status, 200);
    assert!(stale.body.contains("data-set-changed"), "{}", stale.body);
    assert_eq!(archive_rows(&stale.body), Vec::<String>::new());
    // Under All Projects, every project, as before.
    let all = server
        .send("GET", "/admin/archive?set=all", &htmx(&cookie), "")
        .await?;
    assert_eq!(archive_rows(&all.body).len(), 2, "{}", all.body);
    // An admin token's session: every project, and `set` refused.
    let admin = server.login().await?;
    let page = server.get("/admin/archive", Some(&admin)).await?;
    assert_eq!(archive_rows(&page.body).len(), 2);
    assert!(!page.body.contains("name=\"set\""));
    let refused = server
        .send("GET", "/admin/archive?set=all", &htmx(&admin), "")
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn archive_under_an_empty_set_shows_nothing() -> TestResult<()> {
    let (server, initial) = start_leak(&[]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/archive", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_no_leak(&page.body, "the empty Archive")?;
    assert_eq!(archive_rows(&page.body), Vec::<String>::new());
    assert!(
        page.body.contains("This set has no projects."),
        "{}",
        page.body
    );
    server.stop().await
}

// --- JD-100 STEP-14: what a set does not cover ----------------------------------

#[tokio::test]
async fn a_set_does_not_cover_a_documents_own_address_or_the_admin_pages() -> TestResult<()> {
    let (server, initial) = start_leak_with(&[IN_NAME], |store| {
        let actor = joedocs::store::Actor::new("laptop-key", "claude-code");
        store.append(&actor, "ZZO-1", "A second line.\n", Some(1), None)?;
        Ok(())
    })
    .await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    // A document outside the set opens by its address, with its history,
    // a diff, its download and its print view (REQ-18).
    for (path, shows) in [
        ("/admin/documents/ZZO-1", OUT_TITLE),
        ("/admin/documents/ZZO-1/history", OUT_TITLE),
        ("/admin/documents/ZZO-1/diff?from=1&to=2", "A second line."),
        ("/admin/documents/ZZO-1/download", OUT_TITLE),
        ("/admin/documents/ZZO-1/print", OUT_TITLE),
        // Its project's page (D-03).
        ("/admin/projects/zz-outside", OUT_PROJECT_TITLE),
        // The pages that list every project.
        ("/admin/projects", OUT_NAME),
        ("/admin/keys", OUT_NAME),
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert!(page.body.contains(shows), "{path} shows {shows}");
        assert!(!page.body.contains("Outside your project set"), "{path}");
    }
    // Audit lists what was done to a project outside the set (it has no
    // project column; a set filters none of its entries).
    let retitled = server
        .post_form(
            "/admin/projects/zz-outside/title",
            &cookie,
            Some(&csrf),
            &[("title", "Outside, renamed")],
        )
        .await?;
    assert_eq!(retitled.status, 303, "{}", retitled.body);
    let audit = server.get("/admin/audit", Some(&cookie)).await?;
    assert_eq!(audit.status, 200);
    assert!(
        audit.body.contains("admin:projects.title"),
        "{}",
        audit.body
    );
    // Users and Maintenance show no projects, and are as they were.
    for path in ["/admin/users", "/admin/maintenance"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        assert!(!page.body.contains("Outside your project set"), "{path}");
    }
    // The markup carries the set's ID for the scripts, never its name.
    let board = server.get("/admin/board", Some(&cookie)).await?;
    let token = page_set(&board.body)?;
    let (id, fingerprint) = token.split_once('.').ok_or("no fingerprint")?;
    assert!(id.starts_with('s') && id.len() == 13, "{token}");
    assert_eq!(fingerprint.len(), 16, "{token}");
    assert!(!token.contains("Inside"), "{token}");
    server.stop().await
}

// --- Suggestions under the top bar's search box (JD-112 STEP-07) -------------

/// `GET /admin/search/suggest?q=` for `query`, percent-encoded, with the
/// set token a page shown now carries, as the script sends it (none for
/// an admin token's session or a signed-out request).
async fn suggest(server: &Server, cookie: Option<&str>, query: &str) -> TestResult<Reply> {
    let set = match cookie {
        Some(cookie) => page_set(&server.get("/admin/", Some(cookie)).await?.body).ok(),
        None => None,
    };
    suggest_with(server, cookie, set.as_deref(), query).await
}

/// `GET /admin/search/suggest?q=` for `query`, with `set` as sent.
async fn suggest_with(
    server: &Server,
    cookie: Option<&str>,
    set: Option<&str>,
    query: &str,
) -> TestResult<Reply> {
    let mut address = form_urlencoded::Serializer::new(String::new());
    address.append_pair("q", query);
    if let Some(set) = set {
        address.append_pair("set", set);
    }
    server
        .get(
            &format!("/admin/search/suggest?{}", address.finish()),
            cookie,
        )
        .await
}

/// The `id` of each `role="option"` row of a suggestion list, in order, and
/// the text of each group label.
fn suggest_rows(body: &str) -> (Vec<String>, Vec<String>) {
    let options = tags(body)
        .into_iter()
        .filter(|t| t.get("role") == Some("option"))
        .filter_map(|t| t.get("data-id").map(str::to_owned))
        .collect();
    let labels = body
        .split("class=\"suggest-label\"")
        .skip(1)
        .filter_map(|rest| {
            let text = rest.split_once('>')?.1;
            Some(text.split('<').next()?.to_owned())
        })
        .collect();
    (options, labels)
}

#[tokio::test]
async fn suggestions_hold_only_the_sets_projects_and_live_documents() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    // Titles, IDs, close matches, text and body: terms, inside and outside
    // the set: nothing from outside it, and never an archived document.
    for query in [
        "quarantined",
        "quar",
        "Quarantned",
        "ZZO-1",
        "zzo-",
        "quokka ",
        "body:quokka",
        r#""the lit"#,
        "visible",
        "vole archived",
    ] {
        let reply = suggest(&server, Some(&cookie), query).await?;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
        // The query itself is echoed ("Search for ..."): not a leak.
        assert_no_leak(&reply.body.replace(query, ""), query)?;
        assert!(
            !reply.body.contains("archived</"),
            "{query}: {}",
            reply.body
        );
        assert!(!reply.body.contains("AAI-4"), "{query}: archived");
    }
    let reply = suggest(&server, Some(&cookie), "visible").await?;
    let (mut rows, labels) = suggest_rows(&reply.body);
    // Equal titles rank alike, newest first; the full search comes last.
    assert_eq!(rows.pop().as_deref(), Some("search"), "{}", reply.body);
    rows.sort();
    assert_eq!(rows, ["AAI-1", "AAI-2", "AAI-3"], "{}", reply.body);
    assert_eq!(labels, ["Titles"]);
    assert!(
        reply.body.contains("<mark>Visible</mark> vole lit"),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("href=\"/admin/documents/AAI-1\""));
    // An ID first; text rows with their snippet.
    let reply = suggest(&server, Some(&cookie), "aai-2").await?;
    assert_eq!(
        suggest_rows(&reply.body).0.first().map(String::as_str),
        Some("AAI-2")
    );
    // The matching part of the ID is marked (JD-112 AMD01-REQ-09).
    assert!(
        reply
            .body
            .contains("<code class=\"nowrap\"><mark>AAI-2</mark></code>"),
        "{}",
        reply.body
    );
    let reply = suggest(&server, Some(&cookie), r#""the lit"#).await?;
    let (rows, labels) = suggest_rows(&reply.body);
    assert_eq!(rows, ["AAI-1", "search"], "{}", reply.body);
    assert_eq!(labels, ["In the text"]);
    assert!(reply.body.contains("<mark>"), "{}", reply.body);
    server.stop().await
}

/// Filters typed in the top bar (JD-168 D-17): the suggestions keep to
/// them, alone they list the newest documents, and an unfinished one is
/// never "no match".
#[tokio::test]
async fn suggestions_keep_to_the_filters_in_the_text() -> TestResult<()> {
    let server = start_full(|_| {}, search_filters_fixture).await?;
    let cookie = server.login().await?;
    for (query, label, want) in [
        ("type:plans alpha", "Titles", &["AL-1"][..]),
        (
            "type:notes walrus ",
            "In the text",
            &["AL-2", "BE-2", "GA-2"],
        ),
        ("type:plans", "Newest", &["AL-1", "BE-1", "GA-1"]),
        (
            "-project:gamma status:approved",
            "Newest",
            &["AL-2", "BE-2"],
        ),
    ] {
        let reply = suggest(&server, Some(&cookie), query).await?;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
        let (mut rows, labels) = suggest_rows(&reply.body);
        assert_eq!(labels, [label], "{query}");
        assert_eq!(rows.pop().as_deref(), Some("search"), "{query}");
        rows.sort();
        assert_eq!(rows, want, "{query}");
        // The Search page finds the same.
        let address = form_urlencoded::Serializer::new(String::new())
            .append_pair("q", query)
            .finish();
        let page = server
            .get(&format!("/admin/search?{address}"), Some(&cookie))
            .await?;
        assert_eq!(sorted_hits(&page.body), want, "{query}");
    }
    let none = suggest(&server, Some(&cookie), "type:ideas").await?;
    assert!(none.body.contains("No documents match ‘type:ideas’"));

    for query in ["type:", "type:pla", "-ty", "project:nope alpha"] {
        let reply = suggest(&server, Some(&cookie), query).await?;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
        assert_eq!(
            suggest_rows(&reply.body),
            (vec!["search".to_owned()], Vec::new()),
            "{query}"
        );
        assert!(
            !reply.body.contains("No documents match"),
            "{query}: {}",
            reply.body
        );
        let search = format!("Search for ‘{query}’");
        assert!(reply.body.contains(&search), "{query}: {}", reply.body);
    }
    server.stop().await
}

#[tokio::test]
async fn suggestions_get_the_reload_notice_when_the_set_changed() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    let token = page_set(&page.body)?;
    let notice = |reply: &Reply, what: &str| -> TestResult<()> {
        assert_eq!(reply.status, 200, "{what}: {}", reply.body);
        assert!(
            reply.body.contains("data-set-changed"),
            "{what}: {}",
            reply.body
        );
        assert!(
            !reply.body.contains("role=\"option\""),
            "{what}: {}",
            reply.body
        );
        assert!(
            !reply.body.contains(IN_TITLE) && !reply.body.contains(OUT_TITLE),
            "{what}: {}",
            reply.body
        );
        Ok(())
    };
    // The page's own token suggests.
    let current = suggest_with(&server, Some(&cookie), Some(&token), "visible").await?;
    assert_eq!(suggest_rows(&current.body).0.len(), 4, "{}", current.body);
    assert!(!current.body.contains("data-set-changed"));
    // No token from a signed-in user's page is a change.
    let bare = suggest_with(&server, Some(&cookie), None, "visible").await?;
    notice(&bare, "no token")?;
    // The set's projects change: the page's token is old.
    let (set_id, _) = token.split_once('.').ok_or("no fingerprint")?;
    let edited = server
        .post_form(
            &format!("/admin/account/sets/{set_id}"),
            &cookie,
            Some(&csrf),
            &[
                ("name", "Inside"),
                ("project", IN_NAME),
                ("project", OUT_NAME),
            ],
        )
        .await?;
    assert_eq!(edited.status, 303, "{}", edited.body);
    for query in ["visible", "quarantined", "AAI-1", r#""the lit"#] {
        let reply = suggest_with(&server, Some(&cookie), Some(&token), query).await?;
        notice(&reply, query)?;
    }
    // Another set made active: the page's token is old too.
    let to = server
        .post_form(
            "/admin/account/project-set",
            &cookie,
            Some(&csrf),
            &[("set", "all"), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(to.status, 303);
    let stale = suggest_with(&server, Some(&cookie), Some(&token), "visible").await?;
    notice(&stale, "another set")?;
    // Under All Projects, every project, as before.
    let all = suggest_with(&server, Some(&cookie), Some("all"), "quarantined").await?;
    assert!(all.body.contains("ZZO-1"), "{}", all.body);
    // An admin token's session: suggestions without `set`, 400 with it.
    let admin = server.login().await?;
    let plain = suggest_with(&server, Some(&admin), None, "visible").await?;
    assert_eq!(plain.status, 200);
    assert!(plain.body.contains("AAI-1"), "{}", plain.body);
    let refused = suggest_with(&server, Some(&admin), Some("all"), "visible").await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn suggestions_are_a_listbox_never_cached_and_audited_only_when_refused() -> TestResult<()> {
    let (server, initial) = start_leak(&[IN_NAME]).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let audited = server.audit()?.len();
    let reply = suggest(&server, Some(&cookie), "visible").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let all = tags(&reply.body);
    let listbox = all
        .iter()
        .find(|t| t.get("role") == Some("listbox"))
        .ok_or("no listbox")?;
    assert_eq!(listbox.get("id"), Some("suggest-list"));
    assert!(listbox.get("aria-label").is_some());
    let groups: Vec<&Tag> = all
        .iter()
        .filter(|t| t.get("role") == Some("group"))
        .collect();
    assert_eq!(groups.len(), 1);
    assert!(groups[0].get("aria-labelledby").is_some());
    let options: Vec<&Tag> = all
        .iter()
        .filter(|t| t.get("role") == Some("option"))
        .collect();
    assert_eq!(options.len(), 4);
    let mut ids = std::collections::HashSet::new();
    for option in &options {
        assert!(ids.insert(option.get("id").ok_or("an option without id")?));
        assert_eq!(option.get("aria-selected"), Some("false"));
        assert!(option.get("href").is_some());
    }
    let search = options.last().ok_or("no options")?;
    assert_eq!(search.get("href"), Some("/admin/search?q=visible"));
    assert!(
        reply.body.contains("Search for ‘visible’"),
        "{}",
        reply.body
    );

    // A full word typed: the list shows it trimmed, the link as typed.
    let typed = suggest(&server, Some(&cookie), "visible ").await?;
    assert!(
        typed.body.contains("Search for ‘visible’"),
        "{}",
        typed.body
    );
    assert!(typed.body.contains("href=\"/admin/search?q=visible+\""));

    // Nothing found: the notice and the full search row, nothing else.
    let none = suggest(&server, Some(&cookie), "zebra crossing  ").await?;
    assert_eq!(none.status, 200);
    assert!(
        none.body.contains("No documents match ‘zebra crossing’"),
        "{}",
        none.body
    );
    assert_eq!(
        suggest_rows(&none.body),
        (vec!["search".to_owned()], Vec::new())
    );
    // Markup in the query is escaped.
    let hostile = suggest(&server, Some(&cookie), "<b>x</b>\"").await?;
    assert!(!hostile.body.contains("<b>x"), "{}", hostile.body);

    // Successful requests write no audit row; refused ones do.
    let written = server.audit()?.split_off(audited);
    assert!(
        written
            .iter()
            .all(|(tool, _, _)| tool != "admin:documents.suggest"),
        "{written:?}"
    );
    let long = "a".repeat(1001);
    let refused = suggest(&server, Some(&cookie), &long).await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let signed_out = suggest(&server, None, "visible").await?;
    assert_ne!(signed_out.status, 200);
    let written = server.audit()?.split_off(audited);
    let suggests: Vec<&str> = written
        .iter()
        .filter(|(tool, _, _)| tool == "admin:documents.suggest")
        .map(|(_, _, outcome)| outcome.as_str())
        .collect();
    assert_eq!(suggests.len(), 2, "{written:?}");
    assert!(suggests.contains(&"invalid_argument"), "{written:?}");
    server.stop().await
}

#[tokio::test]
async fn the_top_bar_search_box_is_a_combobox_over_the_suggestion_list() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    for path in ["/admin/", "/admin/search?q=plan", "/admin/documents"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let all = tags(&page.body);
        let input = all
            .iter()
            .find(|t| t.get("id") == Some("global-search"))
            .ok_or("no search box")?;
        assert_eq!(input.get("role"), Some("combobox"), "{path}");
        assert_eq!(input.get("aria-expanded"), Some("false"), "{path}");
        assert_eq!(input.get("aria-controls"), Some("suggest-list"), "{path}");
        assert_eq!(input.get("aria-autocomplete"), Some("list"), "{path}");
        assert_eq!(input.get("autocomplete"), Some("off"), "{path}");
        assert_eq!(input.get("aria-activedescendant"), None, "{path}");
        let list = all
            .iter()
            .find(|t| t.get("id") == Some("suggest-list"))
            .ok_or("no suggestion list")?;
        assert_eq!(list.get("role"), Some("listbox"), "{path}");
        assert!(list.get("aria-label").is_some(), "{path}");
        assert!(list.get("hidden").is_some(), "{path}: closed until asked");
        // The list sits in the search form, so it moves with the top bar.
        let form = page
            .body
            .split("class=\"topbar-search\"")
            .nth(1)
            .and_then(|rest| rest.split("</form>").next())
            .ok_or("no search form")?;
        assert!(form.contains("id=\"suggest-list\""), "{path}");
    }
    server.stop().await
}

/// The top bar's search tips (JD-168 amendment 01, D-05): in the page from
/// the start, hidden, in the search form but outside the listbox, which may
/// hold options only.
#[tokio::test]
async fn the_search_tips_wait_hidden_beside_the_suggestions() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    for path in ["/admin/", "/admin/search?q=plan", "/admin/documents"] {
        let page = server.get(path, Some(&cookie)).await?;
        let form = page
            .body
            .split("class=\"topbar-search\"")
            .nth(1)
            .and_then(|rest| rest.split("</form>").next())
            .ok_or("no search form")?;
        assert_eq!(page.body.matches("id=\"search-tips\"").count(), 1, "{path}");
        let (before, after) = form
            .split_once("id=\"suggest-list\"")
            .ok_or("no suggestion list")?;
        assert!(before.contains("id=\"search-tips\""), "{path}");
        assert!(
            after.trim_end().ends_with("hidden></div>"),
            "{path}: {after}"
        );
        let all = tags(form);
        let tips = all
            .iter()
            .find(|t| t.get("id") == Some("search-tips"))
            .ok_or("no tips")?;
        assert!(tips.get("hidden").is_some(), "{path}: closed until asked");
        assert_eq!(tips.get("role"), Some("group"), "{path}");
        assert_eq!(tips.get("aria-labelledby"), Some("search-tips-title"));
        assert!(
            all.iter()
                .any(|t| t.get("href") == Some("/admin/search#search-syntax")),
            "{path}: the link to all search syntax"
        );
    }
    // Where that link goes.
    let page = server.get("/admin/search", Some(&cookie)).await?;
    let syntax = tags(&page.body)
        .into_iter()
        .find(|t| t.get("id") == Some("search-syntax"))
        .ok_or("no syntax section")?;
    assert_eq!(syntax.name, "details");
    server.stop().await
}

/// Every example in the tips is a search the server takes, so a tip never
/// leads to an error (JD-168 AMD01-REQ-03).
#[tokio::test]
async fn every_example_in_the_search_tips_is_a_search() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/", Some(&cookie)).await?;
    let tips = page
        .body
        .split("id=\"search-tips\"")
        .nth(1)
        .and_then(|rest| rest.split("</table>").next())
        .ok_or("no tips")?;
    let examples: Vec<String> = tips
        .split("<th scope=\"row\"><code>")
        .skip(1)
        .filter_map(|rest| rest.split("</code>").next())
        .map(unescaped)
        .collect();
    assert_eq!(
        examples,
        [
            "rate limit",
            "\"rate limit\"",
            "redis OR valkey",
            "cache -redis",
            "type:plans cache",
            "cache -status:done",
            "JD-42",
            "((JD-42))",
        ]
    );
    for example in examples {
        let reply = search_for(&server, &cookie, &example, "&start=1", false).await?;
        assert_eq!(reply.status, 200, "{example}: {}", reply.body);
        assert!(!reply.body.contains("role=\"alert\""), "{example}");
    }
    server.stop().await
}

/// The search boxes of `body`: each box's ID, and where its page keeps the
/// earlier searches.
fn search_boxes(body: &str) -> Vec<(String, String)> {
    tags(body)
        .iter()
        .filter(|t| t.get("data-search-box").is_some())
        .map(|t| {
            let text = |name| t.get(name).unwrap_or("").to_owned();
            (text("id"), text("data-searches"))
        })
        .collect()
}

/// Both search boxes say where the browser keeps their earlier searches:
/// for this login, a user or an admin token, which may have the same name,
/// and for the project set the page is shown under (JD-164 AMD01-D-09,
/// AMD02-D-09).
#[tokio::test]
async fn the_search_boxes_name_where_earlier_searches_are_kept() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let boxes = |key: &str| {
        vec![
            ("global-search".to_owned(), key.to_owned()),
            ("s-q".to_owned(), key.to_owned()),
        ]
    };
    // The admin token `laptop`, then a user of that name without a set.
    let (server, initial) = start_with_sets_of("laptop", fixture, &[], None).await?;
    let admin = server.login().await?;
    let page = server.get("/admin/search", Some(&admin)).await?;
    assert_eq!(
        search_boxes(&page.body),
        boxes("joedocs-searches:v1:token:laptop:all")
    );
    let (cookie, _, _) = signed_in_as(&server, "laptop", &initial).await?;
    let page = server.get("/admin/search", Some(&cookie)).await?;
    assert_eq!(
        search_boxes(&page.body),
        boxes("joedocs-searches:v1:user:laptop:all")
    );
    let page = server.get("/admin/documents", Some(&cookie)).await?;
    assert_eq!(
        search_boxes(&page.body),
        boxes("joedocs-searches:v1:user:laptop:all")[..1]
    );
    server.stop().await?;

    // Under a set: the set's ID, never its name. A token has no sets.
    let (server, initial) = start_with_sets_of("laptop", fixture, SETS, Some("Work")).await?;
    let admin = server.login().await?;
    let page = server.get("/admin/search", Some(&admin)).await?;
    assert_eq!(
        search_boxes(&page.body),
        boxes("joedocs-searches:v1:token:laptop:all")
    );
    let (cookie, _, _) = signed_in_as(&server, "laptop", &initial).await?;
    let page = server.get("/admin/search", Some(&cookie)).await?;
    let (set, _, _) = set_choices(&page.body)
        .into_iter()
        .find(|(_, name, _)| name == "Work")
        .ok_or("no set")?;
    assert_ne!(set, "all");
    assert_eq!(
        search_boxes(&page.body),
        boxes(&format!("joedocs-searches:v1:user:laptop:{set}"))
    );
    server.stop().await
}

#[tokio::test]
async fn the_username_menu_switches_the_slash_shortcut() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    for path in ["/admin/", "/admin/board", "/admin/documents"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let menu = page
            .body
            .split("id=\"session-menu\"")
            .nth(1)
            .and_then(|rest| rest.split("</div>").next())
            .ok_or("no username menu")?;
        let switch = tags(menu)
            .into_iter()
            .find(|t| t.get("data-slash-toggle").is_some())
            .ok_or("no switch")?;
        assert_eq!(switch.name, "button", "{path}");
        assert_eq!(switch.get("type"), Some("button"), "{path}");
        assert_eq!(switch.get("role"), Some("menuitemcheckbox"), "{path}");
        // On by default; app.js sets it from the browser's choice.
        assert_eq!(switch.get("aria-checked"), Some("true"), "{path}");
        assert!(
            menu.contains(">Keyboard shortcut: / to search</button>"),
            "{path}: {menu}"
        );
        let all = tags(&page.body);
        let input = all
            .iter()
            .find(|t| t.get("id") == Some("global-search"))
            .ok_or("no search box")?;
        assert_eq!(
            input.get("placeholder"),
            Some("Press / to search"),
            "{path}"
        );
    }
    server.stop().await
}

/// A plan with links both ways (JD-122): an idea and an issue it names, a
/// review that names it, a successor, and a note its text mentions.
fn link_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, Update};
    let actor = Actor::new("laptop-key", "claude-code");
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let fields = |value: serde_json::Value| match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => joedocs::document::front_matter::Fields::new(),
    };
    let new = |doc_type: &str, title: &str, front_matter: serde_json::Value| NewDocument {
        project: "joedocs".into(),
        doc_type: Some(doc_type.into()),
        title: title.into(),
        content: "Body.\n".into(),
        front_matter: fields(front_matter),
        ..NewDocument::default()
    };
    let plan = store.create(&actor, new("plans", "Rollout plan", serde_json::json!({})))?;
    store.create(
        &actor,
        new("ideas", "Faster rollout", serde_json::json!({})),
    )?;
    store.create(
        &actor,
        new(
            "issues",
            "Slow rollout",
            serde_json::json!({"kind": "bug", "severity": "low", "repository": "o/r", "found_in": "0.6.9", "reported_by": "user"}),
        ),
    )?;
    store.create(
        &actor,
        new(
            "reviews",
            "Review of the rollout",
            serde_json::json!({"related_plans": ["JD-1"]}),
        ),
    )?;
    store.create(
        &actor,
        new(
            "plans",
            "Rollout plan, second take",
            serde_json::json!({"previous_plan": "JD-1"}),
        ),
    )?;
    store.create(&actor, new("notes", "Release notes", serde_json::json!({})))?;
    store.update(
        &actor,
        Update {
            id: plan.id,
            content: "See JD-6 for the notes.\n".into(),
            expected_revision: 1,
            front_matter: fields(serde_json::json!({
                "source_ideas": ["JD-2"],
                "source_issues": ["JD-3"],
            })),
            summary: None,
        },
    )?;
    Ok(())
}

#[tokio::test]
async fn a_plans_page_holds_the_link_map_with_a_node_per_linked_document() -> TestResult<()> {
    let server = start_full(|_| {}, link_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    let map_at = view.body.find("id=\"links\"").ok_or("no map section")?;
    let tabs_at = view.body.find("class=\"tabs\"").ok_or("no tabs")?;
    let title_at = view.body.find("<h1>").ok_or("no title")?;
    assert!(
        title_at < map_at && map_at < tabs_at,
        "between the title and the tabs"
    );
    assert!(view.body.contains("Linked documents"), "{}", view.body);
    // One node link per linked document in each of the two drawings.
    for id in ["JD-2", "JD-3", "JD-4", "JD-5", "JD-6"] {
        let node = format!("href=\"/admin/documents/{id}\" aria-label=\"{id} ");
        assert_eq!(view.body.matches(&node).count(), 2, "{id}: {}", view.body);
    }
    assert!(view.body.contains("lm-edge-succession"), "the successor");
    assert!(view.body.contains("lm-edge-text"), "the mention");
    assert_eq!(view.header("content-security-policy"), Some(CSP));
    // Not on an older revision.
    let old = server
        .get("/admin/documents/JD-1?version=1", Some(&cookie))
        .await?;
    assert_eq!(old.status, 200, "{}", old.body);
    assert!(!old.body.contains("id=\"links\""), "{}", old.body);
    server.stop().await
}

/// [`link_fixture`] and more around it: JD-2 links back to JD-1; JD-7, a
/// hub, names the missing JD-99 and is named by an archived issue (JD-8),
/// eight live issues (JD-9 to JD-16) and a note in another project
/// (NT-1); JD-17, a multi-file note, names JD-1 in its main file and JD-3
/// in its file `items/one`, whose text mentions JD-6.
fn map_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile, Update};
    link_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    store.add_project("notes", "NT", None)?;
    let fields = |value: serde_json::Value| match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => joedocs::document::front_matter::Fields::new(),
    };
    let new =
        |project: &str, doc_type: &str, title: &str, front_matter: serde_json::Value| NewDocument {
            project: project.into(),
            doc_type: Some(doc_type.into()),
            title: title.into(),
            content: "Body.\n".into(),
            front_matter: fields(front_matter),
            ..NewDocument::default()
        };
    store.update(
        &actor,
        Update {
            id: "JD-2".into(),
            content: "Body.\n".into(),
            expected_revision: 1,
            front_matter: fields(serde_json::json!({"related": ["JD-1"]})),
            summary: None,
        },
    )?;
    store.create(
        &actor,
        new(
            "joedocs",
            "plans",
            "Hub plan",
            serde_json::json!({"related": ["JD-99"]}),
        ),
    )?;
    store.create(
        &actor,
        new(
            "joedocs",
            "issues",
            "Old issue",
            serde_json::json!({"related": ["JD-7"], "kind": "bug", "severity": "low",
                    "repository": "o/r", "found_in": "0.6.9", "reported_by": "user"}),
        ),
    )?;
    store.archive(&actor, "JD-8", "old")?;
    for n in 1..=8 {
        store.create(
            &actor,
            new(
                "joedocs",
                "issues",
                &format!("Hub issue {n}"),
                serde_json::json!({"related": ["JD-7"], "kind": "bug", "severity": "low",
                    "repository": "o/r", "found_in": "0.6.9", "reported_by": "user"}),
            ),
        )?;
    }
    store.create(
        &actor,
        new(
            "notes",
            "notes",
            "Private note",
            serde_json::json!({"related": ["JD-7"]}),
        ),
    )?;
    store.create(
        &actor,
        NewDocument {
            multifile: true,
            ..new(
                "joedocs",
                "notes",
                "Delivery notes",
                serde_json::json!({"related": ["JD-1"]}),
            )
        },
    )?;
    store.create_file(
        &actor,
        &NewFile {
            document_id: "JD-17".into(),
            file: "items/one".into(),
            content: "Mentions JD-6.\n".into(),
            front_matter: fields(serde_json::json!({"related": ["JD-3"]})),
            expected_revision: None,
            summary: None,
        },
    )?;
    Ok(())
}

/// `text` with the entities askama writes for quotes turned back.
fn unescaped(text: &str) -> String {
    text.replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&amp;", "&")
}

/// The markup of one of the map's drawings (`w` or `n`).
fn drawing<'a>(body: &'a str, name: &str) -> &'a str {
    let open = format!("class=\"lm-drawing lm-{name}\"");
    let start = body.find(&open).unwrap_or(body.len());
    let end = body[start..]
        .find("</svg>")
        .map_or(body.len(), |e| start + e);
    &body[start..end]
}

/// The node links of a drawing, in reading order.
fn map_nodes(svg: &str) -> Vec<Tag> {
    tags(svg)
        .into_iter()
        .filter(|t| t.name == "a" && t.get("class").is_some_and(|c| c.contains("lm-node")))
        .collect()
}

fn node_id(tag: &Tag) -> &str {
    tag.get("href")
        .and_then(|h| h.strip_prefix("/admin/documents/"))
        .unwrap_or("")
}

#[tokio::test]
async fn ac09_incoming_links_sit_left_outgoing_right_one_node_per_document() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    for name in ["w", "n"] {
        let nodes = map_nodes(drawing(&view.body, name));
        let sides: Vec<(&str, &str)> = nodes
            .iter()
            .map(|t| (node_id(t), t.get("data-side").unwrap_or("")))
            .collect();
        // Incoming first (the review and the multi-file note), then
        // outgoing by type: the successor JD-5, JD-2 (both ways), the
        // issue, the note it mentions.
        assert_eq!(
            sides,
            vec![
                ("JD-4", "in"),
                ("JD-17", "in"),
                ("JD-5", "out"),
                ("JD-2", "out"),
                ("JD-3", "out"),
                ("JD-6", "out"),
            ],
            "{name}"
        );
    }
    // One two-headed arrow: JD-2, linked both ways.
    let wide = drawing(&view.body, "w");
    let both = tags(wide)
        .into_iter()
        .filter(|t| {
            t.name == "path" && t.get("marker-start").is_some() && t.get("marker-end").is_some()
        })
        .count();
    assert_eq!(both, 1, "{wide}");
    server.stop().await
}

#[tokio::test]
async fn ac10_succession_is_bold_front_matter_plain_and_mentions_dashed() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let wide = drawing(&view.body, "w");
    let edges: Vec<String> = tags(wide)
        .into_iter()
        .filter(|t| t.name == "path" && t.get("class").is_some_and(|c| c.starts_with("lm-edge")))
        .map(|t| t.get("class").unwrap_or("").to_owned())
        .collect();
    // In the nodes' order: JD-4, JD-17, JD-5, JD-2, JD-3, JD-6.
    assert_eq!(
        edges,
        vec![
            "lm-edge lm-edge-field",
            "lm-edge lm-edge-field",
            "lm-edge lm-edge-succession",
            "lm-edge lm-edge-field",
            "lm-edge lm-edge-field",
            "lm-edge lm-edge-text",
        ]
    );
    // The arrows are hidden from assistive technology.
    assert!(wide.contains("<g class=\"lm-edges\" aria-hidden=\"true\">"));
    server.stop().await
}

/// The key naming the model that an agent must give when it creates a
/// `doc_type` document, or its file at `path` (JD-156 AMD01-REQ-06).
fn model_keys(doc_type: &str, path: Option<&str>) -> joedocs::document::front_matter::Fields {
    let folder = path
        .and_then(|p| p.split_once('/'))
        .map(|(folder, _)| folder);
    let key = match (doc_type, path.is_some(), folder) {
        ("plans", false, _) | ("plans", _, Some("amendments")) => "planner_model",
        ("research", false, _) => "coordinator_model",
        ("research", _, Some("sources" | "notes" | "critiques" | "responses")) => "skill_model",
        _ => return joedocs::document::front_matter::Fields::new(),
    };
    [(key.to_owned(), serde_json::json!("unknown"))]
        .into_iter()
        .collect()
}

/// JD-138 STEP-03: a hub (JD-1, a plan with `amendments/01-fixes`) that
/// other documents link to in their text: by wiki link (JD-2), by a
/// sub-file quick link in full and in short form (JD-3), to a file that is
/// not there (JD-4), from a comment (JD-5), and by bare ID (JD-7 to JD-9);
/// the hub itself links to the file `notes/x` of JD-6.
fn incoming_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument, NewFile, Update};
    let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let new = |doc_type: &str, title: &str, content: &str| NewDocument {
        project: "joedocs".into(),
        doc_type: Some(doc_type.into()),
        title: title.into(),
        content: content.into(),
        multifile: true,
        front_matter: model_keys(doc_type, None),
        ..NewDocument::default()
    };
    let file = |id: &str, path: &str, content: &str| NewFile {
        document_id: id.into(),
        file: path.into(),
        content: content.into(),
        front_matter: model_keys(if id == "JD-1" { "plans" } else { "notes" }, Some(path)),
        ..NewFile::default()
    };
    store.create(&actor, new("plans", "Hub", "Body.\n"))?;
    store.create_file(&actor, &file("JD-1", "amendments/01-fixes", "# Fixes\n"))?;
    store.create(&actor, new("notes", "Wiki source", "See [[Hub]].\n"))?;
    store.create(
        &actor,
        new(
            "notes",
            "Quick source",
            "((JD-1/amendments/01-fixes)) and ((JD-1/AMD01)).\n",
        ),
    )?;
    store.create(
        &actor,
        new("notes", "Gone source", "((JD-1/amendments/09-gone))\n"),
    )?;
    store.create(&actor, new("notes", "Commenter", "Body.\n"))?;
    store.add_comment(
        &actor,
        &NewComment {
            document_id: "JD-5",
            content: "See ((JD-1)).",
            reply_to: None,
        },
    )?;
    store.create(&actor, new("notes", "Target", "Body.\n"))?;
    store.create_file(&actor, &file("JD-6", "notes/x", "No heading.\n"))?;
    for title in ["Mention one", "Mention two", "Mention three"] {
        store.create(&actor, new("notes", title, "About JD-1.\n"))?;
    }
    store.update(
        &actor,
        Update {
            id: "JD-1".into(),
            content: "Out to ((JD-6/notes/x)).\n".into(),
            expected_revision: 2,
            ..Update::default()
        },
    )?;
    Ok(())
}

#[tokio::test]
async fn incoming_text_links_join_the_map_naming_comments_and_files() -> TestResult<()> {
    let server = start_full(|_| {}, incoming_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    let body = &view.body;
    // Each source is a node on the left, its accessible name saying how
    // and where it links here.
    for (id, how) in [
        ("JD-2", "Linked in the text"),
        (
            "JD-3",
            "Mentioned in the text, links to amendments/01-fixes",
        ),
        ("JD-4", "Mentioned in the text, links to amendments/09-gone"),
        ("JD-5", "Mentioned in the text, in comment JD-5-1"),
    ] {
        let node = format!("href=\"/admin/documents/{id}\" aria-label=\"{id} ");
        assert_eq!(body.matches(&node).count(), 2, "{id}: {body}");
        let start = body.find(&node).ok_or("no node")? + node.len();
        let label = &body[start..start + body[start..].find('"').ok_or("no end")?];
        assert!(label.ends_with(&format!(". {how}")), "{id}: {label}");
        // The card says the same, once: the short form and the full form
        // name one file of one document.
        assert_eq!(
            body.matches(&format!("<li>{how}</li>")).count(),
            1,
            "{id}: {body}"
        );
    }
    // The text style, in the notes group, with the rest under "+N more".
    assert!(body.contains("lm-edge-text"), "{body}");
    assert!(
        body.contains("aria-label=\"notes: 2 more linking here\""),
        "{body}"
    );
    // The outgoing sub-file quick link's card names the file.
    assert!(
        body.contains("<li>Mentioned in the text, links to notes/x</li>"),
        "{body}"
    );
    server.stop().await
}

#[tokio::test]
async fn ac11_a_group_past_five_shows_more_and_lists_the_rest_in_a_pop_up() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-7", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    let all = tags(&view.body);
    // The trigger, in each drawing: a button that opens the pop-up.
    let triggers: Vec<&Tag> = all
        .iter()
        .filter(|t| t.get("class") == Some("lm-more"))
        .collect();
    assert_eq!(triggers.len(), 2, "{}", view.body);
    for trigger in &triggers {
        assert_eq!(trigger.name, "a");
        assert_eq!(trigger.get("role"), Some("button"));
        assert_eq!(trigger.get("aria-haspopup"), Some("dialog"));
        assert_eq!(trigger.get("aria-expanded"), Some("false"));
        assert_eq!(trigger.get("aria-controls"), Some("lm-pop-in-issues"));
        assert_eq!(
            trigger.get("aria-label"),
            Some("issues: 3 more linking here")
        );
    }
    assert!(view.body.contains(">+3 more</text>"), "{}", view.body);
    // The pop-up: hidden, named, a link per hidden issue with its ID and
    // title.
    let start = view
        .body
        .find("id=\"lm-pop-in-issues\"")
        .ok_or("no pop-up")?;
    let end = view.body[start..]
        .find("</ul>")
        .map_or(view.body.len(), |e| start + e);
    let pop = &view.body[start..end];
    let head = &all
        .iter()
        .find(|t| t.get("id") == Some("lm-pop-in-issues"))
        .ok_or("no pop-up tag")?;
    assert_eq!(head.get("role"), Some("dialog"));
    assert!(head.get("hidden").is_some());
    assert_eq!(head.get("aria-labelledby"), Some("lm-pop-in-issues-title"));
    let listed: Vec<String> = tags(pop)
        .into_iter()
        .filter(|t| t.name == "a")
        .map(|t| node_id(&t).to_owned())
        .collect();
    assert_eq!(listed.len(), 3, "{pop}");
    // Each of the eight issues is named once: drawn, or listed.
    let drawn: Vec<String> = map_nodes(drawing(&view.body, "w"))
        .iter()
        .map(|t| node_id(t).to_owned())
        .filter(|id| id != "NT-1")
        .collect();
    assert_eq!(drawn.len(), 5);
    let mut named: Vec<String> = drawn.iter().chain(&listed).cloned().collect();
    named.sort();
    let mut issues: Vec<String> = (9..=16).map(|n| format!("JD-{n}")).collect();
    issues.sort();
    assert_eq!(named, issues);
    for id in &listed {
        let n: u32 = id.trim_start_matches("JD-").parse()?;
        assert!(pop.contains(&format!("Hub issue {}", n - 8)), "{id}: {pop}");
    }
    // No more address key: the pop-up replaces D-08's `links=`.
    assert!(!view.body.contains("links="), "{}", view.body);
    server.stop().await
}

#[tokio::test]
async fn ac12_a_document_outside_the_set_is_a_muted_id_only_node() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets_on(map_fixture, SETS, Some("Work")).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let view = server.get("/admin/documents/JD-7", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    let nodes = map_nodes(drawing(&view.body, "w"));
    let outside = nodes
        .iter()
        .find(|t| node_id(t) == "NT-1")
        .ok_or("no NT-1 node")?;
    assert!(outside.get("class").is_some_and(|c| c.contains("lm-muted")));
    assert_eq!(
        outside.get("aria-label").map(unescaped).as_deref(),
        Some("NT-1, outside your project set. Names this document in related")
    );
    assert!(
        !view.body.contains("Private note"),
        "the title is never sent"
    );
    // Everyone else sees it in full.
    let admin = server.login().await?;
    let full = server.get("/admin/documents/JD-7", Some(&admin)).await?;
    assert!(full.body.contains("Private note"), "{}", full.body);
    server.stop().await
}

/// JD-1 (project `joedocs`) and two documents of `zz-out` (`ZZ`): ZZ-1
/// links to JD-1's file from its own sub-file and from a comment, and JD-1
/// links to ZZ-2's sub-file.
fn outside_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument, NewFile};
    let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.add_project("zz-out", "ZZ", Some("Outside"))?;
    let new = |project: &str, title: &str, content: &str| NewDocument {
        project: project.into(),
        doc_type: Some("plans".into()),
        title: title.into(),
        content: content.into(),
        multifile: true,
        front_matter: model_keys("plans", None),
        ..NewDocument::default()
    };
    let file = |id: &str, path: &str, content: &str| NewFile {
        document_id: id.into(),
        file: path.into(),
        content: content.into(),
        front_matter: model_keys("plans", Some(path)),
        ..NewFile::default()
    };
    store.create(
        &actor,
        new("joedocs", "Hub", "Out to ((ZZ-2/hidden/topic)).\n"),
    )?;
    store.create_file(&actor, &file("JD-1", "amendments/01-fixes", "# Fixes\n"))?;
    store.create(&actor, new("zz-out", "Secret source", "Body.\n"))?;
    store.create_file(
        &actor,
        &file("ZZ-1", "secret/plan-a", "((JD-1/amendments/01-fixes))\n"),
    )?;
    store.add_comment(
        &actor,
        &NewComment {
            document_id: "ZZ-1",
            content: "See ((JD-1)).",
            reply_to: None,
        },
    )?;
    store.create(&actor, new("zz-out", "Secret target", "Body.\n"))?;
    store.create_file(&actor, &file("ZZ-2", "hidden/topic", "No heading.\n"))?;
    Ok(())
}

/// The link map's section of a document page.
fn link_map_section(body: &str) -> &str {
    let start = body
        .find("<section class=\"link-map\"")
        .unwrap_or(body.len());
    let end = body[start..]
        .find("</section>")
        .map_or(body.len(), |e| start + e);
    &body[start..end]
}

#[tokio::test]
async fn an_outside_node_names_nothing_of_the_outside_document() -> TestResult<()> {
    // JD-138 AMD01-REQ-04 (JD-140 MED-04): in both layouts' names and on
    // the cards, an outside node says how it links and this document's
    // file, never the outside document's file or comment.
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets_on(outside_fixture, SETS, Some("Work")).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    let map = link_map_section(&view.body);
    for secret in ["secret/plan-a", "ZZ-1-1", "in comment", "hidden/topic"] {
        assert!(!map.contains(secret), "{secret}: {map}");
    }
    for name in ["w", "n"] {
        let nodes = map_nodes(drawing(map, name));
        let label = |id: &str| {
            nodes
                .iter()
                .find(|t| node_id(t) == id)
                .and_then(|t| t.get("aria-label"))
                .map(unescaped)
        };
        assert_eq!(
            label("ZZ-1").as_deref(),
            Some(
                "ZZ-1, outside your project set. Mentioned in the text, links to \
                 amendments/01-fixes; Mentioned in the text"
            ),
            "{name}"
        );
        assert_eq!(
            label("ZZ-2").as_deref(),
            Some("ZZ-2, outside your project set. Mentioned in the text"),
            "{name}"
        );
    }
    assert!(
        map.contains("<li>Mentioned in the text, links to amendments/01-fixes</li>"),
        "{map}"
    );
    // All Projects shows every detail.
    let admin = server.login().await?;
    let full = server.get("/admin/documents/JD-1", Some(&admin)).await?;
    let map = link_map_section(&full.body);
    for detail in [
        "Mentioned in the text, links to amendments/01-fixes, in secret/plan-a",
        "Mentioned in the text, in comment ZZ-1-1",
        "Mentioned in the text, links to hidden/topic",
    ] {
        assert!(
            map.contains(&format!("<li>{detail}</li>")),
            "{detail}: {map}"
        );
    }
    server.stop().await
}

/// Quick links to every kind of thing in ZZ-1, of a project outside the
/// set of the test below.
const OUTSIDE_LINKS: &str = "((ZZ-1)), ((ZZ-1r1)), ((ZZ-1-1)), ((ZZ-1/hidden/topic)), \
                             ((ZZ-1/AMD01)), ((ZZ-1r3/AMD01)), ((ZZ-1#STEP-03)), \
                             ((ZZ-1/AMD01#AMD01-03)), ((ZZ-1/AMD01#Gone)) and ((ZZ-1/AMD02)).\n";

/// JD-1 and its file, a comment on it and the project's `ABOUT.md` with
/// [`OUTSIDE_LINKS`]; ZZ-1 with titles, headings and files that say
/// "hush".
fn outside_links_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument, NewFile, ProjectFile, ProjectWrite};
    let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.add_project("zz-out", "ZZ", Some("Outside"))?;
    for (project, title, content, files) in [
        (
            "joedocs",
            "Hub",
            OUTSIDE_LINKS,
            &[("notes/more", OUTSIDE_LINKS)][..],
        ),
        (
            "zz-out",
            "Hush plan",
            "# Hush\n\n## STEP-03 - Hush step\n",
            &[
                ("hidden/topic", "# Hush topic\n"),
                ("amendments/01-hush", "# Hush fixes\n\n## AMD01-03 - Hush\n"),
                ("amendments/02-hush-a", "# Hush a\n"),
                ("amendments/02-hush-b", "# Hush b\n"),
            ],
        ),
    ] {
        let id = store
            .create(
                &actor,
                NewDocument {
                    project: project.into(),
                    doc_type: Some("plans".into()),
                    title: title.into(),
                    content: content.into(),
                    multifile: true,
                    front_matter: model_keys("plans", None),
                    ..NewDocument::default()
                },
            )?
            .id;
        for (path, content) in files {
            store.create_file(
                &actor,
                &NewFile {
                    document_id: id.clone(),
                    file: (*path).into(),
                    content: (*content).into(),
                    front_matter: model_keys("plans", Some(path)),
                    ..NewFile::default()
                },
            )?;
        }
        store.add_comment(
            &actor,
            &NewComment {
                document_id: &id,
                content,
                reply_to: None,
            },
        )?;
    }
    store.write_project_file(
        &actor,
        &ProjectWrite {
            project: "joedocs",
            file: ProjectFile::About,
            content: OUTSIDE_LINKS,
            expected_revision: 0,
            summary: None,
        },
    )?;
    Ok(())
}

/// JD-164 D-21 and AC-15: with a set active, quick links to a document
/// outside it show and address only what was written, on every page that
/// renders Markdown, and still open.
#[tokio::test]
async fn quick_links_outside_the_set_show_only_what_was_written() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    const PAGES: &[&str] = &[
        "/admin/documents/JD-1",
        "/admin/documents/JD-1?version=1",
        "/admin/documents/JD-1?file=notes/more",
        "/admin/documents/JD-1/print",
        "/admin/documents/JD-1/comments",
        "/admin/projects/joedocs",
    ];
    let (server, initial) = start_with_sets_on(outside_links_fixture, SETS, Some("Work")).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let links = [
        ("/admin/documents/ZZ-1", "ZZ-1"),
        ("/admin/documents/ZZ-1?version=1", "ZZ-1 r1"),
        ("/admin/documents/ZZ-1/comments#c1", "ZZ-1-1"),
        (
            "/admin/documents/ZZ-1?file=hidden%2Ftopic",
            "ZZ-1 › hidden/topic",
        ),
        ("/admin/documents/ZZ-1?open=%2FAMD01", "ZZ-1 › AMD01"),
        ("/admin/documents/ZZ-1?open=r3%2FAMD01", "ZZ-1 r3 › AMD01"),
        ("/admin/documents/ZZ-1?open=%23STEP-03", "ZZ-1 › STEP-03"),
        (
            "/admin/documents/ZZ-1?open=%2FAMD01%23AMD01-03",
            "ZZ-1 › AMD01 › AMD01-03",
        ),
    ];
    let preview = server
        .post_form(
            "/admin/preview",
            &cookie,
            Some(&csrf),
            &[
                ("project", "joedocs"),
                ("document", "JD-1"),
                ("content", OUTSIDE_LINKS),
            ],
        )
        .await?;
    let mut bodies = vec![("the preview", preview.body)];
    for path in PAGES {
        bodies.push((path, server.get(path, Some(&cookie)).await?.body));
    }
    for (path, body) in &bodies {
        assert!(!body.to_lowercase().contains("hush"), "{path}: {body}");
        for (href, label) in links {
            let link = format!("<a class=\"quicklink\" href=\"{href}\">{label}</a>");
            assert!(body.contains(&link), "{path}: {link}: {body}");
        }
        for part in [
            "<a class=\"quicklink no-heading\" href=\"/admin/documents/ZZ-1?open=%2FAMD01%23Gone\" title=\"AMD01 of ZZ-1 has no heading Gone\">ZZ-1 › AMD01 › Gone</a>",
            "title=\"AMD02 matches 2 files of ZZ-1\">((ZZ-1/AMD02))</span>",
        ] {
            assert!(body.contains(part), "{path}: {part}: {body}");
        }
    }
    // They still open, at what they name.
    for (open, address) in [
        ("%2FAMD01", "?file=amendments%2F01-hush"),
        ("r3%2FAMD01", "?file=amendments%2F01-hush&version=3"),
        ("%23STEP-03", "#h-step-03-hush-step"),
        (
            "%2FAMD01%23AMD01-03",
            "?file=amendments%2F01-hush#h-amd01-03-hush",
        ),
        ("%2FAMD01%23Gone", "?file=amendments%2F01-hush"),
        ("-1", "/comments#c1"),
    ] {
        let page = server
            .get(&format!("/admin/documents/ZZ-1?open={open}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 303, "{open}: {}", page.body);
        let expected = format!("/admin/documents/ZZ-1{address}");
        assert_eq!(page.header("location"), Some(expected.as_str()), "{open}");
    }
    // One that names nothing (any more) opens the document itself.
    for open in ["%2FAMD09", "%2F..", "x", ""] {
        let page = server
            .get(&format!("/admin/documents/ZZ-1?open={open}"), Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{open}: {}", page.body);
    }
    // Without a set, the links name what they open, as before.
    let admin = server.login().await?;
    let full = server.get(PAGES[0], Some(&admin)).await?;
    for part in [
        "href=\"/admin/documents/ZZ-1\">ZZ-1: Hush plan</a>",
        "href=\"/admin/documents/ZZ-1?file=amendments%2F01-hush#h-amd01-03-hush\">ZZ-1 › Hush fixes › AMD01-03 - Hush</a>",
        "title=\"AMD02 matches 2 files of ZZ-1: amendments/02-hush-a, amendments/02-hush-b\"",
    ] {
        assert!(full.body.contains(part), "{part}: {}", full.body);
    }
    server.stop().await
}

/// The Search page for `query` and more of its address (`&start=1`),
/// percent-encoded: the whole page, or its results alone with `live`, as
/// typing it on the page asks for them.
async fn search_for(
    server: &Server,
    cookie: &str,
    query: &str,
    more: &str,
    live: bool,
) -> TestResult<Reply> {
    let mut address = form_urlencoded::Serializer::new(String::new());
    address.append_pair("q", query);
    let headers = if live {
        htmx(cookie)
    } else {
        format!("Cookie: {cookie}\r\n")
    };
    let path = format!("/admin/search?{}{more}", address.finish());
    server.send("GET", &path, &headers, "").await
}

/// The addresses of the results' links to documents, in order.
fn result_links(body: &str) -> Vec<String> {
    tags(body)
        .into_iter()
        .filter(|t| matches!(t.get("class"), Some("hit-link" | "id-match-link")))
        .filter_map(|t| t.get("href").map(|h| h.replace("&#38;", "&")))
        .collect()
}

/// JD-164 D-14 and AC-11: a quick link typed in the top bar opens what it
/// names, as an ID does.
#[tokio::test]
async fn a_quick_link_typed_in_the_top_bar_opens_what_it_names() -> TestResult<()> {
    let server = start_full(|_| {}, outside_links_fixture).await?;
    let cookie = server.login().await?;
    for (query, address) in [
        ("((ZZ-1))", ""),
        (" ((zz-1)) ", ""),
        ("((ZZ-1/Hush plan))", ""),
        ("((ZZ-1r2))", "?version=2"),
        ("((ZZ-1-1))", "/comments#c1"),
        ("((ZZ-1/AMD01))", "?file=amendments%2F01-hush"),
        ("((zz-1r3/AMD01))", "?file=amendments%2F01-hush&version=3"),
        ("((ZZ-1#STEP-03))", "#h-step-03-hush-step"),
        ("((ZZ-1#Nowhere))", ""),
    ] {
        let reply = search_for(&server, &cookie, query, "", false).await?;
        assert_eq!(reply.status, 303, "{query}: {}", reply.body);
        assert_eq!(
            reply.header("location"),
            Some(format!("/admin/documents/ZZ-1{address}").as_str()),
            "{query}"
        );
    }
    // Anything else is searched: more than the link, one that names
    // nothing, and an address the Search page itself makes.
    for (query, more) in [
        ("((ZZ-1)) hub", ""),
        ("-((ZZ-1)) hush", ""),
        ("((ZZ-1", ""),
        ("((ZZ-9))", ""),
        ("((ZZ-1r99))", ""),
        ("((ZZ-1/AMD02))", ""),
        ("((ZZ-1))", "&start=1"),
        ("((ZZ-1))", "&project=joedocs"),
    ] {
        let reply = search_for(&server, &cookie, query, more, false).await?;
        assert_eq!(reply.status, 200, "{query}{more}: {}", reply.body);
    }
    server.stop().await
}

/// On the Search page a quick link lists what it names, then every
/// document and file that links to it (AC-11).
#[tokio::test]
async fn the_search_page_lists_a_quick_link_then_what_links_to_it() -> TestResult<()> {
    let server = start_full(|_| {}, outside_links_fixture).await?;
    let cookie = server.login().await?;
    let linking = [
        "/admin/documents/JD-1",
        "/admin/documents/JD-1?file=notes%2Fmore",
    ];
    for (query, address, named) in [
        (
            "((zz-1))",
            "/admin/documents/ZZ-1",
            &["<code class=\"nowrap\">ZZ-1</code>"][..],
        ),
        (
            "((ZZ-1r3/AMD01#amd01-03))",
            "/admin/documents/ZZ-1?file=amendments%2F01-hush&version=3#h-amd01-03",
            &[
                "<code class=\"nowrap\">ZZ-1 r3</code>",
                "amendments/01-hush",
                "amd01-03",
            ],
        ),
        (
            "((ZZ-1/AMD01#AMD01-03))",
            "/admin/documents/ZZ-1?file=amendments%2F01-hush#h-amd01-03-hush",
            &["amendments/01-hush", "AMD01-03 - Hush"],
        ),
        (
            "((ZZ-1-1))",
            "/admin/documents/ZZ-1/comments#c1",
            &["<code class=\"nowrap\">ZZ-1-1</code>"],
        ),
        (
            "((ZZ-1#Nowhere))",
            "/admin/documents/ZZ-1",
            &["ZZ-1 has no heading Nowhere"],
        ),
    ] {
        let reply = search_for(&server, &cookie, query, "", true).await?;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
        let links = result_links(&reply.body);
        assert_eq!(links[0], address, "{query}");
        assert_eq!(links[1..], linking, "{query}: {}", reply.body);
        for part in named
            .iter()
            .chain(&["Hush plan", "What links to it: 1 to 2 of 2"])
        {
            assert!(reply.body.contains(part), "{query}: {part}: {}", reply.body);
        }
    }
    // With a word, what links to it and holds the word, and nothing else.
    let reply = search_for(&server, &cookie, "((ZZ-1)) hub", "", true).await?;
    assert_eq!(result_links(&reply.body), linking[..1], "{}", reply.body);
    assert!(reply.body.contains("1 to 1 of 1 match"), "{}", reply.body);
    // Nothing links to JD-1.
    let reply = search_for(&server, &cookie, "((JD-1))", "", true).await?;
    assert_eq!(result_links(&reply.body), ["/admin/documents/JD-1"]);
    assert!(
        reply
            .body
            .contains("Nothing links to it in what you searched."),
        "{}",
        reply.body
    );
    server.stop().await
}

#[tokio::test]
async fn a_quick_link_in_search_says_why_it_names_nothing_and_pages() -> TestResult<()> {
    let server = start_full(|_| {}, outside_links_fixture).await?;
    let cookie = server.login().await?;
    for (query, reason, found) in [
        ("((ZZ-9))", "No document ZZ-9", 0),
        ("((ZZ-1r99))", "ZZ-1 has no revision 99", 2),
        ("((ZZ-1/AMD07)) hub", "ZZ-1 has no file AMD07", 0),
        (
            "((ZZ-1/AMD02))",
            "AMD02 matches 2 files of ZZ-1: amendments/02-hush-a, amendments/02-hush-b",
            2,
        ),
    ] {
        for live in [false, true] {
            let reply = search_for(&server, &cookie, query, "", live).await?;
            assert_eq!(reply.status, 200, "{query}: {}", reply.body);
            assert!(reply.body.contains(reason), "{query}: {}", reply.body);
            assert_eq!(result_links(&reply.body).len(), found, "{query}");
        }
    }
    // Every page lists; none opens the document. An admin token's session
    // has no set in its addresses, so the form sends the start.
    let form = server.get("/admin/search", Some(&cookie)).await?;
    assert!(
        form.body
            .contains("<input type=\"hidden\" name=\"start\" value=\"1\">"),
        "{}",
        form.body
    );
    let first = search_for(&server, &cookie, "((ZZ-1))", "&start=1&limit=1", false).await?;
    assert_eq!(first.status, 200, "{}", first.body);
    let page = |body: &str, text: &str| -> Option<String> {
        let link = body.split(&format!("\">{text}</a>")).next()?;
        body.contains(&format!("\">{text}</a>"))
            .then(|| link.rsplit("href=\"").next())
            .flatten()
            .map(|href| href.replace("&#38;", "&").replace("&amp;", "&"))
    };
    let next = page(&first.body, "Next").ok_or("no next page")?;
    let second = server.get(&next, Some(&cookie)).await?;
    assert_eq!(second.status, 200, "{next}");
    assert_eq!(
        result_links(&second.body).last().map(String::as_str),
        Some("/admin/documents/JD-1?file=notes%2Fmore"),
        "{next}"
    );
    let previous = page(&second.body, "Previous").ok_or("no previous page")?;
    let again = server.get(&previous, Some(&cookie)).await?;
    assert_eq!(again.status, 200, "{previous}");
    // An archived document says where it went, as for its ID.
    let csrf = server.csrf(&cookie).await?;
    let archived = server
        .post_form(
            "/admin/documents/ZZ-1/archive",
            &cookie,
            Some(&csrf),
            &[("reason", "done"), ("expected_revision", "5")],
        )
        .await?;
    assert!(archived.status < 400, "{}", archived.body);
    for live in [false, true] {
        let reply = search_for(&server, &cookie, "((ZZ-1/AMD01))", "", live).await?;
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert!(reply.body.contains("ZZ-1 is archived"), "{}", reply.body);
        assert!(
            reply.body.contains("href=\"/admin/archive\""),
            "{}",
            reply.body
        );
    }
    server.stop().await
}

/// JD-164 AC-15 on the Search page: with a set active, a quick link to a
/// document outside it opens from the top bar, and is listed as written;
/// the suggestions, which hold only the set's projects, leave it out.
#[tokio::test]
async fn a_quick_link_outside_the_set_is_listed_as_written() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets_on(outside_links_fixture, SETS, Some("Work")).await?;
    let (cookie, _, _) = signed_in_user(&server, &initial).await?;
    let token = page_set(&server.get("/admin/search", Some(&cookie)).await?.body)?;
    let set = format!("&set={token}");
    let opened = search_for(&server, &cookie, "((ZZ-1/AMD01))", "", false).await?;
    assert_eq!(opened.status, 303, "{}", opened.body);
    for (query, address, label) in [
        ("((ZZ-1))", "/admin/documents/ZZ-1", "ZZ-1"),
        (
            "((zz-1/AMD01#AMD01-03))",
            "/admin/documents/ZZ-1?open=%2FAMD01%23AMD01-03",
            "ZZ-1 › AMD01 › AMD01-03",
        ),
    ] {
        for live in [false, true] {
            let reply = search_for(&server, &cookie, query, &set, live).await?;
            assert_eq!(reply.status, 200, "{query}: {}", reply.body);
            assert_eq!(result_links(&reply.body)[0], address, "{query}");
            assert!(
                reply.body.contains(&format!(">{label}</a>")),
                "{}",
                reply.body
            );
            assert!(
                !reply.body.to_lowercase().contains("hush"),
                "{}",
                reply.body
            );
        }
        let reply = suggest(&server, Some(&cookie), query).await?;
        assert_eq!(suggest_rows(&reply.body).0, ["search"], "{}", reply.body);
        assert!(
            !reply.body.to_lowercase().contains("hush"),
            "{}",
            reply.body
        );
    }
    let reply = search_for(&server, &cookie, "((ZZ-1/AMD02))", &set, true).await?;
    assert!(reply.body.contains("AMD02 matches 2 files of ZZ-1"));
    assert!(
        !reply.body.to_lowercase().contains("hush"),
        "{}",
        reply.body
    );
    server.stop().await
}

/// A quick link to a document of a project hidden from the reader is as
/// one to no document, in search and in the suggestions.
#[tokio::test]
async fn a_quick_link_to_a_hidden_document_in_search_names_nothing() -> TestResult<()> {
    let (server, cookie) = start_hidden().await?;
    let token = page_set(&server.get("/admin/search", Some(&cookie)).await?.body)?;
    let set = format!("&set={token}");
    for link in [
        "((HW-1))",
        "((HW-1-1))",
        "((HW-1-A1))",
        "((HW-1r1))",
        "((HW-1#Zebra))",
    ] {
        let none = link.replace("HW-1", "HW-77");
        for (live, more) in [(false, ""), (true, set.as_str())] {
            let hidden = search_for(&server, &cookie, link, more, live).await?;
            let missing = search_for(&server, &cookie, &none, more, live).await?;
            assert_eq!((hidden.status, missing.status), (200, 200), "{link}");
            assert!(hidden.body.contains("No document HW-1"), "{}", hidden.body);
            // Only the text that writes the ID is found.
            assert_eq!(result_links(&hidden.body), ["/admin/documents/JD-5"]);
            assert_eq!(result_links(&missing.body), [""; 0]);
            assert!(!hidden.body.contains("Zebra plan"), "{}", hidden.body);
        }
        let reply = suggest(&server, Some(&cookie), link).await?;
        assert_eq!(suggest_rows(&reply.body).0, ["search"], "{}", reply.body);
    }
    server.stop().await
}

#[tokio::test]
async fn the_suggestions_offer_what_a_quick_link_names_first() -> TestResult<()> {
    let server = start_full(|_| {}, outside_links_fixture).await?;
    let cookie = server.login().await?;
    for (query, address, parts) in [
        (
            "((zz-1))",
            "/admin/documents/ZZ-1",
            &["<mark>ZZ-1</mark>", "Hush plan"][..],
        ),
        (
            "((ZZ-1/AMD01#AMD01-03))",
            "/admin/documents/ZZ-1?file=amendments%2F01-hush#h-amd01-03-hush",
            &["amendments/01-hush", "Hush plan › AMD01-03 - Hush"],
        ),
        (
            "((ZZ-1r2))",
            "/admin/documents/ZZ-1?version=2",
            &["<mark>ZZ-1 r2</mark>"],
        ),
    ] {
        let reply = suggest(&server, Some(&cookie), query).await?;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
        assert_eq!(suggest_rows(&reply.body).0, ["ZZ-1", "search"], "{query}");
        let first = tags(&reply.body)
            .into_iter()
            .find(|t| t.get("role") == Some("option"))
            .and_then(|t| t.get("href").map(str::to_owned));
        assert_eq!(first.as_deref(), Some(address), "{query}");
        for part in parts {
            assert!(reply.body.contains(part), "{query}: {part}: {}", reply.body);
        }
        // The last row lists what links to it, rather than open it.
        assert!(
            reply
                .body
                .contains(&format!(">What links to ‘{query}’</a>")),
            "{query}: {}",
            reply.body
        );
        let search = tags(&reply.body)
            .into_iter()
            .find(|t| t.get("data-id") == Some("search"))
            .and_then(|t| t.get("href").map(|h| h.replace("&#38;", "&")))
            .ok_or("no search row")?;
        assert_eq!(server.get(&search, Some(&cookie)).await?.status, 200);
    }
    // With words, only what links to it.
    let titles = |body: &str| suggest_rows(body).0;
    let reply = suggest(&server, Some(&cookie), "((ZZ-1)) hu").await?;
    assert_eq!(titles(&reply.body), ["JD-1", "search"], "{}", reply.body);
    let reply = suggest(&server, Some(&cookie), "-((ZZ-1)) hu").await?;
    assert_eq!(titles(&reply.body), ["ZZ-1", "search"], "{}", reply.body);
    server.stop().await
}

#[tokio::test]
async fn ac12_archived_and_missing_documents_are_left_out() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-7", Some(&cookie)).await?;
    // Eight live issues and the note; not JD-8 (archived) or JD-99.
    assert!(
        view.body
            .contains("Linked documents <span class=\"lm-count\">9</span>")
    );
    for gone in ["JD-8", "JD-99"] {
        assert!(
            !view.body.contains(&format!("/admin/documents/{gone}\"")),
            "{gone}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn ac12_a_files_page_shows_the_documents_links_and_its_own_text_links() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let ids = |body: &str| -> Vec<String> {
        map_nodes(drawing(body, "w"))
            .iter()
            .map(|t| node_id(t).to_owned())
            .collect()
    };
    let main = server.get("/admin/documents/JD-17", Some(&cookie)).await?;
    assert_eq!(ids(&main.body), vec!["JD-1", "JD-3"], "{}", main.body);
    let file = server
        .get("/admin/documents/JD-17?file=items%2Fone", Some(&cookie))
        .await?;
    assert_eq!(file.status, 200, "{}", file.body);
    assert_eq!(
        ids(&file.body),
        vec!["JD-1", "JD-3", "JD-6"],
        "{}",
        file.body
    );
    // The card names the file a front matter link comes from.
    let body = unescaped(&file.body);
    assert!(
        body.contains("<li>This document's related, in items/one</li>"),
        "{body}"
    );
    assert!(
        body.contains("<li>Mentioned in the text, in items/one</li>"),
        "{body}"
    );
    // So does the Source view.
    let source = server
        .get(
            "/admin/documents/JD-17?file=items%2Fone&view=source",
            Some(&cookie),
        )
        .await?;
    assert_eq!(
        ids(&source.body),
        vec!["JD-1", "JD-3", "JD-6"],
        "{}",
        source.body
    );
    server.stop().await
}

#[tokio::test]
async fn ac12_no_map_on_an_older_revision_history_diff_or_print() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    for path in [
        "/admin/documents/JD-1?version=1",
        "/admin/documents/JD-1/history",
        "/admin/documents/JD-1/diff?from=1",
        "/admin/documents/JD-1/print",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert!(!page.body.contains("data-link-map"), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn ac13_each_node_is_named_with_id_title_type_status_and_how_it_is_linked() -> TestResult<()>
{
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    let names: Vec<String> = map_nodes(drawing(&view.body, "w"))
        .iter()
        .map(|t| unescaped(t.get("aria-label").unwrap_or("")))
        .collect();
    assert_eq!(
        names,
        vec![
            "JD-4 Review of the rollout, reviews, draft. Names this document in related_plans",
            "JD-17 Delivery notes, notes, draft. Names this document in related",
            "JD-5 Rollout plan, second take, plans, draft. Successor (previous_plan)",
            "JD-2 Faster rollout, ideas, draft. This document's source_ideas; Names this document in related",
            "JD-3 Slow rollout, issues, draft. This document's source_issues",
            "JD-6 Release notes, notes, draft. Mentioned in the text",
        ]
    );
    // The drawing is a named group; the middle box and the headings are
    // hidden, so a screen reader reads the links alone.
    assert!(
        view.body
            .contains("<g class=\"lm-center\" aria-hidden=\"true\">")
    );
    assert!(
        view.body
            .contains("<g class=\"lm-headings\" aria-hidden=\"true\">")
    );
    // Without a Mermaid block the page keeps the strict policy.
    assert_eq!(view.header("content-security-policy"), Some(CSP));
    server.stop().await
}

#[tokio::test]
async fn the_drawings_sit_in_a_frame_that_centres_them() -> TestResult<()> {
    let server = start_full(|_| {}, map_fixture).await?;
    let cookie = server.login().await?;
    let view = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    let frame = view
        .body
        .find("<div class=\"lm-frame\">")
        .ok_or("no frame")?;
    let first = view
        .body
        .find("class=\"lm-drawing lm-w\"")
        .ok_or("no drawing")?;
    assert!(frame < first);
    let (_, path) = asset_link(&view.body, "app.css").ok_or("app.css not linked")?;
    let css = server.get(&path, Some(&cookie)).await?;
    assert!(css.body.contains(".lm-frame {"), "a frame rule");
    assert!(
        css.body
            .contains(".lm-drawing { display: block; margin-inline: auto;"),
        "centred"
    );
    server.stop().await
}

/// JD-124 D-09: the Project page shows the project key file and writes it
/// from a dialog; a bad file or a stale revision shows the error with the
/// dialog open and the text kept; the history and diff list the key file.
#[tokio::test]
async fn the_project_page_writes_the_project_key_file() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    let section = segment(
        &page.body,
        "aria-labelledby=\"keys-file-heading\"",
        "</section>",
    );
    assert!(section.contains("No project key file"), "{section}");
    assert!(
        page.body
            .contains("action=\"/admin/projects/joedocs/front-matter\"")
            && page.body.contains("name=\"expected_revision\" value=\"1\""),
        "{}",
        page.body
    );
    let path = "/admin/projects/joedocs/front-matter";
    let file = "version = 1\n[keys.team]\ndescription = \"The owning team\"\n";
    let written = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[
                ("content", file),
                ("expected_revision", "1"),
                ("summary", "Team key"),
            ],
        )
        .await?;
    assert_eq!(written.status, 303, "{}", written.body);
    assert_eq!(
        written.header("location"),
        Some("/admin/projects/joedocs?keys=2")
    );
    let page = server
        .get("/admin/projects/joedocs?keys=2", Some(&cookie))
        .await?;
    assert!(
        page.body
            .contains("Wrote the key file of project joedocs: project revision 2"),
        "{}",
        page.body
    );
    let section = segment(
        &page.body,
        "aria-labelledby=\"keys-file-heading\"",
        "</section>",
    );
    assert!(section.contains("[keys.team]"), "{section}");
    key_file_refusals(&server, &cookie, &csrf).await?;
    key_file_history(&server, &cookie).await?;
    let outcomes: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:projects.front_matter")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(
        outcomes,
        ["ok", "conflict", "invalid_argument", "forbidden"]
    );
    server.stop().await
}

/// A stale revision, a bad file and a forged form, after revision 2.
async fn key_file_refusals(server: &Server, cookie: &str, csrf: &str) -> TestResult<()> {
    let path = "/admin/projects/joedocs/front-matter";
    let stale = server
        .post_form(
            path,
            cookie,
            Some(csrf),
            &[("content", "version = 1\n"), ("expected_revision", "1")],
        )
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(stale.body.contains("not 1"), "{}", stale.body);
    let bad = "version = 1\n[keys.x_mine]\n";
    let refused = server
        .post_form(
            path,
            cookie,
            Some(csrf),
            &[("content", bad), ("expected_revision", "2")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("custom keys"), "{}", refused.body);
    let dialog = segment(&refused.body, "<dialog id=\"project-keys\"", "</dialog>");
    assert!(dialog.contains(" open"), "{dialog}");
    assert!(dialog.contains("[keys.x_mine]"), "{dialog}");
    let forged = server
        .post_form(
            path,
            cookie,
            None,
            &[("content", bad), ("expected_revision", "2")],
        )
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    Ok(())
}

/// The project history lists the key file's revision, and its diff opens.
async fn key_file_history(server: &Server, cookie: &str) -> TestResult<()> {
    let history = server
        .get("/admin/projects/joedocs/history", Some(cookie))
        .await?;
    assert!(history.body.contains(".joedocs.toml"), "{}", history.body);
    assert!(history.body.contains("file=KEYS"), "{}", history.body);
    let diff = server
        .get(
            "/admin/projects/joedocs/diff?file=KEYS&from=1&to=2",
            Some(cookie),
        )
        .await?;
    assert_eq!(diff.status, 200, "{}", diff.body);
    assert!(diff.body.contains("[keys.team]"), "{}", diff.body);
    Ok(())
}

/// JD-124 D-09: `/admin/front-matter`, linked from the Projects page,
/// shows the server key file and the built-in list, and writes the
/// server key file.
#[tokio::test]
async fn the_front_matter_page_writes_the_server_key_file() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let projects = server.get("/admin/projects", Some(&cookie)).await?;
    assert!(
        projects.body.contains("href=\"/admin/front-matter\""),
        "{}",
        projects.body
    );
    let page = server.get("/admin/front-matter", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("No server key file"), "{}", page.body);
    assert!(page.body.contains("related_plans"), "the built-in list");
    // JD-164 REQ-10: each type's short forms, beside their patterns.
    let form = |doc_type: &str, pattern: &str, form: &str, file: &str| {
        format!(
            "<tr><td>{doc_type}</td><td><code>{pattern}</code></td>\
             <td><code>{form}</code></td><td><code>{file}</code></td></tr>"
        )
    };
    for row in [
        form("plans", "amendments/*", "AMD{n}", "{n}-*"),
        form("research", "sources/*", "S-{n}", "S-{n}-*"),
    ] {
        assert!(page.body.contains(&row), "{row}\n{}", page.body);
    }
    assert!(!page.body.contains("TASK-{n}"));
    assert!(
        page.body.contains("name=\"expected_revision\" value=\"0\""),
        "{}",
        page.body
    );
    let file = "version = 1\n[keys.team]\ndescription = \"The owning team\"\n\
                [types.notes.files.\"tasks/*\"]\n\
                short_form = { form = \"TASK-{n}\", file = \"{n}-*\" }\n";
    let written = server
        .post_form(
            "/admin/front-matter",
            &cookie,
            Some(&csrf),
            &[("content", file), ("expected_revision", "0")],
        )
        .await?;
    assert_eq!(written.status, 303, "{}", written.body);
    assert_eq!(
        written.header("location"),
        Some("/admin/front-matter?written=1")
    );
    let page = server
        .get("/admin/front-matter?written=1", Some(&cookie))
        .await?;
    assert!(
        page.body.contains("Wrote the server key file: revision 1"),
        "{}",
        page.body
    );
    // The server file's own form, there and on a project's page.
    let row = form("notes", "tasks/*", "TASK-{n}", "{n}-*");
    assert!(page.body.contains(&row), "{}", page.body);
    let project = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    assert!(project.body.contains(&row), "{}", project.body);
    let row = form("plans", "amendments/*", "AMD{n}", "{n}-*");
    assert!(project.body.contains(&row), "{}", project.body);
    let refused = server
        .post_form(
            "/admin/front-matter",
            &cookie,
            Some(&csrf),
            &[("content", "version = 2\n"), ("expected_revision", "1")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let dialog = segment(&refused.body, "<dialog id=\"server-keys\"", "</dialog>");
    assert!(
        dialog.contains(" open") && dialog.contains("version = 2"),
        "{dialog}"
    );
    let outcomes: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool.starts_with("admin:front_matter."))
        .map(|(tool, _, outcome)| format!("{tool} {outcome}"))
        .collect();
    assert_eq!(
        outcomes,
        [
            "admin:front_matter.get ok",
            "admin:front_matter.put ok",
            "admin:front_matter.get ok",
            "admin:front_matter.put invalid_argument"
        ]
    );
    server.stop().await
}

/// JD-124 AMD01-REQ-07: after a conflict, the server key file dialog keeps
/// the text sent and the revision it was based on, so saving it again is
/// refused again instead of overwriting the other administrator's file.
#[tokio::test]
async fn a_conflicting_server_key_file_save_keeps_its_base_revision() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let theirs = "version = 1\n[keys.team]\ndescription = \"Theirs\"\n";
    let mine = "version = 1\n[keys.owner]\ndescription = \"Mine\"\n";
    let path = "/admin/front-matter";
    let first = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[("content", theirs), ("expected_revision", "0")],
        )
        .await?;
    assert_eq!(first.status, 303, "{}", first.body);
    for _ in 0..2 {
        let refused = server
            .post_form(
                path,
                &cookie,
                Some(&csrf),
                &[("content", mine), ("expected_revision", "0")],
            )
            .await?;
        assert_eq!(refused.status, 409, "{}", refused.body);
        let dialog = segment(&refused.body, "<dialog id=\"server-keys\"", "</dialog>");
        assert!(dialog.contains("Mine"), "{dialog}");
        assert!(
            dialog.contains("name=\"expected_revision\" value=\"0\""),
            "{dialog}"
        );
    }
    let page = server.get("/admin/front-matter", Some(&cookie)).await?;
    assert!(page.body.contains("Theirs"), "{}", page.body);
    let dialog = segment(&page.body, "<dialog id=\"server-keys\"", "</dialog>");
    assert!(
        dialog.contains("name=\"expected_revision\" value=\"1\""),
        "{dialog}"
    );
    server.stop().await
}

/// JD-124 AMD01-REQ-07, on the Project page's key file dialog.
#[tokio::test]
async fn a_conflicting_project_key_file_save_keeps_its_base_revision() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let theirs = "version = 1\n[keys.team]\ndescription = \"Theirs\"\n";
    let mine = "version = 1\n[keys.owner]\ndescription = \"Mine\"\n";
    let path = "/admin/projects/joedocs/front-matter";
    let first = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[("content", theirs), ("expected_revision", "1")],
        )
        .await?;
    assert_eq!(first.status, 303, "{}", first.body);
    for _ in 0..2 {
        let refused = server
            .post_form(
                path,
                &cookie,
                Some(&csrf),
                &[("content", mine), ("expected_revision", "1")],
            )
            .await?;
        assert_eq!(refused.status, 409, "{}", refused.body);
        let dialog = segment(&refused.body, "<dialog id=\"project-keys\"", "</dialog>");
        assert!(dialog.contains("Mine"), "{dialog}");
        assert!(
            dialog.contains("name=\"expected_revision\" value=\"1\""),
            "{dialog}"
        );
    }
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    let dialog = segment(&page.body, "<dialog id=\"project-keys\"", "</dialog>");
    assert!(dialog.contains("Theirs"), "{dialog}");
    assert!(
        dialog.contains("name=\"expected_revision\" value=\"2\""),
        "{dialog}"
    );
    server.stop().await
}

/// [`project_fixture`] with two archived single-file notes from before
/// 0.7.0: "Blocked", whose two folder names are then taken by other
/// documents, and "Free"; returns nothing, the IDs are looked up by title.
fn blocked_restore_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    project_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    let note = |title: &str, multifile: bool| NewDocument {
        project: "joedocs".into(),
        doc_type: Some("notes".into()),
        title: title.into(),
        content: "Body\n".into(),
        multifile,
        ..NewDocument::default()
    };
    let blocked = store.create(&actor, note("Blocked", false))?;
    store.archive(&actor, &blocked.id, "old")?;
    let free = store.create(&actor, note("Free", false))?;
    store.archive(&actor, &free.id, "old")?;
    for title in ["Blocked".to_owned(), format!("Blocked ({})", blocked.id)] {
        store.create(&actor, note(&title, true))?;
    }
    Ok(())
}

/// JD-124 AMD02-REQ-04: a web archive restore left single-file (no folder
/// name free) says so in a warning on the document page; an ordinary
/// restore keeps its notice, and an unknown `done` code shows nothing.
#[tokio::test]
async fn a_restore_left_single_file_shows_a_warning() -> TestResult<()> {
    let server = start_full(|_| {}, blocked_restore_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let archive = server.get("/admin/archive", Some(&cookie)).await?;
    let id_of = |title: &str| -> TestResult<String> {
        let at = archive.body.find(title).ok_or(format!("no {title}"))?;
        let before = &archive.body[..at];
        let start = before.rfind("data-archived=\"").ok_or("no row")? + 15;
        let end = start + before[start..].find('"').ok_or("no end")?;
        Ok(before[start..end].to_owned())
    };
    let (blocked, free) = (id_of("Blocked")?, id_of("Free")?);

    let restored = server
        .post_form(
            &format!("/admin/archive/{blocked}/restore"),
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);
    let location = restored.header("location").ok_or("no location")?.to_owned();
    assert_eq!(
        location,
        format!("/admin/documents/{blocked}?done=unarchived-single")
    );
    let view = server.get(&location, Some(&cookie)).await?;
    assert_eq!(view.status, 200, "{}", view.body);
    let warning = segment(
        &view.body,
        "<p class=\"notice warn\" role=\"status\">",
        "</p>",
    );
    assert!(
        warning.contains(&format!(
            "Restored {blocked} from the archive at revision 3, as a single-file document"
        )) && warning.contains("joedocs check")
            && warning.contains("joedocs document convert --all"),
        "{}",
        view.body
    );
    assert!(!view.body.contains("notice ok"), "{}", view.body);

    let ordinary = server
        .post_form(
            &format!("/admin/archive/{free}/restore"),
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    let location = ordinary.header("location").ok_or("no location")?.to_owned();
    assert_eq!(location, format!("/admin/documents/{free}?done=unarchived"));
    let view = server.get(&location, Some(&cookie)).await?;
    assert!(
        view.body.contains(&format!(
            "<p class=\"notice ok\" role=\"status\">Restored {free} from the archive;"
        )),
        "{}",
        view.body
    );
    let unknown = server
        .get(&format!("/admin/documents/{free}?done=nope"), Some(&cookie))
        .await?;
    assert!(
        !unknown.body.contains("class=\"notice ok\"")
            && !unknown
                .body
                .contains("class=\"notice warn\" role=\"status\">Restored"),
        "{}",
        unknown.body
    );
    server.stop().await
}

/// JD-126: the restore's warning shows only while the document is still
/// single-file. Once it is converted, revisiting the restore's address
/// (`done=unarchived-single`, from the browser's history) shows neither the
/// warning nor its rename-and-convert instruction.
#[tokio::test]
async fn a_stale_restore_address_shows_no_warning_after_conversion() -> TestResult<()> {
    let server = start_full(|_| {}, blocked_restore_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let archive = server.get("/admin/archive", Some(&cookie)).await?;
    let at = archive.body.find("Blocked").ok_or("no Blocked")?;
    let before = &archive.body[..at];
    let start = before.rfind("data-archived=\"").ok_or("no row")? + 15;
    let end = start + before[start..].find('"').ok_or("no end")?;
    let blocked = before[start..end].to_owned();
    let restored = server
        .post_form(
            &format!("/admin/archive/{blocked}/restore"),
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    let address = restored.header("location").ok_or("no location")?.to_owned();
    assert_eq!(
        address,
        format!("/admin/documents/{blocked}?done=unarchived-single")
    );

    // The multi-file "Blocked", created two after the restored one, holds
    // its folder name: archiving it lets the conversion through.
    let number: u64 = blocked.trim_start_matches("JD-").parse()?;
    let taker = format!("JD-{}", number + 2);
    let taker_page = server
        .get(&format!("/admin/documents/{taker}"), Some(&cookie))
        .await?;
    assert!(
        taker_page.body.contains("<title>Blocked"),
        "{}",
        taker_page.body
    );
    let archived = server
        .post_form(
            &format!("/admin/documents/{taker}/archive"),
            &cookie,
            Some(&csrf),
            &[("reason", "make room")],
        )
        .await?;
    assert_eq!(archived.status, 303, "{}", archived.body);
    let converted = server
        .post_form(
            &format!("/admin/documents/{blocked}/convert"),
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(converted.status, 303, "{}", converted.body);

    let stale = server.get(&address, Some(&cookie)).await?;
    assert_eq!(stale.status, 200, "{}", stale.body);
    assert!(
        !stale.body.contains("notice warn")
            && !stale.body.contains("as a single-file document")
            && !stale.body.contains("joedocs document convert --all"),
        "{}",
        stale.body
    );
    server.stop().await
}

/// [`project_fixture`] with two plans carrying the custom key `x_plans`.
fn rename_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    project_fixture(store)?;
    for title in ["Rename one", "Rename two"] {
        store.create(
            &Actor::new("laptop-key", "claude-code"),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("plans".into()),
                title: title.into(),
                content: "Body\n".into(),
                front_matter: serde_json::from_value(serde_json::json!({"x_plans": ["JD-1"]}))?,
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// JD-124 REQ-08: the Project page renames a front matter key across the
/// project from a dialog in its Actions menu; a refusal shows the error in
/// the dialog, sent open with the keys kept.
#[tokio::test]
async fn the_project_page_renames_a_front_matter_key() -> TestResult<()> {
    let server = start_full(|_| {}, rename_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    assert!(
        page.body
            .contains("commandfor=\"project-rename-key\" command=\"show-modal\">Rename a front matter key</button>"),
        "{}",
        page.body
    );
    let path = "/admin/projects/joedocs/front-matter/rename";
    let refused = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[("old", "x_plans"), ("new", "colour")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let dialog = segment(
        &refused.body,
        "<dialog id=\"project-rename-key\"",
        "</dialog>",
    );
    assert!(dialog.contains(" open"), "{dialog}");
    assert!(dialog.contains("not a front matter key"), "{dialog}");
    assert!(
        dialog.contains("value=\"x_plans\"") && dialog.contains("value=\"colour\""),
        "{dialog}"
    );
    let renamed = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[("old", "x_plans"), ("new", "related_plans")],
        )
        .await?;
    assert_eq!(renamed.status, 303, "{}", renamed.body);
    let location = renamed.header("location").ok_or("no location")?.to_owned();
    assert_eq!(
        location,
        "/admin/projects/joedocs?renamed=2&old=x_plans&new=related_plans"
    );
    let page = server.get(&location, Some(&cookie)).await?;
    assert!(
        page.body
            .contains("Renamed x_plans to related_plans in 2 documents."),
        "{}",
        page.body
    );
    let odd = server
        .get(
            "/admin/projects/joedocs?renamed=2&old=%3Cb%3E&new=x",
            Some(&cookie),
        )
        .await?;
    assert!(!odd.body.contains("Renamed"), "only key names are shown");
    let forged = server
        .post_form(path, &cookie, None, &[("old", "x_a"), ("new", "x_b")])
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let outcomes: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:front_matter.rename")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(outcomes, ["invalid_argument", "ok", "forbidden"]);
    server.stop().await
}

fn fields_fixture(store: &mut Store) -> TestResult<()> {
    project_fixture(store)?;
    store.create_user("alice", "$argon2id$one-time", &joedocs::auth::OsRandom)?;
    Ok(())
}

/// The fields dialog's refusal of a URL with a token: sent open with the
/// error and the other values kept, without the URL.
async fn fields_refused(server: &Server, cookie: &str, csrf: &str) -> TestResult<()> {
    let refused = server
        .post_form(
            "/admin/projects/joedocs/fields",
            cookie,
            Some(csrf),
            &[
                ("git_origin", "https://me:token@github.com/a/b"),
                ("agent_profile", "Rust, test first"),
                ("owner", "alice"),
            ],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let dialog = segment(&refused.body, "<dialog id=\"project-fields\"", "</dialog>");
    assert!(dialog.contains(" open"), "{dialog}");
    assert!(
        dialog.contains("must not hold user information"),
        "{dialog}"
    );
    assert!(
        dialog.contains("value=\"Rust, test first\"")
            && dialog.contains("<option value=\"alice\" selected>alice</option>"),
        "{dialog}"
    );
    assert!(
        !dialog.contains("token@"),
        "the refused URL is not shown again"
    );
    Ok(())
}

/// JD-124 REQ-10: the Project page shows the project fields and edits them
/// in a dialog from its Actions menu: an empty field clears it, a refusal
/// shows the error in the dialog with the values kept, and each change is
/// audited as `admin:projects.fields`.
#[tokio::test]
async fn the_project_page_sets_the_project_fields() -> TestResult<()> {
    let server = start_full(|_| {}, fields_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    assert!(
        page.body.contains(
            "commandfor=\"project-fields\" command=\"show-modal\">Edit project fields</button>"
        ),
        "{}",
        page.body
    );
    let details = segment(&page.body, "<h2>Details</h2>", "</dl>");
    assert!(
        details.contains("<dt>Git origin</dt><dd><span class=\"hint\">not set</span></dd>")
            && details.contains("<dt>Owner</dt><dd><span class=\"hint\">not set</span></dd>"),
        "{details}"
    );
    let dialog = segment(&page.body, "<dialog id=\"project-fields\"", "</dialog>");
    assert!(
        dialog.contains("<option value=\"alice\">alice</option>"),
        "{dialog}"
    );
    let path = "/admin/projects/joedocs/fields";
    fields_refused(&server, &cookie, &csrf).await?;
    let set = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[
                ("git_origin", "git@github.com:joelee/joedocs-mcp.git"),
                ("agent_profile", "Rust, test first"),
                ("owner", "alice"),
            ],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    let location = set.header("location").ok_or("no location")?.to_owned();
    assert_eq!(location, "/admin/projects/joedocs?fields=1");
    let page = server.get(&location, Some(&cookie)).await?;
    assert!(
        page.body.contains("Changed the project fields of joedocs."),
        "{}",
        page.body
    );
    let details = segment(&page.body, "<h2>Details</h2>", "</dl>");
    assert!(
        details.contains(
            "<dt>Git origin</dt><dd><code>git@github.com:joelee/joedocs-mcp.git</code></dd>"
        ) && details.contains("<dt>Agent profile</dt><dd>Rust, test first</dd>")
            && details.contains("<dt>Owner</dt><dd>alice</dd>"),
        "{details}"
    );
    let cleared = server
        .post_form(
            path,
            &cookie,
            Some(&csrf),
            &[
                ("git_origin", "git@github.com:joelee/joedocs-mcp.git"),
                ("agent_profile", ""),
                ("owner", ""),
            ],
        )
        .await?;
    assert_eq!(cleared.status, 303, "{}", cleared.body);
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    let details = segment(&page.body, "<h2>Details</h2>", "</dl>");
    assert!(
        details.contains("<dt>Agent profile</dt><dd><span class=\"hint\">not set</span></dd>")
            && details.contains("<dt>Owner</dt><dd><span class=\"hint\">not set</span></dd>"),
        "{details}"
    );
    let forged = server
        .post_form(path, &cookie, None, &[("owner", "alice")])
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let outcomes: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:projects.fields")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(outcomes, ["invalid_argument", "ok", "ok", "forbidden"]);
    server.stop().await
}

// --- JD-128 STEP-07: Change status on the document page ------------------------

/// Project `joedocs` with a draft plan, JD-1.
fn status_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("plans".into()),
            title: "Rollout plan".into(),
            content: "# Rollout\n".into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

/// The Change status dialog's options, in order.
fn status_options(body: &str) -> Vec<String> {
    select_options(body, "status-to")
        .into_iter()
        .map(|(value, _, _)| value)
        .collect()
}

#[tokio::test]
async fn change_status_is_offered_to_a_signed_in_user() -> TestResult<()> {
    // Off (JD-156 AMD01-REQ-07): the same valid moves as with it on.
    let (server, alice_initial, _) =
        start_with_two_users_configured(|_| {}, status_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body
            .contains("role=\"menuitem\" commandfor=\"status-dialog\""),
        "{}",
        page.body
    );
    let dialog = segment(&page.body, "<dialog id=\"status-dialog\"", "</dialog>");
    assert_eq!(
        status_options(dialog),
        ["review", "approved", "rejected", "parked"]
    );
    let token = server.login().await?;
    let page = server.get("/admin/documents/JD-1", Some(&token)).await?;
    assert!(!page.body.contains("status-dialog"), "{}", page.body);
    server.stop().await?;

    let (server, alice_initial, _) =
        start_with_two_users_configured(|c| c.status_workflow.enabled = true, status_fixture)
            .await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert!(
        page.body
            .contains("role=\"menuitem\" commandfor=\"status-dialog\" command=\"show-modal\""),
        "{}",
        page.body
    );
    let dialog = segment(&page.body, "<dialog id=\"status-dialog\"", "</dialog>");
    assert!(
        dialog.contains("action=\"/admin/documents/JD-1/status\""),
        "{dialog}"
    );
    assert!(dialog.contains("name=\"revision\" value=\"1\""), "{dialog}");
    assert!(
        dialog.contains("<input id=\"status-reason\" name=\"reason\" required"),
        "{dialog}"
    );
    // Only the statuses a draft plan may go to.
    assert_eq!(
        status_options(dialog),
        ["review", "approved", "rejected", "parked"]
    );
    // An admin token's session sees no action.
    let token = server.login().await?;
    let page = server.get("/admin/documents/JD-1", Some(&token)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains("status-dialog"), "{}", page.body);
    server.stop().await
}

/// A server with the status workflow on, `alice` signed in, and her
/// session's CSRF token.
async fn status_server() -> TestResult<(Server, String, String)> {
    let (server, alice_initial, _) =
        start_with_two_users_configured(|c| c.status_workflow.enabled = true, status_fixture)
            .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    Ok((server, alice, csrf))
}

/// The Change status form's fields.
fn status_change<'a>(
    status: &'a str,
    reason: &'a str,
    revision: &'a str,
) -> [(&'a str, &'a str); 3] {
    [
        ("status", status),
        ("reason", reason),
        ("revision", revision),
    ]
}

/// The outcomes of the audited Change status requests, in order.
fn status_outcomes(server: &Server) -> TestResult<Vec<String>> {
    Ok(server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:documents.status")
        .map(|(_, _, outcome)| outcome)
        .collect())
}

#[tokio::test]
async fn a_status_change_from_the_page_needs_a_user_a_reason_and_an_allowed_status()
-> TestResult<()> {
    let (server, alice, csrf) = status_server().await?;
    let path = "/admin/documents/JD-1/status";
    let forged = server
        .post_form(path, &alice, None, &status_change("review", "Ready", "1"))
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let refused = server
        .post_form(
            path,
            &token,
            Some(&token_csrf),
            &status_change("review", "Ready", "1"),
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(refused.body.contains("signed-in user"), "{}", refused.body);
    let no_reason = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("review", " ", "1"),
        )
        .await?;
    assert_eq!(no_reason.status, 400, "{}", no_reason.body);
    assert!(
        no_reason.body.contains("needs a reason"),
        "{}",
        no_reason.body
    );
    assert!(
        no_reason.body.contains("href=\"/admin/documents/JD-1\""),
        "{}",
        no_reason.body
    );
    let disallowed = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("done", "Skip", "1"),
        )
        .await?;
    assert_eq!(disallowed.status, 400, "{}", disallowed.body);
    assert!(
        disallowed
            .body
            .contains("review, approved, rejected, parked"),
        "{}",
        disallowed.body
    );
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert!(page.body.contains("revision 1"), "nothing was written");
    assert_eq!(
        status_outcomes(&server)?,
        [
            "forbidden",
            "user_required",
            "invalid_argument",
            "invalid_argument"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn a_status_change_from_the_page_records_the_user_and_the_reason() -> TestResult<()> {
    let (server, alice, csrf) = status_server().await?;
    let path = "/admin/documents/JD-1/status";
    let changed = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("review", "Ready for review", "1"),
        )
        .await?;
    assert_eq!(changed.status, 303, "{}", changed.body);
    assert_eq!(
        changed.header("location"),
        Some("/admin/documents/JD-1?done=status")
    );
    // The page now shown is revision 2: a form from revision 1 is stale.
    let stale = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("approved", "Approve", "1"),
        )
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let page = server
        .get("/admin/documents/JD-1?done=status", Some(&alice))
        .await?;
    assert!(
        page.body
            .contains("Changed the status of JD-1 to review; it is now at revision 2."),
        "{}",
        page.body
    );
    // Not offered on an older revision.
    let old = server
        .get("/admin/documents/JD-1?version=1", Some(&alice))
        .await?;
    assert_eq!(old.status, 200, "{}", old.body);
    assert!(!old.body.contains("status-dialog"), "{}", old.body);
    let source = server
        .get("/admin/documents/JD-1?view=source", Some(&alice))
        .await?;
    assert!(source.body.contains("status: review"), "{}", source.body);
    assert!(
        source.body.contains("status_changed_by: alice"),
        "{}",
        source.body
    );
    let history = server
        .get("/admin/documents/JD-1/history", Some(&alice))
        .await?;
    assert!(
        history.body.contains("Ready for review"),
        "{}",
        history.body
    );
    assert!(history.body.contains("alice"), "{}", history.body);
    assert_eq!(status_outcomes(&server)?, ["ok", "conflict"]);
    server.stop().await
}

/// JD-156 REQ-04: with the workflow off a signed-in user changes a status
/// from the page too, to any status of the server, giving a reason.
#[tokio::test]
async fn a_status_change_with_the_workflow_off_needs_a_reason_and_a_known_status() -> TestResult<()>
{
    let (server, alice_initial, _) =
        start_with_two_users_configured(|_| {}, status_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let path = "/admin/documents/JD-1/status";
    for (status, reason, says) in [
        ("done", "", "needs a reason"),
        ("done", " \t ", "needs a reason"),
        ("no-such-status", "Try", "no-such-status"),
        ("draft", "Again", "nothing would change"),
        // Not one of a draft plan's moves (JD-156 AMD01-REQ-07).
        (
            "done",
            "Built by hand",
            "cannot go from draft to done; from draft it may go to: review, approved, rejected, parked",
        ),
    ] {
        let refused = server
            .post_form(
                path,
                &alice,
                Some(&csrf),
                &status_change(status, reason, "1"),
            )
            .await?;
        assert_eq!(refused.status, 400, "{status}: {}", refused.body);
        assert!(refused.body.contains(says), "{status}: {}", refused.body);
        assert!(
            refused.body.contains("href=\"/admin/documents/JD-1\""),
            "{status}: {}",
            refused.body
        );
    }
    let changed = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("rejected", "Settled by hand", "1"),
        )
        .await?;
    assert_eq!(changed.status, 303, "{}", changed.body);
    let source = server
        .get("/admin/documents/JD-1?view=source", Some(&alice))
        .await?;
    assert!(source.body.contains("status: rejected"), "{}", source.body);
    assert!(source.body.contains("revision: 2"), "{}", source.body);
    assert!(
        source.body.contains("status_changed_by: alice"),
        "{}",
        source.body
    );
    let history = server
        .get("/admin/documents/JD-1/history", Some(&alice))
        .await?;
    assert!(history.body.contains("Settled by hand"), "{}", history.body);
    assert_eq!(
        status_outcomes(&server)?,
        [
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "invalid_argument",
            "ok"
        ]
    );
    server.stop().await
}

/// Three plans, one each `parked`, `done` and `superseded`.
fn moved_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    for status in ["parked", "done", "superseded"] {
        store.create(
            &Actor::new("laptop-key", "claude-code"),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("plans".into()),
                status: Some(status.into()),
                title: format!("The {status} plan"),
                content: "Text\n".into(),
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// The statuses the edit page of `id` offers.
async fn edit_choices(server: &Server, cookie: &str, id: &str) -> TestResult<Vec<String>> {
    let page = server
        .get(&format!("/admin/documents/{id}/edit"), Some(cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    Ok(select_options(&page.body, "edit-status")
        .into_iter()
        .map(|(value, _, _)| value)
        .collect())
}

#[tokio::test]
async fn with_the_workflow_off_both_pages_offer_only_the_valid_moves() -> TestResult<()> {
    // JD-156 AMD01-REQ-07: `superseded` is configured to reopen.
    let (server, alice_initial, _) = start_with_two_users_configured(
        |c| {
            c.documents.editable_types = vec!["plans".into()];
            c.status_workflow
                .transitions
                .insert("superseded".into(), vec!["draft".into()]);
        },
        moved_fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for (id, status, next) in [
        ("JD-1", "parked", &["draft", "review"][..]),
        ("JD-2", "done", &[]),
        ("JD-3", "superseded", &["draft"]),
    ] {
        let page = server
            .get(&format!("/admin/documents/{id}"), Some(&alice))
            .await?;
        assert_eq!(status_options(&page.body), next, "{status}");
        // With no move there is no Change status at all.
        assert_eq!(
            page.body.contains("status-dialog"),
            !next.is_empty(),
            "{status}"
        );
        let mut choices = vec![status];
        choices.extend(next);
        assert_eq!(edit_choices(&server, &alice, id).await?, choices);
    }
    // A move that is not offered is refused on both pages, and changes
    // nothing; an unchanged status saves.
    let refused = server
        .post_form(
            "/admin/documents/JD-1/status",
            &alice,
            Some(&csrf),
            &status_change("approved", "Skip ahead", "1"),
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let refused = server
        .post_form(
            "/admin/documents/JD-1/edit",
            &alice,
            Some(&csrf),
            &edit_form("1", "Changed\n", "", "approved", "Skip ahead"),
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("cannot go from parked to approved; from parked it may go to: draft, review"),
        "{}",
        refused.body
    );
    let source = server
        .get("/admin/documents/JD-1?view=source", Some(&alice))
        .await?;
    assert!(source.body.contains("status: parked"), "{}", source.body);
    assert!(source.body.contains("revision: 1"), "{}", source.body);
    for (status, revision) in [("parked", "1"), ("review", "2")] {
        let text = format!("Now {status}\n");
        let saved = server
            .post_form(
                "/admin/documents/JD-1/edit",
                &alice,
                Some(&csrf),
                &edit_form(revision, &text, "", status, ""),
            )
            .await?;
        assert_eq!(saved.status, 303, "{status}: {}", saved.body);
    }
    // A page shown before the document changed conflicts, whatever it asks.
    for (path, form) in [
        ("status", status_change("rejected", "Late", "1").to_vec()),
        ("edit", edit_form("1", "Late\n", "", "draft", "Late")),
    ] {
        let late = server
            .post_form(
                &format!("/admin/documents/JD-1/{path}"),
                &alice,
                Some(&csrf),
                &form,
            )
            .await?;
        assert_eq!(late.status, 409, "{path}: {}", late.body);
    }
    server.stop().await
}

#[tokio::test]
async fn a_status_that_lists_only_itself_has_no_move() -> TestResult<()> {
    // JD-156 AMD02-REQ-02: `parked` names itself, `done` itself and a
    // status this server does not have.
    let (server, alice_initial, _) = start_with_two_users_configured(
        |c| {
            c.documents.editable_types = vec!["plans".into()];
            let transitions = &mut c.status_workflow.transitions;
            transitions.insert("parked".into(), vec!["parked".into()]);
            transitions.insert("done".into(), vec!["done".into(), "elsewhere".into()]);
        },
        moved_fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for (id, status) in [("JD-1", "parked"), ("JD-2", "done")] {
        let page = server
            .get(&format!("/admin/documents/{id}"), Some(&alice))
            .await?;
        assert!(!page.body.contains("status-dialog"), "{status}");
        assert_eq!(edit_choices(&server, &alice, id).await?, [status]);
        for (path, form) in [
            ("status", status_change("draft", "Reopen", "1").to_vec()),
            ("edit", edit_form("1", "Changed\n", "", "draft", "Reopen")),
        ] {
            let refused = server
                .post_form(
                    &format!("/admin/documents/{id}/{path}"),
                    &alice,
                    Some(&csrf),
                    &form,
                )
                .await?;
            assert_eq!(refused.status, 400, "{id} {path}: {}", refused.body);
            let says = format!("from {status} it may go to: none");
            assert!(refused.body.contains(&says), "{path}: {}", refused.body);
        }
    }
    server.stop().await
}

#[tokio::test]
async fn a_variable_is_never_filled_as_a_status() -> TestResult<()> {
    // JD-156 AMD02-REQ-03: the write would fill `${api_key_name}` with the
    // user's name, here a status the parked plan may not go to, and one it
    // may.
    for enabled in [false, true] {
        let (server, first, second) = start_with_users_named(
            ["approved", "review"],
            move |c| {
                c.documents.editable_types = vec!["plans".into()];
                c.status_workflow.enabled = enabled;
                c.status_workflow.initial =
                    ["parked", "done", "superseded"].map(str::to_owned).to_vec();
            },
            moved_fixture,
        )
        .await?;
        for (user, initial) in [("approved", first), ("review", second)] {
            let (cookie, csrf, _) = signed_in_as(&server, user, &initial).await?;
            for (path, form) in [
                (
                    "status",
                    status_change("${api_key_name}", "Named so", "1").to_vec(),
                ),
                (
                    "edit",
                    edit_form("1", "Changed\n", "", "${api_key_name}", "Named so"),
                ),
            ] {
                let refused = server
                    .post_form(
                        &format!("/admin/documents/JD-1/{path}"),
                        &cookie,
                        Some(&csrf),
                        &form,
                    )
                    .await?;
                assert_eq!(refused.status, 400, "{user} {path}: {}", refused.body);
                assert!(
                    refused.body.contains("${api_key_name}")
                        && refused.body.contains("is not one of: draft, review, "),
                    "{user} {path}: {}",
                    refused.body
                );
            }
            let source = server
                .get("/admin/documents/JD-1?view=source", Some(&cookie))
                .await?;
            for kept in ["status: parked", "revision: 1", "Text"] {
                assert!(source.body.contains(kept), "{kept}: {}", source.body);
            }
        }
        server.stop().await?;
    }
    Ok(())
}

/// [`status_fixture`], then the sub-file `builder/log` added (revision 2)
/// and changed (revision 3): the main file is still at revision 1.
fn status_fixture_with_log(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewFile, Replacement};
    status_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    store.create_file(
        &actor,
        &NewFile {
            document_id: "JD-1".into(),
            file: "builder/log".into(),
            content: "Started\n".into(),
            ..NewFile::default()
        },
    )?;
    let edit = [Replacement {
        old: "Started".into(),
        new: "Started; step 1 done".into(),
    }];
    store.edit_file(&actor, "JD-1", "builder/log", &edit, Some(2), None)?;
    Ok(())
}

/// AMD01-REQ-05 (JD-129 MED-02): the web Change status conflicts when any
/// file of the document changed since the revision the form showed, a
/// sub-file included, and writes nothing; the current revision succeeds.
#[tokio::test]
async fn a_status_change_from_the_page_conflicts_on_any_change_to_the_document() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        |c| c.status_workflow.enabled = true,
        status_fixture_with_log,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let path = "/admin/documents/JD-1/status";
    // A form shown at revision 2: only `builder/log` changed since.
    let stale = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("approved", "Approve", "2"),
        )
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let source = server
        .get("/admin/documents/JD-1?view=source", Some(&alice))
        .await?;
    assert!(source.body.contains("status: draft"), "nothing was written");
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    let dialog = segment(&page.body, "<dialog id=\"status-dialog\"", "</dialog>");
    assert!(dialog.contains("name=\"revision\" value=\"3\""), "{dialog}");
    let changed = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &status_change("approved", "Approve", "3"),
        )
        .await?;
    assert_eq!(changed.status, 303, "{}", changed.body);
    assert_eq!(status_outcomes(&server)?, ["conflict", "ok"]);
    server.stop().await
}

/// Project `parks` with one parked plan that needs attention, PK-1, and
/// project `busy` with five draft plans that do.
fn parked_attention_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    let actor = Actor::new("laptop-key", "claude-code");
    store.add_project("parks", "PK", None)?;
    store.add_project("busy", "BU", None)?;
    let mut make = |project: &str, title: String, status: &str| {
        store.create(
            &actor,
            NewDocument {
                project: project.into(),
                doc_type: Some("plans".into()),
                status: Some(status.into()),
                title,
                content: "Body\n".into(),
                front_matter: serde_json::from_value(serde_json::json!({"attention": "Decide"}))
                    .unwrap_or_default(),
                ..NewDocument::default()
            },
        )
    };
    make("parks", "Parked plan".into(), "parked")?;
    for n in 1..=5 {
        make("busy", format!("Busy plan {n}"), "draft")?;
    }
    Ok(())
}

/// AMD01-REQ-12 (JD-129 MED-09): the project page's and the Overview's
/// attention links name every status their count includes, so the Board
/// they open shows a parked document that needs attention; the Board's
/// own default still leaves it out.
#[tokio::test]
async fn the_attention_links_open_a_board_with_every_counted_document() -> TestResult<()> {
    let server = start_full(|_| {}, parked_attention_fixture).await?;
    let cookie = server.login().await?;
    let counted = "draft,review,approved,in-progress,parked";
    let page = server.get("/admin/projects/parks", Some(&cookie)).await?;
    let documents = segment(
        &page.body,
        "aria-labelledby=\"documents-heading\"",
        "</article>",
    );
    let link = format!("/admin/board?project=parks&#38;status={counted}&#38;attention=1");
    assert!(
        documents.contains(&format!("<a href=\"{link}\">1</a>")),
        "{documents}"
    );
    let board = server
        .get(&link.replace("&#38;", "&"), Some(&cookie))
        .await?;
    assert_eq!(board.status, 200, "{}", board.body);
    assert_eq!(board_cards(&board.body), ["PK-1"]);
    let default = server
        .get("/admin/board?project=parks&attention=1", Some(&cookie))
        .await?;
    assert_eq!(
        board_cards(&default.body),
        Vec::<String>::new(),
        "Active only"
    );

    let overview = server.get("/admin/", Some(&cookie)).await?;
    let more = format!("/admin/board?status={counted}&#38;attention=1");
    assert!(
        overview
            .body
            .contains(&format!("<a href=\"{more}\">View more…</a>")),
        "{}",
        overview.body
    );
    let board = server
        .get(&more.replace("&#38;", "&"), Some(&cookie))
        .await?;
    let mut cards = board_cards(&board.body);
    cards.sort();
    assert_eq!(cards, ["BU-1", "BU-2", "BU-3", "BU-4", "BU-5", "PK-1"]);
    server.stop().await
}

// --- JD-128 STEP-08: the built mark and the amendment number --------------------

/// Plans for the built mark, BL-1 to BL-8 in this order.
fn board_built_fixture(store: &mut Store) -> TestResult<()> {
    use serde_json::json;
    store.add_project("build", "BL", Some("Build"))?;
    for (status, title, fields) in [
        (
            "review",
            "Built",
            json!({"implementation_status": "completed"}),
        ),
        (
            "review",
            "Built after 01",
            json!({"implementation_status": "completed", "amendment": 1}),
        ),
        (
            "review",
            "In review",
            json!({"implementation_status": "in-review"}),
        ),
        (
            "review",
            "Fresh",
            json!({"implementation_status": "not-started"}),
        ),
        ("review", "No build", json!({})),
        (
            "in-progress",
            "Fixing 02",
            json!({"implementation_status": "fixing", "amendment": 2, "current_step": "AMD02-STEP-01"}),
        ),
        (
            "in-progress",
            "Building",
            json!({"implementation_status": "in-progress", "current_step": "STEP-03"}),
        ),
        (
            "approved",
            "Built, approved",
            json!({"implementation_status": "completed"}),
        ),
    ] {
        board_doc(store, ("build", "plans", status), title, fields)?;
    }
    Ok(())
}

#[tokio::test]
async fn the_board_marks_built_plans_in_review_with_their_amendment() -> TestResult<()> {
    let server = start_full(|_| {}, board_built_fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/board", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for (id, state, label, title, text) in [
        ("BL-1", "completed", "Built", "Built", "built"),
        (
            "BL-2",
            "completed",
            "Built, after amendment 01",
            "Built, after amendment 01",
            "built (01)",
        ),
        ("BL-3", "in-review", "Built", "Built", "built"),
    ] {
        let card = board_card(&page.body, id);
        for part in [
            format!("data-building=\"{state}\""),
            format!("aria-label=\"{label}\""),
            format!("title=\"{title}\""),
            format!("<span class=\"bcard-step\">{text}</span>"),
            "&#127959;&#65039;".to_owned(),
        ] {
            assert!(card.contains(&part), "{id}: {part}: {card}");
        }
    }
    // A plan in review with no build, or one not started, has no mark;
    // nor has a built plan that is not in review.
    for id in ["BL-4", "BL-5", "BL-8"] {
        let card = board_card(&page.body, id);
        assert!(
            !card.is_empty() && !card.contains("data-building") && !card.contains("bcard-build"),
            "{id}: {card}"
        );
    }
    // A plan being built is in-progress under the 0.7.1 workflow; the
    // fixing mark names its amendment.
    let fixing = board_card(&page.body, "BL-6");
    for part in [
        "data-building=\"fixing\"",
        "aria-label=\"Being built, fixing (02), AMD02-STEP-01\"",
        "title=\"Being built (fixing (02)): AMD02-STEP-01\"",
    ] {
        assert!(fixing.contains(part), "{part}: {fixing}");
    }
    let building = board_card(&page.body, "BL-7");
    assert!(
        building.contains("aria-label=\"Being built, STEP-03\""),
        "{building}"
    );
    Ok(())
}

// --- JD-128 STEP-12: Fix front matter keys on the project page -----------------

/// A project with keys the list refuses, written with the check off: KF-1
/// has `legacy` and `colour`, KF-2 `legacy` beside a taken `x_legacy`.
fn key_fix_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    store.add_project("fixes", "KF", Some("Fixes"))?;
    for (title, front_matter) in [
        (
            "Fix one",
            serde_json::json!({"legacy": "a", "colour": "red"}),
        ),
        (
            "Fix two",
            serde_json::json!({"legacy": "b", "x_legacy": "c"}),
        ),
    ] {
        store.create(
            &Actor::new("laptop-key", "claude-code"),
            NewDocument {
                project: "fixes".into(),
                doc_type: Some("notes".into()),
                title: title.into(),
                content: "Body\n".into(),
                front_matter: serde_json::from_value(front_matter)?,
                multifile: true,
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// JD-128 REQ-08: the project page's Fix front matter keys opens a dialog
/// with the dry run; confirming fixes and names the revisions; the page
/// says what is left.
#[tokio::test]
async fn the_project_page_fixes_front_matter_keys() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        key_fix_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/projects/fixes", Some(&cookie)).await?;
    assert!(
        page.body.contains(
            "<a role=\"menuitem\" href=\"/admin/projects/fixes?fix=keys\">Fix front matter keys</a>"
        ),
        "{}",
        page.body
    );
    // The dialog is sent open only when asked for, with the dry run.
    let closed = segment(&page.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    assert!(
        !closed.contains(" open") && !closed.contains("KF-1"),
        "{closed}"
    );
    let asked = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    assert_eq!(asked.status, 200);
    let dialog = segment(&asked.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    for part in [
        " open>",
        "<a href=\"/admin/documents/KF-1\">KF-1</a>",
        "<code>legacy</code>",
        "Rename to <code>x_legacy</code>",
        "Rename to <code>x_colour</code>",
        "Skip: <code>x_legacy</code> is already set",
        "3 problems: 2 to fix, 1 skipped, 0 to add by hand.",
        "<button type=\"submit\" autofocus>Fix 2 keys</button>",
        "action=\"/admin/projects/fixes/front-matter/fix\"",
    ] {
        assert!(dialog.contains(part), "{part}: {dialog}");
    }
    let path = "/admin/projects/fixes/front-matter/fix";
    let forged = server.post_form(path, &cookie, None, &[]).await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let digest = asked.field("digest").ok_or("no digest")?;
    let fixed = server
        .post_form(path, &cookie, Some(&csrf), &[("digest", &digest)])
        .await?;
    assert_eq!(fixed.status, 303, "{}", fixed.body);
    let location = fixed.header("location").ok_or("no location")?.to_owned();
    assert_eq!(location, "/admin/projects/fixes?keys_fixed=KF-1.2&left=1");
    let after = server.get(&location, Some(&cookie)).await?;
    assert!(
        after.body.contains(
            "Fixed front matter keys: KF-1 revision 2. 1 problem is left: see Fix front matter keys in the Actions menu."
        ),
        "{}",
        after.body
    );
    let odd = server
        .get(
            "/admin/projects/fixes?keys_fixed=%3Cb%3E.2&left=1",
            Some(&cookie),
        )
        .await?;
    assert!(
        !odd.body.contains("Fixed front matter keys"),
        "only IDs and numbers are shown"
    );
    // What is left: the skip alone, and no fix button.
    let left = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let dialog = segment(&left.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    assert!(
        dialog.contains("1 problem: 0 to fix, 1 skipped") && !dialog.contains("type=\"submit\""),
        "{dialog}"
    );
    let outcomes: Vec<String> = server
        .audit()?
        .into_iter()
        .filter(|(tool, _, _)| tool == "admin:front_matter.fix")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(outcomes, ["forbidden", "ok"]);
    server.stop().await
}

/// A file changed by hand refuses the fix: the dialog comes back open with
/// what was wrong, and nothing is written.
#[tokio::test]
async fn a_refused_key_fix_shows_what_was_wrong_in_the_dialog() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        key_fix_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let file = server
        .dir
        .path()
        .join("vault/fixes/notes/Fix two/Fix two.md");
    let text = std::fs::read_to_string(&file)?;
    std::fs::write(&file, text.replace("Body", "Edited by hand"))?;
    let refused = server
        .post_form(
            "/admin/projects/fixes/front-matter/fix",
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_ne!(refused.status, 303, "{}", refused.body);
    let dialog = segment(
        &refused.body,
        "<dialog id=\"project-fix-keys\"",
        "</dialog>",
    );
    assert!(
        dialog.contains(" open>") && dialog.contains("outside JoeDocs"),
        "{dialog}"
    );
    let one = std::fs::read_to_string(
        server
            .dir
            .path()
            .join("vault/fixes/notes/Fix one/Fix one.md"),
    )?;
    assert!(one.contains("legacy: a"), "{one}");
    server.stop().await
}

/// An issue valid but for its `severity`, with a key too long to take
/// `x_`, written with the check off (JD-128 AMD01-REQ-07 and REQ-08).
fn unfixable_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    store.add_project("fixes", "KF", Some("Fixes"))?;
    let mut front_matter = serde_json::json!({
        "kind": "bug", "severity": "huge", "repository": "o/r",
        "found_in": "0.7.0", "reported_by": "user"
    });
    front_matter["k".repeat(64)] = serde_json::json!(1);
    store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: "fixes".into(),
            doc_type: Some("issues".into()),
            title: "Huge".into(),
            content: "Body\n".into(),
            front_matter: serde_json::from_value(front_matter)?,
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

/// JD-128 AMD01-REQ-07 and REQ-08: the project page's dry run shows a
/// required key the fix renames away as one to add by hand, and an `x_`
/// name too long to use as a skip with the reason; after the fix the page
/// says both are left.
#[tokio::test]
async fn the_project_page_shows_what_the_fix_leaves() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        unfixable_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let asked = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let dialog = segment(&asked.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    for part in [
        "Rename to <code>x_severity</code>",
        "is required for an issues document</td><td>Add it by hand",
        "would not be a key name (up to 64 letters, digits, &#39;_&#39; or &#39;-&#39;); rename it by hand",
        "3 problems: 1 to fix, 1 skipped, 1 to add by hand.",
    ] {
        assert!(dialog.contains(part), "{part}: {dialog}");
    }
    let digest = asked.field("digest").ok_or("no digest")?;
    let fixed = server
        .post_form(
            "/admin/projects/fixes/front-matter/fix",
            &cookie,
            Some(&csrf),
            &[("digest", &digest)],
        )
        .await?;
    let location = fixed.header("location").ok_or("no location")?.to_owned();
    let after = server.get(&location, Some(&cookie)).await?;
    assert!(
        after.body.contains(
            "Fixed front matter keys: KF-1 revision 2. 2 problems are left: see Fix front matter keys in the Actions menu."
        ),
        "{location}: {}",
        segment(&after.body, "<main", "</h1>")
    );
    server.stop().await
}

/// A document whose `owner_team` a server key file lists, and that file
/// committed as an older release could have written it, so it is left out
/// of the key list (JD-128 AMD01-REQ-10).
fn left_out_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::history::History as _;
    use joedocs::store::{Actor, NewDocument};
    store.add_project("fixes", "KF", Some("Fixes"))?;
    store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: "fixes".into(),
            doc_type: Some("notes".into()),
            title: "Team".into(),
            content: "Body\n".into(),
            front_matter: serde_json::from_value(serde_json::json!({"owner_team": "ops"}))?,
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    let paths = store.paths().clone();
    std::fs::write(
        paths.home.join(".joedocs.toml"),
        "version = 1\n[keys.owner_team]\ndescription = \"The team\"\n\
         [keys.status_changed]\ndescription = \"When\"\n",
    )?;
    GitCli::new(paths.git_dir(), &paths.home).commit(&joedocs::history::Commit {
        paths: vec![".joedocs.toml".into()],
        author: "admin".into(),
        at: jiff::Timestamp::from_second(1_793_000_100)?,
        message: "Update .joedocs.toml\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n".into(),
    })?;
    store.reindex()?;
    Ok(())
}

/// JD-128 AMD01-REQ-10: the project page's preview names a left-out key
/// file and offers no fix; a posted fix writes nothing.
#[tokio::test]
async fn the_project_page_offers_no_fix_while_a_key_file_is_left_out() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        left_out_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let asked = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let dialog = segment(&asked.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    assert!(
        dialog.contains("<li><code>.joedocs.toml: left out of the key list: ")
            && dialog.contains("Fix or rewrite the key file first.")
            && !dialog.contains("type=\"submit\"")
            && !dialog.contains("owner_team"),
        "{dialog}"
    );
    let file = server.dir.path().join("vault/fixes/notes/Team/Team.md");
    let text = std::fs::read_to_string(&file)?;
    // The dialog offers no fix, so a post has no preview to confirm.
    let fixed = server
        .post_form(
            "/admin/projects/fixes/front-matter/fix",
            &cookie,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(fixed.status, 409, "{}", fixed.body);
    assert_eq!(std::fs::read_to_string(&file)?, text);
    server.stop().await
}

/// JD-128 AMD01-REQ-09 (JD-129 MED-06): the confirmation applies only the
/// fix its preview showed. After a key file changes what the fix does, the
/// old preview's confirmation writes nothing and shows the fix as it is
/// now, with a message; confirming that applies it.
#[tokio::test]
async fn the_fix_confirms_only_the_preview_it_showed() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        key_fix_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let preview = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let old = preview.field("digest").ok_or("no digest")?;
    assert_eq!(old.len(), 64, "{old}");
    // The project's key file now lists `legacy`, so the fix no longer
    // renames it.
    let written = server
        .post_form(
            "/admin/projects/fixes/front-matter",
            &cookie,
            Some(&csrf),
            &[
                (
                    "content",
                    "version = 1\n[keys.legacy]\ndescription = \"Kept\"\n",
                ),
                ("expected_revision", "0"),
            ],
        )
        .await?;
    assert_eq!(written.status, 303, "{}", written.body);
    let one = server
        .dir
        .path()
        .join("vault/fixes/notes/Fix one/Fix one.md");
    let text = std::fs::read_to_string(&one)?;
    let path = "/admin/projects/fixes/front-matter/fix";
    let stale = server
        .post_form(path, &cookie, Some(&csrf), &[("digest", &old)])
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert_eq!(std::fs::read_to_string(&one)?, text, "nothing was written");
    let dialog = segment(&stale.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    assert!(
        dialog.contains(" open>")
            && dialog.contains("The fix changed since you opened it. Check it again.")
            && dialog.contains("Rename to <code>x_colour</code>")
            && !dialog.contains("Rename to <code>x_legacy</code>"),
        "{dialog}"
    );
    let fresh = stale.field("digest").ok_or("no fresh digest")?;
    assert_ne!(fresh, old);
    let fixed = server
        .post_form(path, &cookie, Some(&csrf), &[("digest", &fresh)])
        .await?;
    assert_eq!(
        fixed.header("location"),
        Some("/admin/projects/fixes?keys_fixed=KF-1.2"),
        "{}",
        fixed.body
    );
    let after = std::fs::read_to_string(&one)?;
    assert!(
        after.contains("x_colour: red") && after.contains("\nlegacy: a"),
        "{after}"
    );
    server.stop().await
}

// --- JD-137 amendment 02: reserved key file patterns in the fix dialog -------

/// A key file as 0.7.1 could have committed it: a file pattern starting
/// with `~` (reserved from 0.7.2) beside a pattern that merges.
const RESERVED_PATTERN: &str = "version = 1\n\
    [types.notes.files.\"~drafts/*\".keys.draft_of]\ndescription = \"A draft\"\n\
    [types.notes.files.\"later/*\".keys.later_of]\ndescription = \"Kept\"\n";

/// Commits [`RESERVED_PATTERN`] as the key file at `path` through the
/// history, as an older release wrote it, then reindexes.
fn committed_reserved_pattern(store: &mut Store, path: &str) -> TestResult<()> {
    use joedocs::history::History as _;
    let paths = store.paths().clone();
    let full = paths.home.join(path);
    if let Some(dir) = full.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(full, RESERVED_PATTERN)?;
    GitCli::new(paths.git_dir(), &paths.home).commit(&joedocs::history::Commit {
        paths: vec![path.into()],
        author: "admin".into(),
        at: jiff::Timestamp::from_second(1_793_000_100)?,
        message: format!("Update {path}\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n"),
    })?;
    store.reindex()?;
    Ok(())
}

/// Project `fixes` with a document whose `owner_team` the key list refuses
/// and the fix renames, and a project key file holding a `~` pattern.
fn reserved_pattern_fixture(store: &mut Store) -> TestResult<()> {
    team_document(store)?;
    committed_reserved_pattern(store, "fixes/.joedocs.toml")
}

/// Project `fixes` with a document holding `owner_team`, which no key
/// file lists.
fn team_document(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    store.add_project("fixes", "KF", Some("Fixes"))?;
    store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: "fixes".into(),
            doc_type: Some("notes".into()),
            title: "Team".into(),
            content: "Body\n".into(),
            front_matter: serde_json::from_value(serde_json::json!({"owner_team": "ops"}))?,
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

/// The removal guidance the dialog gives for a reserved pattern.
const RESERVED_GUIDANCE: [&str; 3] = [
    "Edit front matter keys",
    "<a href=\"/admin/front-matter\">Front matter keys</a>",
    "<code>joedocs front-matter put</code>",
];

/// JD-137 AMD02-REQ-01 (JD-139 R2-LOW-01): the Fix front matter keys
/// dialog lists a reserved key file pattern, with how to remove it, not as
/// an error, and counts it as `front-matter check` does; after the fix the
/// message and the reopened dialog agree on what is left.
#[tokio::test]
async fn the_project_page_lists_a_reserved_key_file_pattern() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        reserved_pattern_fixture,
    )
    .await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let note = "<code>fixes/.joedocs.toml: file pattern types.notes.files.&#34;~drafts/*&#34; left out of the key list: \
                names starting with `~` are reserved for JoeDocs; remove it from the key file</code>";
    let asked = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let dialog = segment(&asked.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    for part in [
        note,
        "Rename to <code>x_owner_team</code>",
        "2 problems: 1 to fix, 0 skipped, 0 to add by hand, 1 reserved file pattern to remove by hand.",
        "Fix 1 key</button>",
    ]
    .into_iter()
    .chain(RESERVED_GUIDANCE)
    {
        assert!(dialog.contains(part), "{part}: {dialog}");
    }
    assert!(
        !dialog.contains("notice error") && !dialog.contains("role=\"alert\""),
        "{dialog}"
    );
    // The pattern's section comes before the rows.
    assert!(dialog.find(note) < dialog.find("x_owner_team"), "{dialog}");
    let digest = asked.field("digest").ok_or("no digest")?;
    let fixed = server
        .post_form(
            "/admin/projects/fixes/front-matter/fix",
            &cookie,
            Some(&csrf),
            &[("digest", &digest)],
        )
        .await?;
    let location = fixed.header("location").ok_or("no location")?.to_owned();
    assert!(location.ends_with("&left=1"), "{location}");
    let after = server.get(&location, Some(&cookie)).await?;
    assert!(
        after.body.contains(
            "Fixed front matter keys: KF-1 revision 2. 1 problem is left: see Fix front matter keys in the Actions menu."
        ),
        "{}",
        segment(&after.body, "<main", "</h1>")
    );
    let again = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let dialog = segment(&again.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    for part in [
        note,
        "1 problem: 0 to fix, 0 skipped, 0 to add by hand, 1 reserved file pattern to remove by hand.",
        "command=\"close\" autofocus>Close</button>",
    ]
    .into_iter()
    .chain(RESERVED_GUIDANCE)
    {
        assert!(dialog.contains(part), "{part}: {dialog}");
    }
    assert!(
        !dialog.contains("No front matter key problems in this project.")
            && !dialog.contains("type=\"submit\"")
            && !dialog.contains("<table>"),
        "{dialog}"
    );
    server.stop().await
}

/// JD-137 AMD02-REQ-01: a reserved pattern in the server's key file is
/// listed once, with how to remove it, in a project with nothing to fix.
#[tokio::test]
async fn the_project_page_lists_the_servers_reserved_pattern_once() -> TestResult<()> {
    let server = start_full(
        |c| c.documents.front_matter_keys = joedocs::config::FrontMatterKeys::Off,
        |store| {
            store.add_project("fixes", "KF", Some("Fixes"))?;
            committed_reserved_pattern(store, ".joedocs.toml")
        },
    )
    .await?;
    let cookie = server.login().await?;
    let asked = server
        .get("/admin/projects/fixes?fix=keys", Some(&cookie))
        .await?;
    let dialog = segment(&asked.body, "<dialog id=\"project-fix-keys\"", "</dialog>");
    let note = "<code>.joedocs.toml: file pattern types.notes.files.&#34;~drafts/*&#34; left out of the key list: ";
    assert_eq!(dialog.matches(note).count(), 1, "{dialog}");
    for part in [
        "1 problem: 0 to fix, 0 skipped, 0 to add by hand, 1 reserved file pattern to remove by hand.",
        "command=\"close\" autofocus>Close</button>",
    ]
    .into_iter()
    .chain(RESERVED_GUIDANCE)
    {
        assert!(dialog.contains(part), "{part}: {dialog}");
    }
    assert!(
        !dialog.contains("No front matter key problems in this project.")
            && !dialog.contains("role=\"alert\""),
        "{dialog}"
    );
    server.stop().await
}

// --- JD-137 STEP-11: comments in the web interface ---------------------------

/// `status_fixture`, plus a second document with no comments and three
/// comments on JD-1 written by an agent's key: JD-1-1, an edited reply
/// JD-1-2, and JD-1-3, removed by an administrator.
fn comments_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument};
    status_fixture(store)?;
    let agent = Actor::new("laptop-key", "claude-code").with_key("key-1");
    store.create(
        &agent,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Quiet note".into(),
            content: "# Quiet\n".into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    for (content, reply_to) in [
        ("First **point**", None),
        ("A reply", Some("JD-1-1")),
        ("Removed text, for the record", None),
    ] {
        store.add_comment(
            &agent,
            &NewComment {
                document_id: "JD-1",
                content,
                reply_to,
            },
        )?;
    }
    store.edit_comment(&agent, "JD-1-2", "A reply, edited")?;
    let admin = Actor::new("admin", "joedocs-cli");
    store.remove_comment(&admin, "JD-1-3", "Off topic")?;
    Ok(())
}

/// A server with `comments_fixture`, and alice and bob's initial passwords.
async fn comments_server(edit: impl FnOnce(&mut Config)) -> TestResult<(Server, String, String)> {
    start_with_two_users_configured(edit, comments_fixture).await
}

/// `(author, subject)` of every history commit, newest first.
fn commits(server: &Server) -> TestResult<Vec<(String, String)>> {
    let output = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(server.dir.path().join("state/history.git"))
        .args(["log", "--format=%an%x09%s"])
        .output()?;
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(a, s)| (a.to_owned(), s.to_owned()))
        .collect())
}

/// The outcomes of the audited requests to `tool`, in order.
fn outcomes_of(server: &Server, tool: &str) -> TestResult<Vec<String>> {
    Ok(server
        .audit()?
        .into_iter()
        .filter(|(t, _, _)| t == tool)
        .map(|(_, _, outcome)| outcome)
        .collect())
}

#[tokio::test]
async fn the_comments_tab_shows_before_the_first_comment() -> TestResult<()> {
    let (server, alice_initial, _) = comments_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // Without comments too (JD-159 REQ-03): on the page and its History,
    // and the tab's page says so and offers the first one.
    for path in ["/admin/documents/JD-2", "/admin/documents/JD-2/history"] {
        let quiet = server.get(path, Some(&alice)).await?;
        assert_eq!(quiet.status, 200, "{}", quiet.body);
        let tabs = segment(&quiet.body, "<nav class=\"tabs\"", "</nav>");
        assert!(
            tabs.contains("<a href=\"/admin/documents/JD-2/comments\">Comments (0)</a>"),
            "{path}: {tabs}"
        );
    }
    let quiet = server
        .get("/admin/documents/JD-2/comments", Some(&alice))
        .await?;
    assert_eq!(quiet.status, 200, "{}", quiet.body);
    assert!(quiet.body.contains("No comments yet."), "{}", quiet.body);
    assert!(
        quiet.body.contains(
            "<a class=\"button\" href=\"/admin/documents/JD-2/comments/new\">New Comment</a>"
        ),
        "{}",
        quiet.body
    );
    server.stop().await
}

#[tokio::test]
async fn the_comments_tab_lists_every_comment() -> TestResult<()> {
    let (server, alice_initial, _) = comments_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // The tab, with the count of live comments, on the main page.
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    let tabs = segment(&page.body, "<nav class=\"tabs\"", "</nav>");
    assert!(
        tabs.contains("<a href=\"/admin/documents/JD-1/comments\">Comments (2)</a>"),
        "{tabs}"
    );
    // Add new comment… in the Actions menu, for a signed-in user.
    assert!(
        page.body.contains(
            "<a role=\"menuitem\" href=\"/admin/documents/JD-1/comments/new\">Add new comment…</a>"
        ),
        "{}",
        page.body
    );
    // The tab's own page.
    let tab = server
        .get("/admin/documents/JD-1/comments", Some(&alice))
        .await?;
    assert_eq!(tab.status, 200, "{}", tab.body);
    let tabs = segment(&tab.body, "<nav class=\"tabs\"", "</nav>");
    assert!(
        tabs.contains(
            "<a href=\"/admin/documents/JD-1/comments\" aria-current=\"page\">Comments (2)</a>"
        ),
        "{tabs}"
    );
    assert!(
        tabs.contains("href=\"/admin/documents/JD-1/history\""),
        "{tabs}"
    );
    let first = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c1\"",
        "</article>",
    );
    assert!(first.contains("<code>JD-1-1</code>"), "{first}");
    assert!(first.contains("laptop-key"), "{first}");
    assert!(first.contains("<time datetime=\"2026-"), "{first}");
    assert!(first.contains("<strong>point</strong>"), "{first}");
    assert!(
        first.contains("href=\"/admin/documents/JD-1/comments/new?reply_to=JD-1-1\""),
        "{first}"
    );
    // Edit is for the author only: alice wrote none of these.
    assert!(!first.contains("/edit\""), "{first}");
    // Remove, in a dialog with a reason, styled as danger.
    let remove = segment(first, "<dialog id=\"remove-c1\"", "</dialog>");
    assert!(
        remove.contains("action=\"/admin/documents/JD-1/comments/1/remove\""),
        "{remove}"
    );
    assert!(remove.contains("name=\"reason\" required"), "{remove}");
    assert!(
        remove.contains("type=\"submit\" class=\"danger\""),
        "{remove}"
    );
    assert!(
        first.contains("commandfor=\"remove-c1\" command=\"show-modal\""),
        "{first}"
    );
    // The edited reply.
    let reply = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c2\"",
        "</article>",
    );
    assert!(
        reply.contains("Reply to <a href=\"#c1\"><code>JD-1-1</code></a>"),
        "{reply}"
    );
    assert!(reply.contains("edited"), "{reply}");
    assert!(reply.contains("A reply, edited"), "{reply}");
    // The removed one: a placeholder with Restore, whose dialog shows the
    // removed text.
    let removed = segment(
        &tab.body,
        "<article class=\"comment comment-removed\" id=\"c3\"",
        "</article>",
    );
    assert!(removed.contains("Comment removed by admin on"), "{removed}");
    assert!(!removed.contains("laptop-key"), "{removed}");
    let restore = segment(removed, "<dialog id=\"restore-c3\"", "</dialog>");
    assert!(
        restore.contains("action=\"/admin/documents/JD-1/comments/3/restore\""),
        "{restore}"
    );
    assert!(
        restore.contains("Removed text, for the record"),
        "{restore}"
    );
    assert!(restore.contains("Off topic"), "{restore}");
    assert!(restore.contains("type=\"submit\" autofocus"), "{restore}");
    // A file page shows the tab too.
    let file = server
        .get("/admin/documents/JD-1/history", Some(&alice))
        .await?;
    assert!(file.body.contains("Comments (2)"), "{}", file.body);
    server.stop().await
}

#[tokio::test]
async fn an_admin_tokens_comments_tab_offers_no_writing() -> TestResult<()> {
    let (server, _, _) = comments_server(|_| {}).await?;
    // An admin token's session: no Add, Reply or Edit; Remove and Restore
    // stay.
    let token = server.login().await?;
    let tab = server
        .get("/admin/documents/JD-1/comments", Some(&token))
        .await?;
    assert_eq!(tab.status, 200, "{}", tab.body);
    assert!(!tab.body.contains("reply_to="), "{}", tab.body);
    assert!(tab.body.contains("id=\"remove-c1\""), "{}", tab.body);
    assert!(tab.body.contains("id=\"restore-c3\""), "{}", tab.body);
    let page = server.get("/admin/documents/JD-1", Some(&token)).await?;
    assert!(!page.body.contains("Add new comment"), "{}", page.body);
    assert!(!tab.body.contains("New Comment"), "{}", tab.body);
    server.stop().await
}

#[tokio::test]
async fn a_user_adds_replies_to_and_edits_comments() -> TestResult<()> {
    let (server, alice_initial, _) = comments_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let new = server
        .get("/admin/documents/JD-1/comments/new", Some(&alice))
        .await?;
    assert_eq!(new.status, 200, "{}", new.body);
    assert!(
        new.body
            .contains("<form method=\"post\" action=\"/admin/documents/JD-1/comments\""),
        "{}",
        new.body
    );
    assert!(
        new.body
            .contains("<textarea id=\"comment-text\" name=\"content\""),
        "{}",
        new.body
    );
    let added = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &alice,
            Some(&csrf),
            &[("content", "Looks *good*"), ("reply_to", "")],
        )
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    assert_eq!(
        added.header("location"),
        Some("/admin/documents/JD-1/comments?done=added&comment=4#c4")
    );
    let tab = server
        .get(
            "/admin/documents/JD-1/comments?done=added&comment=4",
            Some(&alice),
        )
        .await?;
    assert!(
        tab.body
            .contains("<p class=\"notice ok\" role=\"status\">Comment JD-1-4 added.</p>"),
        "{}",
        tab.body
    );
    let mine = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c4\"",
        "</article>",
    );
    assert!(mine.contains("alice"), "{mine}");
    assert!(mine.contains("<em>good</em>"), "{mine}");
    assert!(
        mine.contains("href=\"/admin/documents/JD-1/comments/4/edit\""),
        "{mine}"
    );
    // Reply carries reply_to.
    let reply_page = server
        .get(
            "/admin/documents/JD-1/comments/new?reply_to=JD-1-1",
            Some(&alice),
        )
        .await?;
    assert_eq!(reply_page.status, 200, "{}", reply_page.body);
    assert_eq!(reply_page.field("reply_to").as_deref(), Some("JD-1-1"));
    let replied = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &alice,
            Some(&csrf),
            &[("content", "Agreed"), ("reply_to", "JD-1-1")],
        )
        .await?;
    assert_eq!(replied.status, 303, "{}", replied.body);
    let tab = server
        .get("/admin/documents/JD-1/comments", Some(&alice))
        .await?;
    let reply = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c5\"",
        "</article>",
    );
    assert!(reply.contains("Reply to <a href=\"#c1\">"), "{reply}");
    let log = commits(&server)?;
    assert_eq!(
        log[..2],
        [
            ("alice".to_owned(), "Comment JD-1-5 on JD-1".to_owned()),
            ("alice".to_owned(), "Comment JD-1-4 on JD-1".to_owned()),
        ]
    );
    assert_eq!(outcomes_of(&server, "admin:comments.add")?, ["ok", "ok"]);
    server.stop().await
}

#[tokio::test]
async fn only_its_author_edits_a_comment_from_the_web() -> TestResult<()> {
    let (server, alice_initial, bob_initial) = comments_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let added = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &alice,
            Some(&csrf),
            &[("content", "Looks *good*"), ("reply_to", "")],
        )
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    // Edit, by the author only.
    let edit = server
        .get("/admin/documents/JD-1/comments/4/edit", Some(&alice))
        .await?;
    assert_eq!(edit.status, 200, "{}", edit.body);
    assert!(
        edit.body.contains("Looks *good*</textarea>"),
        "{}",
        edit.body
    );
    let shown = edit.field("shown").ok_or("no shown field")?;
    let (bob, bob_csrf, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let not_bobs = server
        .get("/admin/documents/JD-1/comments/4/edit", Some(&bob))
        .await?;
    assert_eq!(not_bobs.status, 403, "{}", not_bobs.body);
    let refused = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            &bob,
            Some(&bob_csrf),
            &[("content", "Bob was here"), ("shown", &shown)],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let edited = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            &alice,
            Some(&csrf),
            &[("content", "Looks good to me"), ("shown", &shown)],
        )
        .await?;
    assert_eq!(edited.status, 303, "{}", edited.body);
    assert_eq!(
        edited.header("location"),
        Some("/admin/documents/JD-1/comments?done=edited&comment=4#c4")
    );
    let tab = server
        .get("/admin/documents/JD-1/comments", Some(&alice))
        .await?;
    let mine = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c4\"",
        "</article>",
    );
    assert!(mine.contains("Looks good to me"), "{mine}");
    assert!(mine.contains("edited"), "{mine}");
    // One commit, by alice, and the document's revision unchanged.
    assert_eq!(
        commits(&server)?[0],
        ("alice".to_owned(), "Edit comment JD-1-4".to_owned())
    );
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert!(page.body.contains("revision 1"), "{}", page.body);
    assert!(page.body.contains("Comments (3)"), "{}", page.body);
    assert_eq!(
        outcomes_of(&server, "admin:comments.edit")?,
        ["permission_denied", "ok"]
    );
    server.stop().await
}

#[tokio::test]
async fn refused_comments_show_the_message_and_keep_the_text() -> TestResult<()> {
    let (server, alice_initial, _) =
        comments_server(|c| c.server.max_document_bytes = 4096).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let post = async |fields: &[(&str, &str)]| {
        server
            .post_form(
                "/admin/documents/JD-1/comments",
                &alice,
                Some(&csrf),
                fields,
            )
            .await
    };
    let empty = post(&[("content", "  "), ("reply_to", "")]).await?;
    assert_eq!(empty.status, 400, "{}", empty.body);
    assert!(empty.body.contains("role=\"alert\""), "{}", empty.body);
    assert!(
        empty.body.contains("<textarea id=\"comment-text\""),
        "{}",
        empty.body
    );
    // A reply to a removed comment: refused, the text kept.
    let removed = post(&[("content", "Still here?"), ("reply_to", "JD-1-3")]).await?;
    assert_eq!(removed.status, 409, "{}", removed.body);
    assert!(removed.body.contains("is removed"), "{}", removed.body);
    assert!(
        removed.body.contains("Still here?</textarea>"),
        "{}",
        removed.body
    );
    let big = "x".repeat(5000);
    let large = post(&[("content", &big), ("reply_to", "")]).await?;
    assert_eq!(large.status, 400, "{}", large.body);
    assert!(
        large.body.contains(&format!("{big}</textarea>")),
        "{}",
        large.body
    );
    // A stale edit: the comment changed since its edit page was shown.
    let added = post(&[("content", "Draft"), ("reply_to", "")]).await?;
    assert_eq!(added.status, 303, "{}", added.body);
    let edit = server
        .get("/admin/documents/JD-1/comments/4/edit", Some(&alice))
        .await?;
    let shown = edit.field("shown").ok_or("no shown field")?;
    let first = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            &alice,
            Some(&csrf),
            &[("content", "Second"), ("shown", &shown)],
        )
        .await?;
    assert_eq!(first.status, 303, "{}", first.body);
    let stale = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            &alice,
            Some(&csrf),
            &[("content", "Third"), ("shown", &shown)],
        )
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(stale.body.contains("Third</textarea>"), "{}", stale.body);
    assert!(stale.body.contains("changed since"), "{}", stale.body);
    // An edit of a removed comment.
    let gone = server
        .get("/admin/documents/JD-1/comments/3/edit", Some(&alice))
        .await?;
    assert_eq!(gone.status, 409, "{}", gone.body);
    assert_eq!(
        outcomes_of(&server, "admin:comments.add")?,
        ["invalid_argument", "archived", "invalid_argument", "ok"]
    );
    assert_eq!(
        outcomes_of(&server, "admin:comments.edit")?,
        ["ok", "conflict"]
    );
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_cannot_add_or_edit_a_comment() -> TestResult<()> {
    let (server, _, _) = comments_server(|_| {}).await?;
    let token = server.login().await?;
    let csrf = server.csrf(&token).await?;
    let add = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &token,
            Some(&csrf),
            &[("content", "From the token"), ("reply_to", "")],
        )
        .await?;
    assert_eq!(add.status, 403, "{}", add.body);
    assert!(add.body.contains("signed-in user"), "{}", add.body);
    let page = server
        .get("/admin/documents/JD-1/comments/new", Some(&token))
        .await?;
    assert_eq!(page.status, 403, "{}", page.body);
    let edit = server
        .post_form(
            "/admin/documents/JD-1/comments/1",
            &token,
            Some(&csrf),
            &[("content", "Changed"), ("shown", "")],
        )
        .await?;
    assert_eq!(edit.status, 403, "{}", edit.body);
    assert_eq!(
        outcomes_of(&server, "admin:comments.add")?,
        ["user_required"]
    );
    assert_eq!(
        outcomes_of(&server, "admin:comments.edit")?,
        ["user_required"]
    );
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_removes_and_restores_a_comment() -> TestResult<()> {
    let (server, _, _) = comments_server(|_| {}).await?;
    let token = server.login().await?;
    let csrf = server.csrf(&token).await?;
    let forged = server
        .post_form(
            "/admin/documents/JD-1/comments/1/remove",
            &token,
            None,
            &[("reason", "Spam")],
        )
        .await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let no_reason = server
        .post_form(
            "/admin/documents/JD-1/comments/1/remove",
            &token,
            Some(&csrf),
            &[("reason", " ")],
        )
        .await?;
    assert_eq!(no_reason.status, 400, "{}", no_reason.body);
    let removed = server
        .post_form(
            "/admin/documents/JD-1/comments/1/remove",
            &token,
            Some(&csrf),
            &[("reason", "Spam")],
        )
        .await?;
    assert_eq!(removed.status, 303, "{}", removed.body);
    assert_eq!(
        removed.header("location"),
        Some("/admin/documents/JD-1/comments?done=removed&comment=1#c1")
    );
    let tab = server
        .get(
            "/admin/documents/JD-1/comments?done=removed&comment=1",
            Some(&token),
        )
        .await?;
    assert!(tab.body.contains("Comment JD-1-1 removed."), "{}", tab.body);
    assert!(tab.body.contains("id=\"restore-c1\""), "{}", tab.body);
    let reply = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c2\"",
        "</article>",
    );
    assert!(
        reply.contains("Reply to a removed comment, <a href=\"#c1\"><code>JD-1-1</code></a>"),
        "{reply}"
    );
    let restored = server
        .post_form(
            "/admin/documents/JD-1/comments/1/restore",
            &token,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);
    let again = server
        .post_form(
            "/admin/documents/JD-1/comments/1/restore",
            &token,
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(again.status, 400, "{}", again.body);
    let tab = server
        .get(
            "/admin/documents/JD-1/comments?done=restored&comment=1",
            Some(&token),
        )
        .await?;
    assert!(
        tab.body.contains("Comment JD-1-1 restored."),
        "{}",
        tab.body
    );
    let back = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c1\"",
        "</article>",
    );
    assert!(back.contains("<strong>point</strong>"), "{back}");
    assert_eq!(
        outcomes_of(&server, "admin:comments.remove")?,
        ["forbidden", "invalid_argument", "ok"]
    );
    assert_eq!(
        outcomes_of(&server, "admin:comments.restore")?,
        ["ok", "invalid_argument"]
    );
    server.stop().await
}

/// JD-137 AMD01-03 (JD-139 MED-02): the author's edit of a comment removed
/// after its edit page opened is refused with the form and the draft kept,
/// and writes nothing; anyone else still gets the bare `403`.
#[tokio::test]
async fn an_edit_of_a_comment_removed_meanwhile_keeps_the_draft() -> TestResult<()> {
    let (server, alice_initial, bob_initial) = comments_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let added = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &alice,
            Some(&csrf),
            &[("content", "Draft"), ("reply_to", "")],
        )
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    let edit = server
        .get("/admin/documents/JD-1/comments/4/edit", Some(&alice))
        .await?;
    let shown = edit.field("shown").ok_or("no shown field")?;
    // Another session removes it.
    let (bob, bob_csrf, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let removed = server
        .post_form(
            "/admin/documents/JD-1/comments/4/remove",
            &bob,
            Some(&bob_csrf),
            &[("reason", "Off topic")],
        )
        .await?;
    assert_eq!(removed.status, 303, "{}", removed.body);
    let before = commits(&server)?;
    let draft = "Better: <b> & \"quoted\"";
    let refused = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            &alice,
            Some(&csrf),
            &[("content", draft), ("shown", &shown)],
        )
        .await?;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(refused.body.contains("role=\"alert\""), "{}", refused.body);
    assert!(refused.body.contains("is removed"), "{}", refused.body);
    assert!(
        refused.body.contains(
            "<textarea id=\"comment-text\" name=\"content\" rows=\"10\" required autofocus aria-describedby=\"comment-text-keys\">Better: &#60;b&#62; &#38; &#34;quoted&#34;</textarea>"
        ),
        "{}",
        refused.body
    );
    assert!(
        refused
            .body
            .contains("action=\"/admin/documents/JD-1/comments/4\""),
        "{}",
        refused.body
    );
    // Bob is not its author: the bare refusal.
    let not_bobs = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            &bob,
            Some(&bob_csrf),
            &[("content", "Bob was here"), ("shown", &shown)],
        )
        .await?;
    assert_eq!(not_bobs.status, 403, "{}", not_bobs.body);
    assert!(!not_bobs.body.contains("<textarea"), "{}", not_bobs.body);
    // Nothing was written: the history and the removed placeholder stand.
    assert_eq!(commits(&server)?, before);
    let tab = server
        .get("/admin/documents/JD-1/comments", Some(&alice))
        .await?;
    assert!(
        tab.body
            .contains("<article class=\"comment comment-removed\" id=\"c4\""),
        "{}",
        tab.body
    );
    server.stop().await
}

/// JD-137 AMD01-03 (JD-139 MED-03): the comment page's form carries the
/// server's request limit, for the page's own size check.
#[tokio::test]
async fn the_comment_form_carries_the_request_limit() -> TestResult<()> {
    let (server, alice_initial, _) = comments_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let limit = format!("data-max-bytes=\"{}\"", joedocs::mcp::BODY_LIMIT);
    for path in [
        "/admin/documents/JD-1/comments/new",
        "/admin/documents/JD-1/comments/new?reply_to=JD-1-1",
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let form = segment(
            &page.body,
            "<form method=\"post\" action=\"/admin/documents/JD-1/comments\"",
            ">",
        );
        assert!(form.contains(&limit), "{path}: {form}");
        assert!(
            page.body
                .contains("<p class=\"notice error\" role=\"alert\" data-too-long hidden></p>"),
            "{path}: {}",
            page.body
        );
    }
    server.stop().await
}

// --- JD-138: quick links -----------------------------------------------------

/// `fixture` (JD-1 Rollout plan, JD-2 Second doc, JD-3 Backlog with
/// `items/one`, JD-4 archived), plus quick links in JD-5's body, in a new
/// sub-file of the backlog, in a comment on JD-2, and in the project's
/// `ABOUT.md`.
fn quick_link_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument, NewFile, ProjectFile, ProjectWrite};
    converted_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
    store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Quick links".into(),
            content: "Plan ((JD-1)), its first draft ((JD-1r1)), the item \
                      ((JD-3/items/one)), a comment ((JD-2-1)), gone ((JD-4)) \
                      and `((JD-1))` in code.\n"
                .into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &actor,
        &NewFile {
            document_id: "JD-3".into(),
            file: "items/two".into(),
            content:
                "# The *second* item\n\nAfter ((JD-3/items/one)); missing ((JD-3/items/nine)); \
                      itself ((JD-3/items/two)).\n"
                    .into(),
            front_matter: joedocs::document::front_matter::Fields::new(),
            expected_revision: None,
            summary: None,
        },
    )?;
    store.add_comment(
        &actor,
        &NewComment {
            document_id: "JD-2",
            content: "See ((JD-1r2)) and ((JD-2-1)).",
            reply_to: None,
        },
    )?;
    store.write_project_file(
        &actor,
        &ProjectWrite {
            project: "joedocs",
            file: ProjectFile::About,
            content: "Start at ((JD-1)).\n",
            expected_revision: 0,
            summary: None,
        },
    )?;
    Ok(())
}

#[tokio::test]
async fn quick_links_render_wherever_markdown_is_rendered() -> TestResult<()> {
    let server = start_full(|_| {}, quick_link_fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/documents/JD-5", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for part in [
        "<a class=\"quicklink\" href=\"/admin/documents/JD-1\">JD-1: Rollout plan</a>",
        "<a class=\"quicklink\" href=\"/admin/documents/JD-1?version=1\">JD-1 r1: Rollout plan</a>",
        "<a class=\"quicklink\" href=\"/admin/documents/JD-3?file=items%2Fone\">JD-3 › items/one</a>",
        "<a class=\"quicklink\" href=\"/admin/documents/JD-2/comments#c1\">JD-2-1: comment on Second doc</a>",
        "<span class=\"quicklink unresolved\" title=\"JD-4 is archived\">((JD-4))</span>",
        "<code>((JD-1))</code>",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    // An older revision and the print page render them too.
    let old = server
        .get("/admin/documents/JD-5?version=1", Some(&cookie))
        .await?;
    assert!(
        old.body
            .contains("href=\"/admin/documents/JD-1\">JD-1: Rollout plan</a>"),
        "{}",
        old.body
    );
    let print = server
        .get("/admin/documents/JD-5/print", Some(&cookie))
        .await?;
    assert!(print.body.contains("class=\"quicklink\""), "{}", print.body);
    // A sub-file.
    let file = server
        .get("/admin/documents/JD-3?file=items/two", Some(&cookie))
        .await?;
    assert!(
        file.body
            .contains("href=\"/admin/documents/JD-3?file=items%2Fone\">JD-3 › items/one</a>"),
        "{}",
        file.body
    );
    assert!(
        file.body.contains(
            "<span class=\"quicklink unresolved\" title=\"JD-3 has no file items/nine\">((JD-3/items/nine))</span>"
        ),
        "{}",
        file.body
    );
    // A file with a first heading is labelled by it (D-13).
    assert!(
        file.body
            .contains("href=\"/admin/documents/JD-3?file=items%2Ftwo\">JD-3 › The second item</a>"),
        "{}",
        file.body
    );
    // A comment.
    let comments = server
        .get("/admin/documents/JD-2/comments", Some(&cookie))
        .await?;
    assert!(
        comments
            .body
            .contains("href=\"/admin/documents/JD-1?version=2\">JD-1 r2: Rollout plan</a>"),
        "{}",
        comments.body
    );
    assert!(
        comments.body.contains(
            "href=\"/admin/documents/JD-2/comments#c1\">JD-2-1: comment on Second doc</a>"
        ),
        "{}",
        comments.body
    );
    // A project's ABOUT.md.
    let project = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    let about = segment(
        &project.body,
        "aria-labelledby=\"about-heading\"",
        "</section>",
    );
    assert!(
        about.contains("href=\"/admin/documents/JD-1\">JD-1: Rollout plan</a>"),
        "{about}"
    );
    server.stop().await
}

/// Quick links to headings, in every place that renders Markdown (JD-164
/// REQ-07): a document's page at any revision, print, a comment and a
/// project's `ABOUT.md`. The editor's preview is in
/// `the_preview_renders_text_as_its_page_does`.
#[tokio::test]
async fn quick_links_to_headings_render_wherever_markdown_is_rendered() -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument, ProjectFile, ProjectWrite};
    const TEXT: &str = "See ((JD-1#ROLLOUT)), ((JD-3/items/two#the-second-item)), \
                        ((JD-1r2#Rollout)) and ((JD-1#Gone)).\n";
    let server = start_full(
        |_| {},
        |store| {
            quick_link_fixture(store)?;
            let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
            store.create(
                &actor,
                NewDocument {
                    project: "joedocs".into(),
                    doc_type: Some("notes".into()),
                    title: "To headings".into(),
                    content: TEXT.into(),
                    multifile: true,
                    ..NewDocument::default()
                },
            )?;
            store.add_comment(
                &actor,
                &NewComment {
                    document_id: "JD-6",
                    content: TEXT,
                    reply_to: None,
                },
            )?;
            store.write_project_file(
                &actor,
                &ProjectWrite {
                    project: "joedocs",
                    file: ProjectFile::About,
                    content: TEXT,
                    expected_revision: 1,
                    summary: None,
                },
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    for path in [
        "/admin/documents/JD-6",
        "/admin/documents/JD-6?version=1",
        "/admin/documents/JD-6/print",
        "/admin/documents/JD-6/comments",
        "/admin/projects/joedocs",
    ] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        for part in [
            "<a class=\"quicklink\" href=\"/admin/documents/JD-1#h-rollout\">JD-1: Rollout plan › Rollout</a>",
            "<a class=\"quicklink\" href=\"/admin/documents/JD-3?file=items%2Ftwo#h-the-second-item\">JD-3 › The second item › The second item</a>",
            "<a class=\"quicklink\" href=\"/admin/documents/JD-1?version=2#h-rollout\">JD-1 r2: Rollout plan › Rollout</a>",
            "<a class=\"quicklink no-heading\" href=\"/admin/documents/JD-1\" title=\"JD-1 has no heading Gone\">JD-1: Rollout plan › Gone</a>",
        ] {
            assert!(page.body.contains(part), "{path}: {part}: {}", page.body);
        }
    }
    let target = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
    assert!(target.body.contains(" id=\"h-rollout\""), "{}", target.body);
    server.stop().await
}

/// A plan with amendments, a research document with the skills' numbered
/// files, and a notes document whose project key file gives the built-in
/// `*/*` pattern a short form; then a note linking them by short forms
/// (JD-138 D-14).
fn short_form_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, KeyScope, NewDocument, NewFile};
    converted_fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code").with_key("key-1");
    let admin = Actor::new("admin", "joedocs-cli");
    store.write_key_file(
        &admin,
        KeyScope::Project("joedocs"),
        // On the built-in pattern `*/*`: a pattern of its own after it would
        // never be a file's first match.
        "version = 1\n[types.notes.files.\"*/*\"]\nshort_form = { form = \"ITEM-{n}\", file = \"{n}-*\" }\n",
        // ABOUT.md and AGENTS.md are unwritten: the project's revision is 0.
        0,
        None,
    )?;
    let mut make = |doc_type: &str, title: &str, files: &[&str]| -> TestResult<String> {
        let made = store.create(
            &actor,
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some(doc_type.into()),
                title: title.into(),
                content: format!("# {title}\n"),
                multifile: true,
                front_matter: model_keys(doc_type, None),
                ..NewDocument::default()
            },
        )?;
        for file in files {
            store.create_file(
                &actor,
                &NewFile {
                    document_id: made.id.clone(),
                    file: (*file).into(),
                    content: format!("# {file}\n"),
                    front_matter: model_keys(doc_type, Some(file)),
                    expected_revision: None,
                    summary: None,
                },
            )?;
        }
        Ok(made.id)
    };
    // JD-5: revision 1 without files, then amendments/01-x (2) and the two
    // amendments 02 (3, 4).
    make(
        "plans",
        "Plan with amendments",
        &["amendments/01-x", "amendments/02-a", "amendments/02-b"],
    )?;
    make(
        "research",
        "A research",
        &[
            "sources/S-001-a-paper",
            "notes/RQ-01",
            "responses/R1",
            "amendments/01-scope",
        ],
    )?;
    make("notes", "Shopping", &["items/7-tea"])?;
    make("notes", "Short forms", &[])?;
    Ok(())
}

#[tokio::test]
async fn short_forms_resolve_through_the_key_list() -> TestResult<()> {
    use joedocs::store::Actor;
    let server = start_full(
        |_| {},
        |store| {
            short_form_fixture(store)?;
            store.update(
                &Actor::new("laptop-key", "claude-code"),
                joedocs::store::Update {
                    id: "JD-8".into(),
                    content: "((JD-5/AMD01)) ((JD-5/AMD02)) ((JD-5r1/AMD01)) \
                          ((JD-6/S-001)) ((JD-6/RQ-01)) ((JD-6/R1)) ((JD-6/AMD01)) \
                          ((JD-7/ITEM-7)) ((JD-5/amd01))\n"
                        .into(),
                    expected_revision: 1,
                    front_matter: joedocs::document::front_matter::Fields::new(),
                    summary: None,
                },
            )?;
            Ok(())
        },
    )
    .await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/documents/JD-8", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for part in [
        "href=\"/admin/documents/JD-5?file=amendments%2F01-x\">JD-5 › amendments/01-x</a>",
        "<span class=\"quicklink unresolved\" title=\"AMD02 matches 2 files of JD-5: amendments/02-a, amendments/02-b\">((JD-5/AMD02))</span>",
        "<span class=\"quicklink unresolved\" title=\"JD-5 had no file AMD01 at revision 1\">((JD-5r1/AMD01))</span>",
        "href=\"/admin/documents/JD-6?file=sources%2FS-001-a-paper\">",
        "href=\"/admin/documents/JD-6?file=notes%2FRQ-01\">",
        "href=\"/admin/documents/JD-6?file=responses%2FR1\">",
        "href=\"/admin/documents/JD-6?file=amendments%2F01-scope\">",
        "href=\"/admin/documents/JD-7?file=items%2F7-tea\">",
        "<span class=\"quicklink unresolved\" title=\"JD-5 has no file amd01\">((JD-5/amd01))</span>",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    server.stop().await
}

// --- JD-141 STEP-03: request limits and the key-file size checks -------------

#[tokio::test]
async fn a_form_over_the_request_limit_is_refused_and_key_file_forms_carry_it() -> TestResult<()> {
    let server = start_full(|_| {}, project_fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    // A route that carries no whole document keeps the 64 KiB limit.
    let big = "a".repeat(64 * 1024);
    let reply = server
        .post_form(
            "/admin/front-matter",
            &cookie,
            Some(&csrf),
            &[("content", &big)],
        )
        .await?;
    assert_eq!(reply.status, 413, "{}", reply.body);
    assert!(
        reply
            .body
            .contains("request bodies are limited to 65536 bytes"),
        "{}",
        reply.body
    );
    // Both key-file forms carry the limit, and an alert for the check.
    for path in ["/admin/front-matter", "/admin/projects/joedocs"] {
        let page = server.get(path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let keys = if path == "/admin/front-matter" {
            segment(&page.body, "<dialog id=\"server-keys\"", "</dialog>")
        } else {
            segment(&page.body, "<dialog id=\"project-keys\"", "</dialog>")
        };
        assert!(keys.contains("data-max-bytes=\"65536\""), "{path}: {keys}");
        assert!(
            keys.contains("<p class=\"notice error\" role=\"alert\" data-too-long hidden></p>"),
            "{path}: {keys}"
        );
    }
    server.stop().await
}

// --- JD-141 STEP-04: the preview route ---------------------------------------

/// A text with a wiki link, a quick link, a line break and a callout.
const PREVIEW_TEXT: &str =
    "Follows [[Rollout plan]] and ((JD-1#rollout)).\nNext line.\n\n> [!note] Heads up\n> Body\n";

#[tokio::test]
async fn the_preview_renders_text_as_its_page_does() -> TestResult<()> {
    let (server, alice_initial, _) = comments_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // The same text as a comment of JD-1, rendered on its Comments tab.
    let added = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &alice,
            Some(&csrf),
            &[("content", PREVIEW_TEXT)],
        )
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    let tab = server
        .get("/admin/documents/JD-1/comments", Some(&alice))
        .await?;
    let preview = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[
                ("project", "joedocs"),
                ("document", "JD-1"),
                ("content", PREVIEW_TEXT),
            ],
        )
        .await?;
    assert_eq!(preview.status, 200, "{}", preview.body);
    let html = preview.body.trim();
    assert!(html.contains("Heads up"), "{html}");
    assert!(html.contains("Next line"), "{html}");
    assert!(html.contains("<br />"), "{html}");
    assert!(html.contains("href=\"/admin/documents/JD-1\""), "{html}");
    // A link to a heading (JD-164 D-18).
    assert!(
        html.contains("href=\"/admin/documents/JD-1#h-rollout\">JD-1: Rollout plan › Rollout</a>"),
        "{html}"
    );
    assert!(!html.contains("<html"), "a fragment: {html}");
    assert!(
        tab.body.contains(html),
        "the tab renders it the same: {html}"
    );
    assert_eq!(preview.header("cache-control"), Some("no-store"));
    assert_eq!(preview.header("x-joedocs-needs-pele"), Some("false"));
    // Without a document, links resolve in the project.
    let in_project = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[("project", "joedocs"), ("content", "See [[Rollout plan]].")],
        )
        .await?;
    assert_eq!(in_project.status, 200, "{}", in_project.body);
    assert!(
        in_project.body.contains("href=\"/admin/documents/JD-1\""),
        "{}",
        in_project.body
    );
    // A Mermaid diagram needs Pele.
    let diagram = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[
                ("project", "joedocs"),
                ("content", "```mermaid\ngraph TD\n  A --> B\n```\n"),
            ],
        )
        .await?;
    assert_eq!(diagram.header("x-joedocs-needs-pele"), Some("true"));
    // A long text: the preview reads past the 64 KiB form limit.
    let long = "word ".repeat(20_000);
    let big = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[("project", "joedocs"), ("content", &long)],
        )
        .await?;
    assert_eq!(big.status, 200, "{}", big.body);
    // Accepted previews are not audited.
    assert_eq!(
        outcomes_of(&server, "admin:web.preview")?,
        Vec::<String>::new()
    );
    server.stop().await
}

/// A comment that runs on over several paragraphs from the middle of a
/// sentence is hidden wherever a text is shown, as a browser hides it, and
/// stays in the text (JD-168 AMD01-REQ-06).
#[tokio::test]
async fn a_comment_over_several_paragraphs_is_hidden_on_every_page() -> TestResult<()> {
    const TEXT: &str = "Mid-sentence <!-- secret plan\n\nsecret ((JD-1))\n\nsecret --> comments\n";
    const SHOWN: &str = "<p>Mid-sentence  comments</p>";
    let (server, alice_initial, _) = start_with_two_users_configured(
        |_| {},
        |store| {
            use joedocs::store::{Actor, NewDocument};
            comments_fixture(store)?;
            store.create(
                &Actor::new("laptop-key", "claude-code").with_key("key-1"),
                NewDocument {
                    project: "joedocs".into(),
                    doc_type: Some("notes".into()),
                    title: "Commented".into(),
                    content: TEXT.into(),
                    multifile: true,
                    ..NewDocument::default()
                },
            )?;
            Ok(())
        },
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let list = server
        .get("/admin/documents?q=Commented", Some(&alice))
        .await?;
    let id = document_rows(&list.body)
        .into_iter()
        .next()
        .ok_or("no document")?;
    let comments = format!("/admin/documents/{id}/comments");
    let added = server
        .post_form(&comments, &alice, Some(&csrf), &[("content", TEXT)])
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    let preview = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[("project", "joedocs"), ("content", TEXT)],
        )
        .await?;
    assert_eq!(preview.body.trim(), SHOWN);
    for path in [
        format!("/admin/documents/{id}"),
        comments,
        format!("/admin/documents/{id}/print"),
    ] {
        let page = server.get(&path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert!(page.body.contains(SHOWN), "{path}: {}", page.body);
        assert!(!page.body.contains("secret"), "{path}: {}", page.body);
    }
    // The card's pop-up, in a session without a project set.
    let cookie = server.login().await?;
    let card = server
        .get(&format!("/admin/board/preview/{id}"), Some(&cookie))
        .await?;
    assert!(card.body.contains(SHOWN), "{}", card.body);
    assert!(!card.body.contains("secret"), "{}", card.body);
    // The words are still found, and the source still has them.
    let found = server.get("/admin/search?q=secret", Some(&alice)).await?;
    assert!(
        found.body.contains(&format!("/admin/documents/{id}")),
        "{}",
        found.body
    );
    server.stop().await
}

#[tokio::test]
async fn the_preview_refuses_what_a_form_would() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        |_| {},
        |store| {
            comments_fixture(store)?;
            store.add_project("notes", "NT", None)?;
            Ok(())
        },
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let fields = [("project", "joedocs"), ("content", "Hello")];
    // No CSRF token.
    let no_csrf = server
        .post_form("/admin/preview", &alice, None, &fields)
        .await?;
    assert_eq!(no_csrf.status, 403, "{}", no_csrf.body);
    // Another origin.
    let headers = format!(
        "Cookie: {alice}\r\nOrigin: https://evil.example\r\nSec-Fetch-Site: cross-site\r\n"
    );
    let body = form(&[
        ("csrf", &csrf),
        ("project", "joedocs"),
        ("content", "Hello"),
    ]);
    let cross = server
        .send("POST", "/admin/preview", &headers, &body)
        .await?;
    assert_eq!(cross.status, 403, "{}", cross.body);
    // A document without its project, an unknown project, an unknown
    // document, a document of another project.
    let missing = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[("document", "JD-1"), ("content", "Hi")],
        )
        .await?;
    assert_eq!(missing.status, 400, "{}", missing.body);
    let unknown = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[("project", "nowhere"), ("content", "Hi")],
        )
        .await?;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    let no_document = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[
                ("project", "joedocs"),
                ("document", "JD-999"),
                ("content", "Hi"),
            ],
        )
        .await?;
    assert_eq!(no_document.status, 404, "{}", no_document.body);
    let elsewhere = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[
                ("project", "notes"),
                ("document", "JD-1"),
                ("content", "Hi"),
            ],
        )
        .await?;
    assert_eq!(elsewhere.status, 400, "{}", elsewhere.body);
    // An admin token's session writes nothing, so it previews nothing.
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let refused = server
        .post_form("/admin/preview", &token, Some(&token_csrf), &fields)
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(
        refused.body.contains("user_required") || refused.body.contains("signed-in user"),
        "{}",
        refused.body
    );
    // Every refusal is audited.
    let outcomes = outcomes_of(&server, "admin:web.preview")?;
    assert_eq!(outcomes.len(), 7, "{outcomes:?}");
    assert!(outcomes.iter().all(|o| o != "ok"), "{outcomes:?}");
    server.stop().await
}

/// The create page previews before a project is chosen (JD-159
/// AMD02-REQ-01): wiki links wait for one, quick links do not.
#[tokio::test]
async fn the_preview_needs_no_project() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    let csrf = server.csrf(&alice).await?;
    let content = "**Bold**, [[Rollout plan]], ((JD-1)) and ((HW-1)).";
    for project in [None, Some(("project", ""))] {
        let mut fields = vec![("content", content)];
        fields.extend(project);
        let reply = server
            .post_form("/admin/preview", &alice, Some(&csrf), &fields)
            .await?;
        assert_eq!(reply.status, 200, "{project:?}: {}", reply.body);
        for part in [
            "<strong>Bold</strong>",
            "class=\"wikilink unresolved\"",
            "href=\"/admin/documents/JD-1\"",
            "No document HW-1",
        ] {
            assert!(reply.body.contains(part), "{part}: {}", reply.body);
        }
        assert!(!reply.body.contains("Zebra"), "{}", reply.body);
    }
    // An admin token's session writes nothing, so it previews nothing.
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let refused = server
        .post_form(
            "/admin/preview",
            &token,
            Some(&token_csrf),
            &[("content", "Hi")],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn the_preview_without_a_project_needs_one_to_comment_on() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    for ((name, _), (cookie, csrf)) in ROLE_PEOPLE.iter().zip(&people) {
        let reply = server
            .post_form("/admin/preview", cookie, Some(csrf), &[("content", "Hi")])
            .await?;
        if *name == "rita" {
            assert!(refused_for_role(&reply), "{name}: {}", reply.body);
        } else {
            assert_eq!(reply.status, 200, "{name}: {}", reply.body);
        }
    }
    server.stop().await
}

#[tokio::test]
async fn the_preview_refuses_a_project_outside_the_active_set() -> TestResult<()> {
    const SETS: &[SetSpec] = &[("Work", &["joedocs"])];
    let (server, initial) = start_with_sets(SETS, Some("Work")).await?;
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let inside = server
        .post_form(
            "/admin/preview",
            &cookie,
            Some(&csrf),
            &[("project", "joedocs"), ("content", "Hi")],
        )
        .await?;
    assert_eq!(inside.status, 200, "{}", inside.body);
    let outside = server
        .post_form(
            "/admin/preview",
            &cookie,
            Some(&csrf),
            &[("project", "notes"), ("content", "Hi")],
        )
        .await?;
    assert_eq!(outside.status, 403, "{}", outside.body);
    server.stop().await
}

// --- JD-141 STEP-05: the editor on the comment pages --------------------------

#[tokio::test]
async fn the_comment_pages_carry_the_editor() -> TestResult<()> {
    let (server, alice_initial, _) = comments_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // Alice's own comment, JD-1-4, to edit.
    let added = server
        .post_form(
            "/admin/documents/JD-1/comments",
            &alice,
            Some(&csrf),
            &[("content", "Mine")],
        )
        .await?;
    assert_eq!(added.status, 303, "{}", added.body);
    for (path, draft) in [
        (
            "/admin/documents/JD-1/comments/new",
            "joedocs-draft:v2:alice:/admin/documents/JD-1/comments\"",
        ),
        (
            "/admin/documents/JD-1/comments/new?reply_to=JD-1-1",
            "joedocs-draft:v2:alice:/admin/documents/JD-1/comments?reply_to=JD-1-1\"",
        ),
        (
            "/admin/documents/JD-1/comments/4/edit",
            "joedocs-draft:v2:alice:/admin/documents/JD-1/comments/4\"",
        ),
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let body = &page.body;
        assert!(
            body.contains("<div class=\"editor\" data-editor"),
            "{path}: {body}"
        );
        assert!(
            body.contains("data-project=\"joedocs\" data-document=\"JD-1\""),
            "{path}: {body}"
        );
        assert!(
            body.contains(&format!("data-draft-key=\"{draft}")),
            "{path}: {body}"
        );
        assert!(
            body.contains(
                "role=\"toolbar\" aria-label=\"Formatting\" aria-controls=\"comment-text\""
            ),
            "{path}: {body}"
        );
        assert!(
            body.contains(
                "<textarea id=\"comment-text\" name=\"content\" rows=\"10\" required autofocus"
            ),
            "{path}: {body}"
        );
        assert!(
            body.contains("/editor.js\" defer></script>"),
            "{path}: {body}"
        );
        assert!(
            body.contains("data-pele-src=\"/admin/assets/"),
            "{path}: {body}"
        );
        // One Tab stop: no button of the toolbar is skipped by markup
        // alone; the script sets the roving tabindex.
        assert!(body.contains("role=\"menuitemradio\" aria-checked=\"false\" data-view-choice=\"side\" class=\"editor-wide-only\""), "{path}: {body}");
        assert!(
            body.contains("<dialog id=\"comment-text-picker\""),
            "{path}: {body}"
        );
        // The picker's own form comes after the page's, never inside it.
        let form = segment(
            body,
            "<form method=\"post\" action=\"/admin/documents/JD-1/comments",
            "</form>",
        );
        assert!(!form.contains("<dialog"), "{path}: {form}");
        let picker = segment(body, "<dialog id=\"comment-text-picker\"", "</dialog>");
        assert!(
            picker.contains("<form method=\"dialog\" class=\"stack\" data-picker-form>"),
            "{path}: {picker}"
        );
        let csp = page.header("content-security-policy").ok_or("no policy")?;
        assert_eq!(
            csp,
            format!("{CSP}; style-src-attr 'unsafe-inline'"),
            "{path}"
        );
    }
    comment_saves_name_their_drafts(&server, &alice, &csrf, added.header("location")).await?;
    server.stop().await
}

/// A refused comment shows its page again with the editor, the policy and
/// the text kept as the draft at once, and the page each comment save
/// lands on names the draft it is done with (JD-141 AMD01-D-02): the
/// comment page's, a reply's, and an edit's.
/// `added` is where alice's comment JD-1-4 landed.
async fn comment_saves_name_their_drafts(
    server: &Server,
    alice: &str,
    csrf: &str,
    added: Option<&str>,
) -> TestResult<()> {
    // A refused form shows the page again with the editor and the policy.
    let refused = server
        .post_form(
            "/admin/documents/JD-1/comments",
            alice,
            Some(csrf),
            &[("content", "   ")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("data-editor"), "{}", refused.body);
    assert_eq!(
        refused.header("content-security-policy"),
        Some(format!("{CSP}; style-src-attr 'unsafe-inline'").as_str())
    );
    // The refused text is kept as the draft at once (JD-141 AMD01-D-02).
    assert!(
        refused
            .body
            .contains("data-draft-base=\"\" data-draft-keep"),
        "{}",
        refused.body
    );
    let landed = |location: Option<&str>| location.map(str::to_owned).ok_or("no location");
    let tab = "joedocs-draft:v2:alice:/admin/documents/JD-1/comments";
    let shown = server.get(&landed(added)?, Some(alice)).await?;
    assert!(
        shown.body.contains(&format!("data-draft-done=\"{tab}\"")),
        "{}",
        shown.body
    );
    let reply = server
        .post_form(
            "/admin/documents/JD-1/comments",
            alice,
            Some(csrf),
            &[("content", "Agreed"), ("reply_to", "JD-1-1")],
        )
        .await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let shown = server
        .get(&landed(reply.header("location"))?, Some(alice))
        .await?;
    assert!(
        shown
            .body
            .contains(&format!("data-draft-done=\"{tab}?reply_to=JD-1-1\"")),
        "{}",
        shown.body
    );
    let page = server
        .get("/admin/documents/JD-1/comments/4/edit", Some(alice))
        .await?;
    let hash = page.field("shown").ok_or("no shown field")?;
    // An edit's draft is written against the hash it was shown.
    assert!(
        page.body
            .contains(&format!("data-draft-base=\"{hash}\" data-pele-src")),
        "{}",
        page.body
    );
    let edited = server
        .post_form(
            "/admin/documents/JD-1/comments/4",
            alice,
            Some(csrf),
            &[("content", "Mine, edited"), ("shown", &hash)],
        )
        .await?;
    assert_eq!(edited.status, 303, "{}", edited.body);
    let shown = server
        .get(&landed(edited.header("location"))?, Some(alice))
        .await?;
    assert!(
        shown.body.contains(&format!("data-draft-done=\"{tab}/4\"")),
        "{}",
        shown.body
    );
    Ok(())
}

// --- JD-141 STEP-07: the edit page --------------------------------------------

/// `status_fixture` (JD-1, a plan) and JD-2, a multi-file note tagged
/// `alpha` and `beta`, with the file `log` tagged `kept`.
fn edit_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let fields = |value: serde_json::Value| match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => joedocs::document::front_matter::Fields::new(),
    };
    status_fixture(store)?;
    let agent = Actor::new("laptop-key", "claude-code");
    store.create(
        &agent,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Field notes".into(),
            content: "# Field notes\n\nFirst.\n".into(),
            front_matter: fields(serde_json::json!({"tags": ["alpha", "beta"]})),
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &agent,
        &NewFile {
            document_id: "JD-2".into(),
            file: "log".into(),
            content: "Started.\n".into(),
            front_matter: fields(serde_json::json!({"tags": ["kept"]})),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

/// A server with `edit_fixture` and the status workflow on: Alice's
/// cookie and CSRF token.
async fn edit_server(workflow: bool) -> TestResult<(Server, String, String)> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        move |c| c.status_workflow.enabled = workflow,
        edit_fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    Ok((server, alice, csrf))
}

/// The edit page's form fields.
fn edit_form<'a>(
    revision: &'a str,
    content: &'a str,
    tags: &'a str,
    status: &'a str,
    summary: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("revision", revision),
        ("content", content),
        ("tags", tags),
        ("status", status),
        ("summary", summary),
    ]
}

/// The page an edit lands on (`body`) names the draft it is done with
/// (JD-141 AMD01-D-02); the same page without `done` does not.
async fn edit_names_its_draft(server: &Server, alice: &str, body: &str) -> TestResult<()> {
    assert!(
        body.contains("data-draft-done=\"joedocs-draft:v2:alice:/admin/documents/JD-2/edit\""),
        "{body}"
    );
    let plain = server.get("/admin/documents/JD-2", Some(alice)).await?;
    assert!(!plain.body.contains("data-draft-done"), "{}", plain.body);
    Ok(())
}

#[tokio::test]
async fn the_edit_page_saves_text_tags_and_status_in_one_revision() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(true).await?;
    let page = server
        .get("/admin/documents/JD-2/edit", Some(&alice))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let body = &page.body;
    assert!(body.contains("data-editor"), "{body}");
    assert!(body.contains("First.\n</textarea>"), "{body}");
    assert!(
        body.contains("name=\"tags\" value=\"alpha, beta\""),
        "{body}"
    );
    assert!(
        body.contains("<input type=\"hidden\" name=\"revision\" value=\"3\">"),
        "{body}"
    );
    assert!(
        body.contains("data-edit-stream=\"/admin/documents/JD-2/stream\""),
        "{body}"
    );
    // The draft names its user and its base, and is kept only once typed
    // (JD-141 AMD01-D-01).
    assert!(
        body.contains("data-draft-key=\"joedocs-draft:v2:alice:/admin/documents/JD-2/edit\" data-draft-base=\"3\" data-draft-diff=\"/admin/documents/JD-2/diff\" data-pele-src"),
        "{body}"
    );
    // The workflow's choices from draft, the current status first.
    assert_eq!(
        select_options(body, "edit-status")
            .into_iter()
            .map(|(value, _, _)| value)
            .collect::<Vec<_>>(),
        ["draft", "review", "approved", "rejected", "parked"]
    );
    let csp = page.header("content-security-policy").unwrap_or("");
    assert!(csp.contains("style-src-attr 'unsafe-inline'"), "{csp}");

    let saved = server
        .post_form(
            "/admin/documents/JD-2/edit",
            &alice,
            Some(&csrf),
            &edit_form(
                "2",
                "# Field notes\r\n\r\nSecond.\r\n",
                "beta, gamma, beta",
                "review",
                "Ready to read",
            ),
        )
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    assert_eq!(
        saved.header("location"),
        Some("/admin/documents/JD-2?done=edited")
    );
    let shown = server
        .get("/admin/documents/JD-2?done=edited", Some(&alice))
        .await?;
    assert!(
        shown.body.contains(
            "<p class=\"notice ok\" role=\"status\">Saved JD-2; it is now at revision 4.</p>"
        ),
        "{}",
        shown.body
    );
    edit_names_its_draft(&server, &alice, &shown.body).await?;
    let source = server
        .get("/admin/documents/JD-2?view=source", Some(&alice))
        .await?;
    let text = &source.body;
    assert!(text.contains("status: review"), "{text}");
    assert!(text.contains("- beta\n- gamma\n"), "{text}");
    assert!(!text.contains("alpha"), "{text}");
    assert!(text.contains("updated_by: alice"), "{text}");
    assert!(text.contains("Second.\n"), "{text}");
    assert!(!text.contains('\r'), "{text}");
    let history = server
        .get("/admin/documents/JD-2/history", Some(&alice))
        .await?;
    assert!(history.body.contains("Ready to read"), "{}", history.body);
    assert!(history.body.contains("joedocs-web"), "{}", history.body);
    // Every tag removed: an empty list.
    let cleared = server
        .post_form(
            "/admin/documents/JD-2/edit",
            &alice,
            Some(&csrf),
            &edit_form("4", "# Field notes\n\nSecond.\n", "", "review", ""),
        )
        .await?;
    assert_eq!(cleared.status, 303, "{}", cleared.body);
    let source = server
        .get("/admin/documents/JD-2?view=source", Some(&alice))
        .await?;
    assert!(!source.body.contains("- beta"), "{}", source.body);
    assert_eq!(outcomes_of(&server, "admin:web.edit_page")?, ["ok"]);
    assert_eq!(
        outcomes_of(&server, "admin:documents.update")?,
        ["ok", "ok"]
    );
    server.stop().await
}

#[tokio::test]
async fn a_file_is_edited_with_its_tags_and_no_status() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(true).await?;
    let page = server
        .get("/admin/documents/JD-2/edit?file=log", Some(&alice))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Started.\n</textarea>"), "{}", page.body);
    assert!(!page.body.contains("edit-status"), "{}", page.body);
    assert!(
        page.body
            .contains("<input type=\"hidden\" name=\"file\" value=\"log\">"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains(
            "data-draft-key=\"joedocs-draft:v2:alice:/admin/documents/JD-2/edit?file=log\""
        ),
        "{}",
        page.body
    );
    let mut fields = edit_form("3", "Started.\nThen more.\n", "kept, new", "", "");
    fields.push(("file", "log"));
    let saved = server
        .post_form("/admin/documents/JD-2/edit", &alice, Some(&csrf), &fields)
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    assert_eq!(
        saved.header("location"),
        Some("/admin/documents/JD-2?file=log&done=edited")
    );
    let source = server
        .get("/admin/documents/JD-2?file=log&view=source", Some(&alice))
        .await?;
    assert!(source.body.contains("Then more."), "{}", source.body);
    assert!(source.body.contains("- kept\n- new\n"), "{}", source.body);
    // The main file kept its status.
    let main = server
        .get("/admin/documents/JD-2?view=source", Some(&alice))
        .await?;
    assert!(main.body.contains("status: draft"), "{}", main.body);
    server.stop().await
}

#[tokio::test]
async fn a_stale_edit_is_a_conflict_that_keeps_the_text() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    let first = server
        .post_form(
            "/admin/documents/JD-2/edit",
            &alice,
            Some(&csrf),
            &edit_form("3", "One.\n", "alpha, beta", "draft", ""),
        )
        .await?;
    assert_eq!(first.status, 303, "{}", first.body);
    let stale = server
        .post_form(
            "/admin/documents/JD-2/edit",
            &alice,
            Some(&csrf),
            &edit_form("3", "Two, from an old page.\n", "alpha, beta", "draft", ""),
        )
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(
        stale.body.contains("Two, from an old page.\n</textarea>"),
        "{}",
        stale.body
    );
    // The refused text is kept as the draft at once, against the revision
    // it was written for (AMD01-D-02).
    assert!(
        stale.body.contains("data-draft-base=\"3\" data-draft-keep"),
        "{}",
        stale.body
    );
    assert!(
        stale
            .body
            .contains("JD-2 changed since you opened this page at revision 3. <a href=\"/admin/documents/JD-2/diff?from=3\" target=\"_blank\" rel=\"noopener\">See what changed</a> (it opens in a new tab): your text is kept here, and as a draft. Once you have looked, <button type=\"button\" class=\"secondary\" data-use-revision=\"4\">Use revision 4</button>"),
        "{}",
        stale.body
    );
    let csp = stale.header("content-security-policy").unwrap_or("");
    assert!(csp.contains("style-src-attr 'unsafe-inline'"), "{csp}");
    assert_eq!(
        outcomes_of(&server, "admin:documents.update")?,
        ["ok", "conflict"]
    );
    server.stop().await
}

#[tokio::test]
async fn the_workflow_checks_an_edit_s_status() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(true).await?;
    let path = "/admin/documents/JD-2/edit";
    let no_reason = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &edit_form("3", "Kept text.\n", "alpha, beta", "review", ""),
        )
        .await?;
    assert_eq!(no_reason.status, 400, "{}", no_reason.body);
    assert!(no_reason.body.contains("summary"), "{}", no_reason.body);
    assert!(
        no_reason.body.contains("Kept text.\n</textarea>"),
        "{}",
        no_reason.body
    );
    let not_allowed = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &edit_form("3", "Kept text.\n", "alpha, beta", "done", "Finished"),
        )
        .await?;
    assert_eq!(not_allowed.status, 400, "{}", not_allowed.body);
    assert!(not_allowed.body.contains("review"), "{}", not_allowed.body);
    // Text alone needs no reason.
    let text = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &edit_form("3", "Kept text.\n", "alpha, beta", "draft", ""),
        )
        .await?;
    assert_eq!(text.status, 303, "{}", text.body);
    server.stop().await
}

#[tokio::test]
async fn only_an_editable_type_offers_edit_and_to_users_only() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    let note = server.get("/admin/documents/JD-2", Some(&alice)).await?;
    assert!(
        note.body
            .contains("<a role=\"menuitem\" href=\"/admin/documents/JD-2/edit\">Edit</a>"),
        "{}",
        note.body
    );
    let file = server
        .get("/admin/documents/JD-2?file=log", Some(&alice))
        .await?;
    assert!(
        file.body
            .contains("<a role=\"menuitem\" href=\"/admin/documents/JD-2/edit?file=log\">Edit</a>"),
        "{}",
        file.body
    );
    let old = server
        .get("/admin/documents/JD-2?version=1", Some(&alice))
        .await?;
    assert!(!old.body.contains("/edit\">Edit</a>"), "{}", old.body);
    // A plan is not an editable type by default.
    let plan = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert!(!plan.body.contains("/edit\">Edit</a>"), "{}", plan.body);
    let refused = server
        .get("/admin/documents/JD-1/edit", Some(&alice))
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let posted = server
        .post_form(
            "/admin/documents/JD-1/edit",
            &alice,
            Some(&csrf),
            &edit_form("1", "x\n", "", "draft", ""),
        )
        .await?;
    assert_eq!(posted.status, 403, "{}", posted.body);
    // An admin token's session edits nothing.
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let menu = server.get("/admin/documents/JD-2", Some(&token)).await?;
    assert!(!menu.body.contains("/edit\">Edit</a>"), "{}", menu.body);
    let page = server
        .get("/admin/documents/JD-2/edit", Some(&token))
        .await?;
    assert_eq!(page.status, 403, "{}", page.body);
    assert!(
        page.body.contains("user_required") || page.body.contains("signed-in user"),
        "{}",
        page.body
    );
    let save = server
        .post_form(
            "/admin/documents/JD-2/edit",
            &token,
            Some(&token_csrf),
            &edit_form("3", "x\n", "", "draft", ""),
        )
        .await?;
    assert_eq!(save.status, 403, "{}", save.body);
    assert_eq!(
        outcomes_of(&server, "admin:web.edit_page")?,
        ["forbidden", "user_required"]
    );
    server.stop().await
}

#[tokio::test]
async fn an_edit_over_the_form_limit_is_saved() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    let text = format!("# Long\n\n{}\n", "word ".repeat(20_000));
    let saved = server
        .post_form(
            "/admin/documents/JD-2/edit",
            &alice,
            Some(&csrf),
            &edit_form("3", &text, "alpha, beta", "draft", ""),
        )
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    let page = server
        .get("/admin/documents/JD-2/edit", Some(&alice))
        .await?;
    assert!(page.body.contains(&text), "the 100 KB text came back");
    server.stop().await
}

// --- JD-141 STEP-08: create new document --------------------------------------

/// The create page's form fields.
fn new_form<'a>(
    project: &'a str,
    doc_type: &'a str,
    title: &'a str,
    status: &'a str,
    content: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("project", project),
        ("type", doc_type),
        ("title", title),
        ("status", status),
        ("tags", "web, editor"),
        ("content", content),
    ]
}

#[tokio::test]
async fn a_user_creates_a_brief_from_the_create_page() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(true).await?;
    // The address is the create page's, not a document's.
    let page = server
        .get("/admin/documents/new?project=joedocs", Some(&alice))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let body = &page.body;
    assert!(body.contains("<h1>New document</h1>"), "{body}");
    let values = |id: &str| -> Vec<String> {
        select_options(body, id)
            .into_iter()
            .map(|(value, _, _)| value)
            .collect()
    };
    assert_eq!(values("new-project"), ["joedocs"]);
    assert_eq!(values("new-type"), ["notes", "briefs"]);
    // The workflow's starting statuses for a note.
    assert_eq!(values("new-status"), ["draft"]);
    // A draft per project (JD-141 AMD02-D-01): the chosen project's key,
    // and the key without a project's name for the page script.
    assert!(
        body.contains("data-draft-key=\"joedocs-draft:v2:alice:/admin/documents?project=joedocs\""),
        "{body}"
    );
    assert!(
        body.contains("data-draft-projects=\"joedocs-draft:v2:alice:/admin/documents?project=\""),
        "{body}"
    );
    assert!(body.contains("data-draft-choice hidden"), "{body}");
    // Restore it with the offered draft gone says so (JD-141 AMD04-D-01).
    assert!(body.contains("role=\"status\" data-draft-gone hidden>Project <b data-draft-gone-project></b> no longer has an unsaved draft: your text is kept for it.</p>"), "{body}");
    let csp = page.header("content-security-policy").unwrap_or("");
    assert!(csp.contains("style-src-attr 'unsafe-inline'"), "{csp}");

    let created = server
        .post_form(
            "/admin/documents",
            &alice,
            Some(&csrf),
            &new_form(
                "joedocs",
                "briefs",
                "Ship the editor",
                "draft",
                "# Ship the editor\r\n\r\nWhy.\r\n",
            ),
        )
        .await?;
    assert_eq!(created.status, 303, "{}", created.body);
    assert_eq!(
        created.header("location"),
        Some("/admin/documents/JD-3?done=created")
    );
    let shown = server
        .get("/admin/documents/JD-3?done=created", Some(&alice))
        .await?;
    assert!(
        shown
            .body
            .contains("<p class=\"notice ok\" role=\"status\">Created JD-3.</p>"),
        "{}",
        shown.body
    );
    assert!(
        shown.body.contains(
            "data-draft-done=\"joedocs-draft:v2:alice:/admin/documents?project=joedocs\""
        ),
        "{}",
        shown.body
    );
    let source = server
        .get("/admin/documents/JD-3?view=source", Some(&alice))
        .await?;
    let text = &source.body;
    assert!(text.contains("type: briefs"), "{text}");
    assert!(text.contains("status: draft"), "{text}");
    assert!(text.contains("- web\n- editor\n"), "{text}");
    assert!(text.contains("created_by: alice"), "{text}");
    assert!(text.contains("Why.\n"), "{text}");
    assert!(!text.contains('\r'), "{text}");
    assert_eq!(outcomes_of(&server, "admin:web.new_page")?, ["ok"]);
    assert_eq!(outcomes_of(&server, "admin:documents.create")?, ["ok"]);
    server.stop().await
}

#[tokio::test]
async fn the_create_page_refuses_with_the_text_kept() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(true).await?;
    let text = "Kept text, line one.\n";
    let mut codes = Vec::new();
    for (fields, status, code) in [
        // A type that is not editable.
        (
            new_form("joedocs", "plans", "A plan", "draft", text),
            403,
            "forbidden",
        ),
        // A project that does not exist.
        (
            new_form("nowhere", "notes", "A note", "draft", text),
            404,
            "not_found",
        ),
        // A title the store refuses (a taken one gets a free file name,
        // as over MCP).
        (
            new_form("joedocs", "notes", "   ", "draft", text),
            400,
            "invalid_argument",
        ),
        // A status the workflow does not start a note in.
        (
            new_form("joedocs", "notes", "A note", "approved", text),
            400,
            "invalid_argument",
        ),
    ] {
        let refused = server
            .post_form("/admin/documents", &alice, Some(&csrf), &fields)
            .await?;
        assert_eq!(refused.status, status, "{fields:?}: {}", refused.body);
        assert!(
            refused.body.contains("Kept text, line one.\n</textarea>"),
            "{fields:?}: {}",
            refused.body
        );
        assert!(
            refused
                .body
                .contains("data-draft-base=\"\" data-draft-keep"),
            "{fields:?}: {}",
            refused.body
        );
        assert!(
            refused
                .body
                .contains("<p class=\"notice error\" role=\"alert\">"),
            "{fields:?}"
        );
        codes.push(code);
    }
    assert_eq!(outcomes_of(&server, "admin:documents.create")?, codes);
    server.stop().await
}

/// JD-147 MED-04: the create page offers the projects the user may write
/// in, and a `?project=` it does not offer leaves "Choose a project"
/// selected, so the browser picks none; a user who may write nowhere is
/// not offered New document.
#[tokio::test]
async fn the_create_page_chooses_no_project_it_does_not_offer() -> TestResult<()> {
    let (server, alice, _) = edit_server(false).await?;
    for path in [
        "/admin/documents/new?project=nope",
        "/admin/documents/new?project=",
        "/admin/documents/new",
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let options = select_options(&page.body, "new-project");
        let chosen: Vec<&str> = options
            .iter()
            .filter(|(_, _, selected)| *selected)
            .map(|(value, _, _)| value.as_str())
            .collect();
        // One project: an empty or missing one is that project; an unknown
        // one is no project.
        let expected = if path.ends_with("nope") {
            ""
        } else {
            "joedocs"
        };
        assert_eq!(chosen, [expected], "{path}: {options:?}");
        // The draft is that project's, or none's (AMD02-D-01).
        let key = format!(
            "data-draft-key=\"joedocs-draft:v2:alice:/admin/documents?project={expected}\""
        );
        assert!(page.body.contains(&key), "{path}: {}", page.body);
    }
    server.stop().await?;
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, |_| Ok(())).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let list = server.get("/admin/documents", Some(&alice)).await?;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(!list.body.contains("New document"), "{}", list.body);
    server.stop().await
}

/// JD-141 AMD01-D-04: a taken title gets a free file name, as over MCP;
/// both documents open.
#[tokio::test]
async fn a_taken_title_creates_a_second_document() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let created = server
            .post_form(
                "/admin/documents",
                &alice,
                Some(&csrf),
                &new_form("joedocs", "notes", "Same title", "draft", "Text.\n"),
            )
            .await?;
        assert_eq!(created.status, 303, "{}", created.body);
        let location = created.header("location").ok_or("no location")?;
        ids.push(location.trim_end_matches("?done=created").to_owned());
    }
    assert_ne!(ids[0], ids[1]);
    for id in &ids {
        let page = server.get(id, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{id}: {}", page.body);
        assert!(page.body.contains("Same title"), "{id}: {}", page.body);
    }
    server.stop().await
}

/// JD-156 AMD01-REQ-08: only agents name a model, so a plan a person
/// creates in the web interface needs none.
#[tokio::test]
async fn a_person_creates_a_plan_without_naming_a_model() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        |c| c.documents.editable_types = vec!["plans".into()],
        moved_fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let created = server
        .post_form(
            "/admin/documents",
            &alice,
            Some(&csrf),
            &new_form("joedocs", "plans", "Written by hand", "draft", "Text.\n"),
        )
        .await?;
    assert_eq!(created.status, 303, "{}", created.body);
    server.stop().await
}

/// JD-141 amendment 01 D-08: every page with the editor has the Markdown
/// help button after Full screen, More's item, and one help dialog, with
/// every example and key.
#[tokio::test]
async fn every_editor_page_has_the_markdown_help() -> TestResult<()> {
    let (server, alice, _) = edit_server(false).await?;
    for path in [
        "/admin/documents/new",
        "/admin/documents/JD-2/edit",
        "/admin/documents/JD-1/comments/new",
        "/admin/projects/joedocs/edit?file=agents",
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        let id = page
            .body
            .split("<textarea id=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .ok_or_else(|| format!("{path}: no text area"))?;
        let button = format!(
            "<button type=\"button\" data-help-button data-narrow-more aria-haspopup=\"dialog\" aria-controls=\"{id}-help\" aria-label=\"Markdown help\""
        );
        assert_eq!(
            page.body.matches(&button).count(),
            1,
            "{path}: {}",
            page.body
        );
        let after_full = page
            .body
            .split("data-fullscreen-button")
            .nth(1)
            .and_then(|rest| rest.split("</div>").next())
            .unwrap_or_default();
        assert!(after_full.contains(&button), "{path}: {after_full}");
        assert_eq!(
            page.body
                .matches("role=\"menuitem\" data-help-button>Markdown help</button>")
                .count(),
            1,
            "{path}"
        );
        assert_eq!(
            page.body
                .matches(&format!("<dialog id=\"{id}-help\""))
                .count(),
            1,
            "{path}: {}",
            page.body
        );
        assert_eq!(
            page.body.matches("<dialog id=").count(),
            2,
            "{path}: the picker and the help"
        );
        for example in ["## A section", "((JD-2))", "%%not shown%%", "```plantuml"] {
            assert!(page.body.contains(example), "{path}: {example}");
        }
        assert!(
            page.body.contains("<dt><kbd>Escape, then Tab</kbd></dt>"),
            "{path}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn only_a_user_is_offered_new_document() -> TestResult<()> {
    let (server, alice, _) = edit_server(false).await?;
    let list = server.get("/admin/documents", Some(&alice)).await?;
    // Short words, with the whole name for a screen reader and the tooltip
    // (JD-159 AMD01-REQ-02).
    let new = "<a class=\"button\" href=\"/admin/documents/new\" aria-label=\"New document\" title=\"New document\"><svg class=\"button-icon\" aria-hidden=\"true\" focusable=\"false\"><use href=\"#icon-new\"/></svg>New</a>";
    assert!(list.body.contains(new), "{}", list.body);
    for icon in ["new", "upload"] {
        assert!(
            list.body.contains(&format!("<symbol id=\"icon-{icon}\"")),
            "{icon}"
        );
    }
    assert!(list.body.contains(
        "<button type=\"button\" class=\"secondary\" commandfor=\"upload\" command=\"show-modal\" aria-label=\"Upload document\" title=\"Upload document\"><svg class=\"button-icon\" aria-hidden=\"true\" focusable=\"false\"><use href=\"#icon-upload\"/></svg>Upload</button>"
    ), "{}", list.body);
    let project = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    assert!(
        project.body.contains(
            "<a role=\"menuitem\" href=\"/admin/documents/new?project=joedocs\">New document</a>"
        ),
        "{}",
        project.body
    );
    // With the workflow off, every status is offered.
    let page = server.get("/admin/documents/new", Some(&alice)).await?;
    assert!(
        select_options(&page.body, "new-status").len() > 1,
        "{}",
        page.body
    );
    // An admin token's session creates nothing.
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let list = server.get("/admin/documents", Some(&token)).await?;
    assert!(!list.body.contains("New document"), "{}", list.body);
    let project = server.get("/admin/projects/joedocs", Some(&token)).await?;
    assert!(!project.body.contains("New document"), "{}", project.body);
    let refused = server.get("/admin/documents/new", Some(&token)).await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let posted = server
        .post_form(
            "/admin/documents",
            &token,
            Some(&token_csrf),
            &new_form("joedocs", "notes", "A note", "draft", "x\n"),
        )
        .await?;
    assert_eq!(posted.status, 403, "{}", posted.body);
    server.stop().await
}

// --- JD-141 STEP-09: revert ---------------------------------------------------

/// The revert dialog's form fields.
fn revert_form<'a>(
    version: &'a str,
    revision: &'a str,
    reason: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("version", version),
        ("revision", revision),
        ("reason", reason),
    ]
}

/// Alice saves JD-2 at revision 3 with new text, tags and status, so it
/// is at revision 4.
async fn changed_after_revision_3(
    server: &Server,
    alice: &str,
    csrf: &str,
    summary: &str,
) -> TestResult<()> {
    let saved = server
        .post_form(
            "/admin/documents/JD-2/edit",
            alice,
            Some(csrf),
            &edit_form("3", "Changed.\n", "gamma", "review", summary),
        )
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    Ok(())
}

#[tokio::test]
async fn reverting_brings_back_an_earlier_revision_with_the_reason() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    changed_after_revision_3(&server, &alice, &csrf, "").await?;
    let latest = server.get("/admin/documents/JD-2", Some(&alice)).await?;
    assert!(!latest.body.contains("revert-dialog"), "{}", latest.body);
    let old = server
        .get("/admin/documents/JD-2?version=3", Some(&alice))
        .await?;
    assert!(
        old.body.contains(
            "<button type=\"button\" role=\"menuitem\" commandfor=\"revert-dialog\" command=\"show-modal\">Revert to this revision…</button>"
        ),
        "{}",
        old.body
    );
    assert!(
        old.body
            .contains("<input type=\"hidden\" name=\"revision\" value=\"4\">"),
        "{}",
        old.body
    );
    // Not on a file's page.
    let file = server
        .get("/admin/documents/JD-2?file=log&version=3", Some(&alice))
        .await?;
    assert!(!file.body.contains("revert-dialog"), "{}", file.body);
    let reverted = server
        .post_form(
            "/admin/documents/JD-2/revert",
            &alice,
            Some(&csrf),
            &revert_form("3", "4", "Undo the change"),
        )
        .await?;
    assert_eq!(reverted.status, 303, "{}", reverted.body);
    assert_eq!(
        reverted.header("location"),
        Some("/admin/documents/JD-2?done=reverted&from=3")
    );
    let page = server
        .get("/admin/documents/JD-2?done=reverted&from=3", Some(&alice))
        .await?;
    assert!(
        page.body
            .contains("Reverted JD-2 to revision 3; it is now at revision 5."),
        "{}",
        page.body
    );
    assert!(page.body.contains("First."), "{}", page.body);
    assert!(!page.body.contains("Changed."), "{}", page.body);
    assert!(page.body.contains("alpha"), "{}", page.body);
    let history = server
        .get("/admin/documents/JD-2/history", Some(&alice))
        .await?;
    assert!(history.body.contains("Undo the change"), "{}", history.body);
    assert_eq!(outcomes_of(&server, "admin:documents.revert")?, ["ok"]);
    server.stop().await
}

#[tokio::test]
async fn a_revert_needs_a_reason_the_latest_revision_and_a_user() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    changed_after_revision_3(&server, &alice, &csrf, "").await?;
    let path = "/admin/documents/JD-2/revert";
    let no_reason = server
        .post_form(path, &alice, Some(&csrf), &revert_form("3", "4", "  "))
        .await?;
    assert_eq!(no_reason.status, 400, "{}", no_reason.body);
    assert!(no_reason.body.contains("reason"), "{}", no_reason.body);
    let stale = server
        .post_form(path, &alice, Some(&csrf), &revert_form("3", "3", "Undo"))
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let latest = server
        .post_form(path, &alice, Some(&csrf), &revert_form("4", "4", "Undo"))
        .await?;
    assert_eq!(latest.status, 400, "{}", latest.body);
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let old = server
        .get("/admin/documents/JD-2?version=3", Some(&token))
        .await?;
    assert!(!old.body.contains("revert-dialog"), "{}", old.body);
    let refused = server
        .post_form(
            path,
            &token,
            Some(&token_csrf),
            &revert_form("3", "4", "Undo"),
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(
        outcomes_of(&server, "admin:documents.revert")?,
        [
            "invalid_argument",
            "conflict",
            "invalid_argument",
            "user_required"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_workflow_checks_a_revert_s_status() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(true).await?;
    changed_after_revision_3(&server, &alice, &csrf, "Ready for review").await?;
    // A note in review may not go back to draft.
    let refused = server
        .post_form(
            "/admin/documents/JD-2/revert",
            &alice,
            Some(&csrf),
            &revert_form("3", "4", "Undo the change"),
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("approved"), "{}", refused.body);
    server.stop().await
}

// --- JD-141 STEP-10: the project file editor ---------------------------------

/// The project file page's form fields.
fn project_file_form<'a>(
    file: &'a str,
    revision: &'a str,
    content: &'a str,
    summary: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("file", file),
        ("revision", revision),
        ("content", content),
        ("summary", summary),
    ]
}

/// The project page offers Edit AGENTS.md and Edit ABOUT.md to Alice, and
/// the ABOUT.md page opens at project revision 0 with the editor.
async fn project_file_entries(server: &Server, alice: &str) -> TestResult<()> {
    let project = server.get("/admin/projects/joedocs", Some(alice)).await?;
    let menu = segment(&project.body, "id=\"project-actions\" popover", "</div>");
    for (slug, name) in [("agents", "AGENTS.md"), ("about", "ABOUT.md")] {
        assert!(
            menu.contains(&format!(
                "<a role=\"menuitem\" href=\"/admin/projects/joedocs/edit?file={slug}\">Edit {name}</a>"
            )),
            "{menu}"
        );
    }
    assert!(
        project
            .body
            .contains("or edit it with Edit ABOUT.md in the Actions menu"),
        "{}",
        project.body
    );
    let page = server
        .get("/admin/projects/joedocs/edit?file=about", Some(alice))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("data-project=\"joedocs\""),
        "{}",
        page.body
    );
    assert!(
        page.body.contains(
            "data-draft-key=\"joedocs-draft:v2:alice:/admin/projects/joedocs/files?file=about\""
        ),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("<input type=\"hidden\" name=\"revision\" value=\"0\">"),
        "{}",
        page.body
    );
    Ok(())
}

#[tokio::test]
async fn a_user_writes_the_project_s_about_and_agents_files() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    project_file_entries(&server, &alice).await?;
    let path = "/admin/projects/joedocs/files";
    let about = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &project_file_form(
                "about",
                "0",
                "# About\n\nSee [[Field notes]].\n",
                "Say what it is",
            ),
        )
        .await?;
    assert_eq!(about.status, 303, "{}", about.body);
    assert_eq!(
        about.header("location"),
        Some("/admin/projects/joedocs?written=ABOUT&revision=1")
    );
    let shown = server
        .get(
            "/admin/projects/joedocs?written=ABOUT&revision=1",
            Some(&alice),
        )
        .await?;
    assert!(
        shown
            .body
            .contains("Wrote ABOUT.md of project joedocs: project revision 1."),
        "{}",
        shown.body
    );
    assert!(
        shown.body.contains(
            "data-draft-done=\"joedocs-draft:v2:alice:/admin/projects/joedocs/files?file=about\""
        ),
        "{}",
        shown.body
    );
    // Its links resolve in the project.
    assert!(
        shown.body.contains("href=\"/admin/documents/JD-2\""),
        "{}",
        shown.body
    );
    let agents = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &project_file_form(
                "agents",
                "1",
                "# Agents\n\nUse the backlog.\n",
                "First rules",
            ),
        )
        .await?;
    assert_eq!(agents.status, 303, "{}", agents.body);
    let after = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    let notice = segment(&after.body, "class=\"notice warn agents-notice\"", "</div>");
    assert!(
        notice.contains("AGENTS.md</code> changed by alice"),
        "{notice}"
    );
    let history = server
        .get("/admin/projects/joedocs/history", Some(&alice))
        .await?;
    assert!(history.body.contains("Say what it is"), "{}", history.body);
    assert!(history.body.contains("First rules"), "{}", history.body);
    assert_eq!(outcomes_of(&server, "admin:projects.file")?, ["ok", "ok"]);
    server.stop().await
}

// --- JD-141 AMD03-D-04: each send's ID ----------------------------------------

/// A send ID as the editor makes it: 32 hex digits.
const SENT: &str = "0123456789abcdef0123456789abcdef";

/// `fields` with the editor's `draft_sent` field.
fn with_sent<'a>(mut fields: Vec<(&'a str, &'a str)>, sent: &'a str) -> Vec<(&'a str, &'a str)> {
    fields.push(("draft_sent", sent));
    fields
}

/// The result page at `location` names the send ID `sent` beside its
/// draft, and the same page with another `sent` names none.
async fn names_its_send(server: &Server, alice: &str, location: &str) -> TestResult<()> {
    let address = location.split('#').next().unwrap_or(location);
    let shown = server.get(address, Some(alice)).await?;
    assert!(
        shown.body.contains(&format!("data-draft-sent=\"{SENT}\"")),
        "{address}: {}",
        shown.body
    );
    let other = address.replace(SENT, "a%20b");
    let shown = server.get(&other, Some(alice)).await?;
    assert!(
        shown.body.contains("data-draft-done=\""),
        "{other}: {}",
        shown.body
    );
    assert!(
        !shown.body.contains("data-draft-sent"),
        "{other}: {}",
        shown.body
    );
    Ok(())
}

/// A document edit: [`every_save_carries_its_send_id_to_the_result_page`].
async fn edit_carries_its_send_id(server: &Server, alice: &str, csrf: &str) -> TestResult<()> {
    let edit = |revision, text| edit_form(revision, text, "alpha", "draft", "");
    let saved = server
        .post_form(
            "/admin/documents/JD-2/edit",
            alice,
            Some(csrf),
            &with_sent(edit("2", "# Field notes\n\nSent.\n"), SENT),
        )
        .await?;
    let location = saved.header("location").unwrap_or("").to_owned();
    assert_eq!(
        location,
        format!("/admin/documents/JD-2?done=edited&sent={SENT}")
    );
    names_its_send(server, alice, &location).await?;
    let saved = server
        .post_form(
            "/admin/documents/JD-2/edit",
            alice,
            Some(csrf),
            &with_sent(edit("4", "# Field notes\n\nAgain.\n"), &"a".repeat(65)),
        )
        .await?;
    assert_eq!(
        saved.header("location"),
        Some("/admin/documents/JD-2?done=edited")
    );
    Ok(())
}

/// A new document: [`every_save_carries_its_send_id_to_the_result_page`].
async fn create_carries_its_send_id(server: &Server, alice: &str, csrf: &str) -> TestResult<()> {
    let created = server
        .post_form(
            "/admin/documents",
            alice,
            Some(csrf),
            &with_sent(
                new_form("joedocs", "notes", "Sent note", "draft", "Text."),
                SENT,
            ),
        )
        .await?;
    let location = created.header("location").unwrap_or("").to_owned();
    assert!(
        location.starts_with("/admin/documents/JD-")
            && location.ends_with(&format!("?done=created&sent={SENT}")),
        "{location}"
    );
    names_its_send(server, alice, &location).await?;
    let created = server
        .post_form(
            "/admin/documents",
            alice,
            Some(csrf),
            &with_sent(
                new_form("joedocs", "notes", "Plain note", "draft", "Text."),
                "a&done=created",
            ),
        )
        .await?;
    let location = created.header("location").unwrap_or("");
    assert!(location.ends_with("?done=created"), "{location}");
    Ok(())
}

/// A comment, added then edited: [`every_save_carries_its_send_id_to_the_result_page`].
async fn comments_carry_their_send_id(server: &Server, alice: &str, csrf: &str) -> TestResult<()> {
    let added = server
        .post_form(
            "/admin/documents/JD-2/comments",
            alice,
            Some(csrf),
            &[("content", "Sent."), ("reply_to", ""), ("draft_sent", SENT)],
        )
        .await?;
    let location = added.header("location").unwrap_or("").to_owned();
    assert!(
        location.starts_with("/admin/documents/JD-2/comments?done=added&comment=")
            && location.contains(&format!("&sent={SENT}#c")),
        "{location}"
    );
    names_its_send(server, alice, &location).await?;
    let number = location.rsplit("#c").next().unwrap_or("").to_owned();
    let page = server
        .get(
            &format!("/admin/documents/JD-2/comments/{number}/edit"),
            Some(alice),
        )
        .await?;
    let shown = page.field("shown").ok_or("no shown field")?;
    let edited = server
        .post_form(
            &format!("/admin/documents/JD-2/comments/{number}"),
            alice,
            Some(csrf),
            &[
                ("content", "Sent again."),
                ("shown", &shown),
                ("draft_sent", "é"),
            ],
        )
        .await?;
    assert_eq!(
        edited.header("location"),
        Some(
            format!("/admin/documents/JD-2/comments?done=edited&comment={number}#c{number}")
                .as_str()
        )
    );
    let page = server
        .get(
            &format!("/admin/documents/JD-2/comments/{number}/edit"),
            Some(alice),
        )
        .await?;
    let shown = page.field("shown").ok_or("no shown field")?;
    let edited = server
        .post_form(
            &format!("/admin/documents/JD-2/comments/{number}"),
            alice,
            Some(csrf),
            &[
                ("content", "Sent a third time."),
                ("shown", &shown),
                ("draft_sent", SENT),
            ],
        )
        .await?;
    let location = edited.header("location").unwrap_or("").to_owned();
    assert_eq!(
        location,
        format!(
            "/admin/documents/JD-2/comments?done=edited&comment={number}&sent={SENT}#c{number}"
        )
    );
    names_its_send(server, alice, &location).await?;
    Ok(())
}

/// A project file: [`every_save_carries_its_send_id_to_the_result_page`].
async fn project_files_carry_their_send_id(
    server: &Server,
    alice: &str,
    csrf: &str,
) -> TestResult<()> {
    let path = "/admin/projects/joedocs/files";
    let about = server
        .post_form(
            path,
            alice,
            Some(csrf),
            &with_sent(project_file_form("about", "0", "# About\n", ""), SENT),
        )
        .await?;
    let location = about.header("location").unwrap_or("").to_owned();
    assert_eq!(
        location,
        format!("/admin/projects/joedocs?written=ABOUT&revision=1&sent={SENT}")
    );
    names_its_send(server, alice, &location).await?;
    let agents = server
        .post_form(
            path,
            alice,
            Some(csrf),
            &with_sent(project_file_form("agents", "1", "# Agents\n", ""), "a b"),
        )
        .await?;
    assert_eq!(
        agents.header("location"),
        Some("/admin/projects/joedocs?written=AGENTS&revision=2")
    );
    Ok(())
}

/// Every save route with an editor (a document edit, a new document, a
/// comment added or edited, a project file) carries a valid `draft_sent`
/// to its result page as `sent`, which names it as `data-draft-sent`, and
/// drops an invalid one; a page that is no save's result names none.
#[tokio::test]
async fn every_save_carries_its_send_id_to_the_result_page() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    edit_carries_its_send_id(&server, &alice, &csrf).await?;
    create_carries_its_send_id(&server, &alice, &csrf).await?;
    comments_carry_their_send_id(&server, &alice, &csrf).await?;
    project_files_carry_their_send_id(&server, &alice, &csrf).await?;
    // A page that is no save's result names no send.
    let plain = server
        .get(&format!("/admin/documents/JD-2?sent={SENT}"), Some(&alice))
        .await?;
    assert!(!plain.body.contains("data-draft-sent"), "{}", plain.body);
    // Every editor's form has the field, empty until the page sends it.
    let page = server
        .get("/admin/documents/JD-2/edit", Some(&alice))
        .await?;
    assert!(
        page.body.contains(
            "<input type=\"hidden\" name=\"draft_sent\" value=\"\" autocomplete=\"off\">"
        ),
        "{}",
        page.body
    );
    server.stop().await
}

/// The conflict page `body` of ABOUT.md, opened at project revision 0
/// and refused at 1, links to the file's own changes (JD-147 MED-02) in a
/// new tab, and offers the latest revision once seen (JD-141 AMD01-D-03).
async fn project_conflict_links_its_file(
    server: &Server,
    alice: &str,
    body: &str,
) -> TestResult<()> {
    let diff = "/admin/projects/joedocs/diff?file=ABOUT&#38;from=0";
    assert!(
        body.contains(&format!(
            "Project joedocs changed since you opened this page at revision 0. <a href=\"{diff}\" target=\"_blank\" rel=\"noopener\">See what changed</a>"
        )),
        "{}",
        body
    );
    assert!(
        body.contains("data-use-revision=\"1\">Use revision 1</button>"),
        "{}",
        body
    );
    assert!(
        body.contains("data-draft-diff=\"/admin/projects/joedocs/diff?file=ABOUT\""),
        "{}",
        body
    );
    let changes = server.get(&diff.replace("&#38;", "&"), Some(alice)).await?;
    assert_eq!(changes.status, 200, "{}", changes.body);
    assert!(changes.body.contains("One."), "{}", changes.body);
    Ok(())
}

#[tokio::test]
async fn a_project_file_save_is_refused_with_the_text_kept() -> TestResult<()> {
    let (server, alice, csrf) = edit_server(false).await?;
    let path = "/admin/projects/joedocs/files";
    let first = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &project_file_form("about", "0", "One.\n", ""),
        )
        .await?;
    assert_eq!(first.status, 303, "{}", first.body);
    let stale = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &project_file_form("about", "0", "Two, from an old page.\n", ""),
        )
        .await?;
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(
        stale.body.contains("Two, from an old page.\n</textarea>"),
        "{}",
        stale.body
    );
    project_conflict_links_its_file(&server, &alice, &stale.body).await?;
    let empty = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &project_file_form("about", "1", "", ""),
        )
        .await?;
    assert_eq!(empty.status, 400, "{}", empty.body);
    assert!(empty.body.contains("cannot be removed"), "{}", empty.body);
    let keys = server
        .post_form(
            path,
            &alice,
            Some(&csrf),
            &project_file_form("keys", "1", "x\n", ""),
        )
        .await?;
    assert_eq!(keys.status, 400, "{}", keys.body);
    // An admin token's session writes nothing.
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let menu = server.get("/admin/projects/joedocs", Some(&token)).await?;
    assert!(!menu.body.contains("/edit?file=about"), "{}", menu.body);
    let page = server
        .get("/admin/projects/joedocs/edit?file=about", Some(&token))
        .await?;
    assert_eq!(page.status, 403, "{}", page.body);
    let save = server
        .post_form(
            path,
            &token,
            Some(&token_csrf),
            &project_file_form("about", "1", "x\n", ""),
        )
        .await?;
    assert_eq!(save.status, 403, "{}", save.body);
    assert_eq!(
        outcomes_of(&server, "admin:projects.file")?,
        [
            "ok",
            "conflict",
            "invalid_argument",
            "invalid_argument",
            "user_required"
        ]
    );
    let missing = server
        .get("/admin/projects/nowhere/edit?file=about", Some(&alice))
        .await?;
    assert_eq!(missing.status, 404, "{}", missing.body);
    server.stop().await
}

// --- Vendored browser files (JD-141 amendment 01 D-11) -----------------------

/// Every file in `src/web/assets/vendor/` but the licences and the
/// manifest is listed in `vendored.toml` with its bytes' SHA-256, and its
/// npm package and version agree with `package.json` (an exact version)
/// and `package-lock.json`, so a Dependabot pull request that bumps a
/// package stays red until the vendored file is updated with it.
#[test]
fn vendored_browser_files_match_their_manifest_and_lockfile() -> TestResult<()> {
    use sha2::{Digest as _, Sha256};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let vendor = root.join("src/web/assets/vendor");
    let manifest: toml::Table = std::fs::read_to_string(vendor.join("vendored.toml"))?.parse()?;
    let package: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("package.json"))?)?;
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("package-lock.json"))?)?;
    assert_eq!(package["private"], serde_json::json!(true));
    assert!(
        package.get("scripts").is_none(),
        "package.json runs nothing"
    );
    let declared = package["dependencies"]
        .as_object()
        .ok_or("package.json has no dependencies")?;
    for (name, version) in declared {
        let version = version.as_str().ok_or("a version is a string")?;
        assert!(
            version.chars().all(|c| c.is_ascii_digit() || c == '.'),
            "{name}: {version} is not an exact version"
        );
        assert_eq!(
            lock["packages"][format!("node_modules/{name}")]["version"].as_str(),
            Some(version),
            "{name}: package-lock.json"
        );
    }
    let files = manifest
        .get("file")
        .and_then(toml::Value::as_array)
        .ok_or("vendored.toml has no [[file]]")?;
    let mut listed = Vec::new();
    for file in files {
        let field = |key: &str| {
            file.get(key)
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("vendored.toml: a file has no {key}"))
        };
        let (path, name, version) = (field("path")?, field("package")?, field("version")?);
        let bytes = std::fs::read(vendor.join(&path))?;
        let sum = Sha256::digest(&bytes)
            .iter()
            .fold(String::new(), |mut hex, b| {
                use std::fmt::Write as _;
                let _ = write!(hex, "{b:02x}");
                hex
            });
        assert_eq!(sum, field("sha256")?, "{path}: its bytes changed");
        assert_eq!(
            declared.get(&name).and_then(serde_json::Value::as_str),
            Some(version.as_str()),
            "{path}: {name} in package.json"
        );
        assert!(vendor.join(field("licence")?).is_file(), "{path}: licence");
        listed.push(path);
    }
    // highlight.js advisories are filed against `highlight.js`: it is
    // declared at the CDN build's version.
    assert_eq!(
        declared.get("highlight.js"),
        declared.get("@highlightjs/cdn-assets")
    );
    for entry in std::fs::read_dir(&vendor)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            name.ends_with(".LICENSE") || name == "vendored.toml" || listed.contains(&name),
            "{name} is not in vendored.toml"
        );
    }
    Ok(())
}

// --- JD-141 amendment 01 AMD01-10: code highlighting -------------------------

/// A Python block, for highlight.js.
const PYTHON: &str = "```python\ndef greet(name):\n    return \"hi \" + name\n```\n";

/// `code_fixture`: JD-1 to JD-3 of the comments fixture, plus CD-1 with a
/// Python block and CD-2 with only code that names no language, each with
/// a comment like it.
fn code_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewComment, NewDocument};
    comments_fixture(store)?;
    store.add_project("code", "CD", None)?;
    let agent = Actor::new("laptop-key", "claude-code").with_key("key-1");
    for (title, content) in [
        ("Python sample", PYTHON),
        (
            "Plain sample",
            "```\nno language\n```\n\n```mermaid\ngraph TD\n  A --> B\n```\n",
        ),
    ] {
        let id = store
            .create(
                &agent,
                NewDocument {
                    project: "code".into(),
                    doc_type: Some("notes".into()),
                    title: title.into(),
                    content: content.into(),
                    multifile: true,
                    ..NewDocument::default()
                },
            )?
            .id;
        store.add_comment(
            &agent,
            &NewComment {
                document_id: &id,
                content,
                reply_to: None,
            },
        )?;
    }
    Ok(())
}

/// The pages `code_fixture`'s CD-1 (`true`) and CD-2 (`false`) show
/// Markdown on: the document, its print page and its comments.
const CODE_PAGES: [(&str, bool); 6] = [
    ("/admin/documents/CD-1", true),
    ("/admin/documents/CD-1/print", true),
    ("/admin/documents/CD-1/comments", true),
    ("/admin/documents/CD-2", false),
    ("/admin/documents/CD-2/print", false),
    ("/admin/documents/CD-2/comments", false),
];

/// JD-141 amendment 01 D-09 and D-10: a page with a block naming its
/// language carries highlight.js's address, for `app.js` to load; a page
/// without one, and every page with `web_code_highlighting` off, does not.
/// The preview names it in a header the same way. The content policy is
/// unchanged: highlight.js is one of the server's own scripts and sets no
/// `style`.
#[tokio::test]
async fn a_page_with_code_offers_highlight_js_unless_turned_off() -> TestResult<()> {
    for on in [true, false] {
        let (server, alice_initial, _) = start_with_two_users_configured(
            |config| config.admin.web_code_highlighting = on,
            code_fixture,
        )
        .await?;
        let cookie = server.login().await?;
        for (path, has_code) in CODE_PAGES {
            let page = server.get(path, Some(&cookie)).await?;
            assert_eq!(page.status, 200, "{path}: {}", page.body);
            assert!(
                !has_code || page.body.contains("<code class=\"language-python\">"),
                "{path}: {}",
                page.body
            );
            let offered = page.body.contains("/highlight.min.js\">")
                && page.body.contains("data-highlight-src=\"/admin/assets/");
            assert_eq!(
                offered,
                on && has_code,
                "{path} (setting {on}): {}",
                page.body
            );
            assert!(
                !page.body.contains("/highlight.min.js\" defer"),
                "loaded on demand, never by the page: {path}"
            );
            let csp = page.header("content-security-policy").ok_or("no policy")?;
            assert!(
                csp == CSP || csp == format!("{CSP}; style-src-attr 'unsafe-inline'"),
                "{path}: {csp}"
            );
            assert_eq!(
                csp.contains("unsafe-inline"),
                path.contains("CD-2"),
                "only the pages with Mermaid (Pele) loosen it: {path}: {csp}"
            );
        }
        let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
        for (content, has_code) in [(PYTHON, true), ("```\nplain\n```\n", false)] {
            let preview = server
                .post_form(
                    "/admin/preview",
                    &alice,
                    Some(&csrf),
                    &[("project", "code"), ("content", content)],
                )
                .await?;
            assert_eq!(preview.status, 200, "{}", preview.body);
            let src = preview.header("x-joedocs-highlight-src");
            assert_eq!(src.is_some(), on && has_code, "{content} (setting {on})");
            assert!(
                src.is_none_or(
                    |s| s.starts_with("/admin/assets/") && s.ends_with("/highlight.min.js")
                ),
                "{src:?}"
            );
        }
        server.stop().await?;
    }
    Ok(())
}

// --- Roles: what each person sees (0.7.3, JD-148 STEP-03) ------------------

/// [`fixture`], a project `hideaway` (key `HW`) with a live document,
/// `HW-1` "Zebra plan", and an archived one, `HW-2`, and `JD-5`, which
/// links `HW-1` as a quick link, its comment and a bare ID.
fn hidden_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    fixture(store)?;
    let actor = Actor::new("laptop-key", "claude-code");
    store.add_project("hideaway", "HW", Some("Hideaway"))?;
    let hidden = store.create(
        &actor,
        NewDocument {
            project: "hideaway".into(),
            doc_type: Some("plans".into()),
            title: "Zebra plan".into(),
            content: "The zebraword lives here.\n".into(),
            ..NewDocument::default()
        },
    )?;
    assert_eq!(hidden.id, "HW-1");
    let gone = store.create(
        &actor,
        NewDocument {
            project: "hideaway".into(),
            title: "Zebra archive".into(),
            content: "Old zebraword.\n".into(),
            ..NewDocument::default()
        },
    )?;
    store.archive(&actor, &gone.id, "obsolete")?;
    let linking = store.create(
        &actor,
        NewDocument {
            project: "joedocs".into(),
            title: "Linking note".into(),
            content: "See ((HW-1)), ((HW-1-1)) and HW-1.\n".into(),
            ..NewDocument::default()
        },
    )?;
    assert_eq!(linking.id, "JD-5");
    Ok(())
}

/// A server with [`hidden_fixture`], and `alice` (a global writer with
/// `no_access` on `hideaway`) signed in: her cookie.
async fn start_hidden() -> TestResult<(Server, String)> {
    start_hidden_with(|_| Ok(())).await
}

/// [`start_hidden`], with `more` done on the store after the fixture.
async fn start_hidden_with(
    more: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<(Server, String)> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(
        |_| {},
        move |store| {
            hidden_fixture(store)?;
            more(store)?;
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            store.create_user_as(
                "alice",
                joedocs::store::GlobalRole::Writer,
                &hash,
                &joedocs::auth::OsRandom,
            )?;
            store.set_project_role(
                "test",
                "hideaway",
                "alice",
                Some(joedocs::store::Role::NoAccess),
            )?;
            if let Ok(mut slot) = keep.lock() {
                password.expose_secret().clone_into(&mut slot);
            }
            Ok(())
        },
    )
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    let (cookie, _, _) = signed_in_as(&server, "alice", &password).await?;
    Ok((server, cookie))
}

/// Whether `body` shows anything of the hidden project. A search page
/// shows its own query, so the words searched for are not counted.
fn shows_hideaway(body: &str) -> bool {
    [
        "hideaway",
        "Hideaway",
        "HW-1",
        "HW-2",
        "Zebra plan",
        "Zebra archive",
        "zebraword lives",
    ]
    .iter()
    .any(|word| body.contains(word))
}

#[tokio::test]
async fn a_hidden_project_is_left_out_of_every_list_and_search() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    // Every list, count, search and suggestion leaves it out.
    for path in [
        "/admin/",
        "/admin/board",
        "/admin/board?fragment=1&set=all",
        "/admin/documents",
        "/admin/documents?fragment=1&set=all",
        "/admin/projects",
        "/admin/archive",
        "/admin/search?q=zebraword",
        "/admin/search?q=Zebra",
        "/admin/search/suggest?q=Zebra&set=all",
        "/admin/account?tab=sets",
        "/admin/documents/new",
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert!(!shows_hideaway(&page.body), "{path}: {}", page.body);
    }
    // An exact ID is searched as text, never opened or suggested.
    for path in [
        "/admin/search?q=HW-1",
        "/admin/search?q=HW-2",
        "/admin/search/suggest?q=HW-1&set=all",
    ] {
        let named = server.get(path, Some(&alice)).await?;
        assert_eq!(named.status, 200, "{path}: {}", named.body);
        assert!(!named.body.contains("Zebra"), "{path}: {}", named.body);
        assert!(
            !named.body.contains("/admin/documents/HW-"),
            "{path}: {}",
            named.body
        );
        assert!(!named.body.contains("archived"), "{path}: {}", named.body);
    }
    // Naming it in a filter of the text is naming no project (JD-168 D-13).
    for name in ["hideaway", "nowhere"] {
        let path = format!("/admin/search?q=project:{name}");
        let page = server.get(&path, Some(&alice)).await?;
        assert_eq!(page.status, 400, "{path}: {}", page.body);
        let refused = format!("no project &#34;{name}&#34;. Projects: ");
        assert!(page.body.contains(&refused), "{path}: {}", page.body);
        assert_eq!(
            page.body.matches("hideaway").count(),
            page.body.matches(name).count() * usize::from(name == "hideaway"),
            "{path}: it is never offered"
        );
    }
    // Naming it in an address is naming no project.
    for path in [
        "/admin/documents?project=hideaway",
        "/admin/board?project=hideaway",
        "/admin/archive?project=hideaway",
        "/admin/search?q=x&project=hideaway",
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 400, "{path}: {}", page.body);
        assert!(!page.body.contains("Zebra"), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_hidden_projects_pages_are_404_and_links_to_it_name_nothing() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    // Its documents' and its own pages answer 404, as a missing one does.
    for path in [
        "/admin/documents/HW-1",
        "/admin/documents/hw-1",
        "/admin/documents/HW-1/history",
        "/admin/documents/HW-1/diff?from=1&to=1",
        "/admin/documents/HW-1/download",
        "/admin/documents/HW-1/print",
        "/admin/documents/HW-1/comments",
        "/admin/documents/HW-1/comments/new",
        "/admin/documents/HW-1/stream",
        "/admin/documents/HW-1/edit",
        "/admin/documents/HW-2",
        "/admin/board/preview/HW-1",
        "/admin/projects/hideaway",
        "/admin/projects/HW",
        "/admin/projects/hideaway/history",
        "/admin/projects/hideaway/edit?file=about",
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 404, "{path}: {}", page.body);
        assert!(!page.body.contains("Zebra"), "{path}: {}", page.body);
    }
    let missing = server.get("/admin/documents/HW-9", Some(&alice)).await?;
    let hidden = server.get("/admin/documents/HW-1", Some(&alice)).await?;
    assert_eq!(
        hidden.body.replace("HW-1", "HW-9"),
        missing.body,
        "a hidden document's page is a missing one's"
    );
    // Links to its documents render as text, as an unknown ID does.
    let linking = server.get("/admin/documents/JD-5", Some(&alice)).await?;
    assert_eq!(linking.status, 200, "{}", linking.body);
    assert!(!linking.body.contains("Zebra"), "{}", linking.body);
    assert!(
        !linking.body.contains("href=\"/admin/documents/HW-1\""),
        "{}",
        linking.body
    );
    // The global admin's pages are unchanged.
    let admin = server.login().await?;
    let linking = server.get("/admin/documents/JD-5", Some(&admin)).await?;
    assert!(linking.body.contains("Zebra plan"), "{}", linking.body);
    assert_eq!(
        server
            .get("/admin/documents/HW-1", Some(&admin))
            .await?
            .status,
        200
    );
    server.stop().await
}

#[tokio::test]
async fn neither_the_preview_nor_a_new_document_reaches_a_hidden_project() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    // The editor's preview resolves links as the page does, and neither it
    // nor a new document reaches the hidden project.
    let csrf = server.csrf(&alice).await?;
    let preview = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[("project", "joedocs"), ("content", "See ((HW-1)).")],
        )
        .await?;
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert!(
        preview.body.contains("No document HW-1"),
        "{}",
        preview.body
    );
    for (path, fields) in [
        (
            "/admin/preview",
            vec![("project", "hideaway"), ("content", "x")],
        ),
        (
            "/admin/documents",
            new_form("hideaway", "briefs", "Sneaky", "draft", "x"),
        ),
    ] {
        let refused = server.post_form(path, &alice, Some(&csrf), &fields).await?;
        assert_eq!(refused.status, 404, "{path}: {}", refused.body);
        assert!(!refused.body.contains("project set"), "{path}");
    }
    // The global admin's pages are unchanged.
    let admin = server.login().await?;
    for path in ["/admin/projects", "/admin/documents", "/admin/archive"] {
        let page = server.get(path, Some(&admin)).await?;
        assert!(page.body.contains("hideaway"), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn the_navigation_shows_only_the_pages_a_role_may_use() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    let admin_only = [
        "href=\"/admin/users\"",
        "href=\"/admin/keys\"",
        "href=\"/admin/audit\"",
        "href=\"/admin/maintenance\"",
        "href=\"/admin/front-matter\"",
    ];
    for path in ["/admin/", "/admin/projects", "/admin/projects/joedocs"] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        for link in admin_only {
            assert!(!page.body.contains(link), "{path}: {link}");
        }
        for link in ["href=\"/admin/board\"", "href=\"/admin/documents\""] {
            assert!(page.body.contains(link), "{path}: {link}");
        }
        assert!(!page.body.contains("Recent activity"), "{path}");
        assert_eq!(html_problems(&page.body), Vec::<String>::new(), "{path}");
    }
    let admin = server.login().await?;
    let page = server.get("/admin/", Some(&admin)).await?;
    for link in &admin_only[..4] {
        assert!(page.body.contains(link), "{link}");
    }
    assert!(page.body.contains("Recent activity"));
    server.stop().await
}

// --- Roles: what each person may do (0.7.3, JD-148 STEP-04) ----------------

/// The people of [`start_roles`], least first, with the level each has on
/// `joedocs`: 1 reader, 2 `comment_only`, 3 writer, 4 project admin, 5
/// global admin.
const ROLE_PEOPLE: [(&str, u8); 5] = [
    ("rita", 1),
    ("carl", 2),
    ("will", 3),
    ("pam", 4),
    ("gina", 5),
];

/// A server with [`fixture`], a comment on `JD-3`, an API key `ci` and the
/// people of [`ROLE_PEOPLE`], each signed in: `(server, [(cookie, csrf)])`.
async fn start_roles() -> TestResult<(Server, Vec<(String, String)>)> {
    start_roles_configured(|_| {}).await
}

/// [`start_roles`] with `configure` applied to the server's configuration.
async fn start_roles_configured(
    configure: impl FnOnce(&mut Config),
) -> TestResult<(Server, Vec<(String, String)>)> {
    use joedocs::store::{GlobalRole, Role};
    let initial = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(configure, move |store| {
        fixture(store)?;
        store.create_key("ci", &[], &joedocs::auth::OsRandom)?;
        store.add_comment(
            &joedocs::store::Actor::new("laptop-key", "claude-code").with_key("key-1"),
            &joedocs::store::NewComment {
                document_id: "JD-3",
                content: "A first comment.",
                reply_to: None,
            },
        )?;
        let roles = [
            ("rita", GlobalRole::Reader, None),
            ("carl", GlobalRole::Reader, Some(Role::CommentOnly)),
            ("will", GlobalRole::Writer, None),
            ("pam", GlobalRole::Reader, Some(Role::Admin)),
            ("gina", GlobalRole::Admin, None),
        ];
        for (name, global, on_joedocs) in roles {
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            store.create_user_as(name, global, &hash, &joedocs::auth::OsRandom)?;
            if on_joedocs.is_some() {
                store.set_project_role("test", "joedocs", name, on_joedocs)?;
            }
            if let Ok(mut slot) = keep.lock() {
                slot.push(password.expose_secret().to_owned());
            }
        }
        Ok(())
    })
    .await?;
    let passwords = initial.lock().map(|p| p.clone()).unwrap_or_default();
    let mut people = Vec::new();
    for ((name, _), password) in ROLE_PEOPLE.iter().zip(&passwords) {
        let (cookie, csrf, _) = signed_in_as(&server, name, password).await?;
        people.push((cookie, csrf));
    }
    Ok((server, people))
}

/// Whether `reply` is the refusal for a role (JD-148 D-08).
fn refused_for_role(reply: &Reply) -> bool {
    reply.status == 403 && reply.body.contains("This needs ")
}

/// An action of the web interface: the level its role needs (the index
/// in `ROLE_PEOPLE` order: 1 reader, 2 `comment_only`, 3 writer, 4 the
/// project's admin, 5 a global admin), its method, path and form fields,
/// and the status it answers when allowed. The actions run in this order,
/// each person's on a server of their own, so the fields are valid for the
/// state the earlier actions leave (JD-148 AMD01-REQ-07).
type RoleAction = (
    u8,
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    u16,
);

/// A field value the role test replaces with the digest the project's key
/// fix preview shows at that moment, as a person's confirmation sends it.
const FIX_DIGEST: &str = "<the preview's digest>";

/// Every action the role test tries.
const ROLE_ACTIONS: &[RoleAction] = &[
    (1, "GET", "/admin/documents/JD-1", &[], 200),
    (1, "GET", "/admin/documents/JD-1/history", &[], 200),
    (1, "GET", "/admin/documents/JD-3/comments", &[], 200),
    (1, "GET", "/admin/documents/JD-3/approvals", &[], 200),
    // Allowed, and refused as JD-3 has no approval 1: whoever approved
    // may withdraw, whatever their role is now.
    (
        1,
        "GET",
        "/admin/documents/JD-3/approvals/1/withdraw",
        &[],
        404,
    ),
    (
        1,
        "POST",
        "/admin/documents/JD-3/approvals/1/withdraw",
        &[("reason", "x"), ("code", "000000")],
        404,
    ),
    (1, "GET", "/admin/projects/joedocs", &[], 200),
    (1, "GET", "/admin/skills", &[], 200),
    (1, "GET", "/admin/skills/joedocs-planner", &[], 200),
    (
        1,
        "POST",
        "/admin/documents/JD-1/star",
        &[("starred", "1")],
        303,
    ),
    (2, "GET", "/admin/documents/JD-3/comments/new", &[], 200),
    (
        2,
        "POST",
        "/admin/documents/JD-3/comments",
        &[("content", "Hi.")],
        303,
    ),
    (2, "GET", "/admin/documents/JD-3/answers", &[], 200),
    (
        2,
        "POST",
        "/admin/documents/JD-3/answers",
        &[("revision", "1"), ("base", "0"), ("answers", "[]")],
        200,
    ),
    // Allowed, and refused as JD-3 asks nothing and comment 1 answers
    // nothing.
    (
        2,
        "POST",
        "/admin/documents/JD-3/answers/submit",
        &[("revision", "1"), ("state", "x")],
        409,
    ),
    (
        2,
        "POST",
        "/admin/documents/JD-3/answers/feedback",
        &[("revision", "1"), ("state", "x")],
        409,
    ),
    (
        2,
        "POST",
        "/admin/documents/JD-3/answers/1/revoke",
        &[],
        400,
    ),
    (3, "GET", "/admin/documents/new", &[], 200),
    (3, "GET", "/admin/documents/JD-2/edit", &[], 200),
    (
        3,
        "GET",
        "/admin/documents/JD-3/resolve-attention",
        &[],
        200,
    ),
    // Allowed, and refused by the flag, which JD-3 has not.
    (
        3,
        "POST",
        "/admin/documents/JD-3/resolve-attention",
        &[("attention", "Which?"), ("content", "Yes.")],
        409,
    ),
    (3, "GET", "/admin/documents/JD-3/approvals/new", &[], 200),
    // Allowed, and refused as JD-3 asks for no approval.
    (
        3,
        "POST",
        "/admin/documents/JD-3/approvals/feedback",
        &[("request", "Agreed?"), ("content", "Yes.")],
        409,
    ),
    (
        3,
        "POST",
        "/admin/documents/JD-2/status",
        &[
            ("status", "done"),
            ("reason", "Shipped."),
            ("revision", "1"),
        ],
        303,
    ),
    (
        3,
        "POST",
        "/admin/documents/JD-1/revert",
        &[("version", "1"), ("revision", "2"), ("reason", "Back.")],
        303,
    ),
    (3, "POST", "/admin/archive/JD-4/restore", &[], 303),
    (3, "GET", "/admin/documents/JD-3/files/new", &[], 200),
    (
        3,
        "POST",
        "/admin/documents/upload",
        &[("chosen_name", "a.md"), ("upload", "Text.")],
        200,
    ),
    (
        3,
        "POST",
        "/admin/documents/JD-3/files/upload",
        &[("chosen_name", "a.md"), ("upload", "Text.")],
        200,
    ),
    (
        3,
        "POST",
        "/admin/documents/JD-3/files",
        &[("path", "items/two"), ("content", "Two.")],
        303,
    ),
    (
        3,
        "POST",
        "/admin/documents",
        &[
            ("project", "joedocs"),
            ("type", "briefs"),
            ("title", "Made"),
            ("status", "draft"),
            ("tags", "web, editor"),
            ("content", "x"),
        ],
        303,
    ),
    (
        3,
        "POST",
        "/admin/documents/JD-2/archive",
        &[("reason", "done")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/documents/JD-3/approvals",
        &[
            ("request", "Agreed?"),
            ("revision", "1"),
            ("code", "000000"),
        ],
        409,
    ),
    (
        4,
        "POST",
        "/admin/documents/JD-3/comments/1/remove",
        &[("reason", "x")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/documents/JD-3/comments/1/restore",
        &[],
        303,
    ),
    (4, "POST", "/admin/documents/JD-1/convert", &[], 303),
    (
        4,
        "POST",
        "/admin/documents/JD-3/move-file",
        &[("file", "items/one"), ("to", "JD-1"), ("as", "")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/documents/JD-3/restore-file",
        &[("file", "items/one"), ("version", "2")],
        303,
    ),
    (
        4,
        "GET",
        "/admin/projects/joedocs/edit?file=about",
        &[],
        200,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/files",
        &[
            ("file", "about"),
            ("revision", "0"),
            ("content", "About.\n"),
        ],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/title",
        &[("title", "JoeDocs")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/fields",
        &[("git_origin", "https://example.com/joedocs.git")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/agents-reviewed",
        &[("revision", "1")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/front-matter",
        &[("content", "version = 1\n"), ("expected_revision", "2")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/front-matter/rename",
        &[("old", "steps_count"), ("new", "x_steps")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/front-matter/fix",
        &[("digest", FIX_DIGEST)],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/keys",
        &[("key", "ci"), ("permission", "read")],
        303,
    ),
    (
        4,
        "POST",
        "/admin/projects/joedocs/keys/remove",
        &[("key", "ci")],
        303,
    ),
    (
        5,
        "POST",
        "/admin/keys/ci/grant",
        &[("project", "notes"), ("permission", "read")],
        303,
    ),
    (
        5,
        "POST",
        "/admin/keys/ci/ungrant",
        &[("project", "notes")],
        303,
    ),
    (5, "GET", "/admin/users", &[], 200),
    (5, "POST", "/admin/users", &[("name", "zed")], 200),
    (5, "POST", "/admin/users/rita/disable", &[], 303),
    (5, "POST", "/admin/users/carl/reset-password", &[], 200),
    (5, "GET", "/admin/keys", &[], 200),
    (5, "GET", "/admin/keys/ci", &[], 200),
    (5, "POST", "/admin/keys", &[("name", "made")], 200),
    (5, "POST", "/admin/keys/ci/rename", &[("name", "ci2")], 303),
    (5, "GET", "/admin/audit", &[], 200),
    (5, "GET", "/admin/maintenance", &[], 200),
    (5, "POST", "/admin/maintenance/check", &[], 200),
    (5, "POST", "/admin/maintenance/backup", &[], 200),
    (5, "GET", "/admin/front-matter", &[], 200),
    (
        5,
        "POST",
        "/admin/front-matter",
        &[("content", "version = 1\n"), ("expected_revision", "0")],
        303,
    ),
    (
        5,
        "POST",
        "/admin/projects",
        &[("name", "added"), ("key", "AD")],
        303,
    ),
    (
        5,
        "POST",
        "/admin/projects/joedocs/fields",
        &[("owner", "gina")],
        303,
    ),
];

/// `fields` with [`FIX_DIGEST`] replaced by the digest the key fix preview
/// shows `cookie` now (none for someone who may not see it).
async fn role_action_fields(
    server: &Server,
    cookie: &str,
    fields: &[(&'static str, &'static str)],
) -> TestResult<Vec<(&'static str, String)>> {
    let mut sent = Vec::new();
    for (key, value) in fields {
        let value = if *value == FIX_DIGEST {
            let preview = server
                .get("/admin/projects/joedocs?fix=keys", Some(cookie))
                .await?;
            preview.field("digest").unwrap_or_default()
        } else {
            (*value).to_owned()
        };
        sent.push((*key, value));
    }
    Ok(sent)
}

#[tokio::test]
async fn each_action_is_allowed_to_the_roles_that_have_it_and_refused_to_the_rest() -> TestResult<()>
{
    // Each person on a server of their own, so an allowed action finds the
    // state its fields were written for, and must answer exactly its
    // status: a 404, another 403 or a 500 fails (JD-148 AMD01-REQ-07).
    // The status workflow is on, so Change status has something to do (and
    // a note may start as approved, as the fixture's second one does).
    for (index, (name, level)) in ROLE_PEOPLE.iter().enumerate() {
        let (server, people) = start_roles_configured(|c| {
            c.status_workflow.enabled = true;
            c.status_workflow.initial = vec!["draft".to_owned(), "approved".to_owned()];
        })
        .await?;
        let (cookie, csrf) = &people[index];
        for (needed, method, path, fields, status) in ROLE_ACTIONS {
            let reply = if *method == "GET" {
                server.get(path, Some(cookie)).await?
            } else {
                let fields = role_action_fields(&server, cookie, fields).await?;
                let fields: Vec<(&str, &str)> =
                    fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
                server.post_form(path, cookie, Some(csrf), &fields).await?
            };
            if level >= needed {
                assert_eq!(
                    reply.status, *status,
                    "{name} {method} {path}: {}",
                    reply.body
                );
            } else {
                assert!(
                    refused_for_role(&reply),
                    "{name} {method} {path}: {} {}",
                    reply.status,
                    reply.body
                );
                let (_, _, outcome) = server.audit()?.pop().ok_or("no audit row")?;
                assert_eq!(outcome, "role_required", "{name} {method} {path}");
            }
        }
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn each_role_sees_only_the_controls_it_may_use() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let page = |who: usize, path: &'static str| {
        let cookie = people[who].0.clone();
        let server = &server;
        async move {
            let reply = server.get(path, Some(&cookie)).await?;
            assert_eq!(reply.status, 200, "{path}: {}", reply.body);
            TestResult::Ok(reply.body)
        }
    };
    let (rita, carl, will, pam, gina) = (0, 1, 2, 3, 4);
    // A reader: no write control anywhere.
    for (path, controls) in [
        (
            "/admin/documents/JD-2",
            &[
                "Edit</a>",
                "Change status",
                "Archive document",
                "Convert to multi-file",
            ][..],
        ),
        (
            "/admin/documents/JD-1?version=1",
            &["Revert to this revision"][..],
        ),
        ("/admin/documents/JD-3", &["Add new comment"][..]),
        (
            "/admin/documents/JD-3/comments",
            &["New Comment", ">Reply<", ">Remove<"][..],
        ),
        (
            "/admin/documents/JD-3/history?file=items%2Fone",
            &[">Restore<"][..],
        ),
        ("/admin/archive", &[">Restore<"][..]),
        ("/admin/documents", &["New document"][..]),
        (
            "/admin/projects/joedocs",
            &[
                "Edit AGENTS.md",
                "Change title",
                "keys-heading",
                "New document",
            ][..],
        ),
    ] {
        let body = page(rita, path).await?;
        for control in controls {
            assert!(!body.contains(control), "reader, {path}: {control}");
        }
    }
    // comment_only: the comment controls only.
    let body = page(carl, "/admin/documents/JD-3").await?;
    assert!(body.contains("Add new comment"));
    for control in ["Change status", "Archive document"] {
        assert!(!body.contains(control), "comment_only: {control}");
    }
    let body = page(carl, "/admin/documents/JD-3/comments").await?;
    assert!(
        body.contains(">New Comment</a>") && body.contains(">Reply<") && !body.contains(">Remove<"),
        "{body}"
    );
    // A writer: the document controls, no project controls.
    let body = page(will, "/admin/documents/JD-2").await?;
    for control in ["Edit</a>", "Archive document"] {
        assert!(body.contains(control), "writer: {control}");
    }
    assert!(!body.contains("Convert to multi-file"), "writer: convert");
    assert!(page(will, "/admin/archive").await?.contains(">Restore<"));
    let body = page(will, "/admin/projects/joedocs").await?;
    assert!(body.contains("New document"), "writer: new document");
    for control in ["Edit AGENTS.md", "Change title", "keys-heading", "pf-owner"] {
        assert!(!body.contains(control), "writer, project page: {control}");
    }
    // The project's admin: its controls and Keys section, not the owner or
    // the server's.
    let body = page(pam, "/admin/projects/joedocs").await?;
    for control in ["Edit AGENTS.md", "Change title", "keys-heading", "pk-key"] {
        assert!(body.contains(control), "project admin: {control}");
    }
    assert!(!body.contains("id=\"pf-owner\""), "project admin: owner");
    assert!(body.contains("A global admin changes it"));
    assert!(!page(pam, "/admin/projects").await?.contains("Add project"));
    let body = page(pam, "/admin/documents/JD-3/comments").await?;
    assert!(body.contains(">Remove<"), "{body}");
    assert_eq!(html_problems(&body), Vec::<String>::new());
    // A global admin: everything, the owner included.
    let body = page(gina, "/admin/projects/joedocs").await?;
    assert!(body.contains("id=\"pf-owner\"") && body.contains("Manage API keys"));
    assert!(page(gina, "/admin/projects").await?.contains("Add project"));
    server.stop().await
}

#[tokio::test]
async fn a_project_admin_grants_keys_on_their_project_only() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, csrf) = &people[3];
    let granted = server
        .post_form(
            "/admin/projects/joedocs/keys",
            pam,
            Some(csrf),
            &[("key", "ci"), ("permission", "write")],
        )
        .await?;
    assert_eq!(granted.status, 303, "{}", granted.body);
    let to = granted.header("location").ok_or("no location")?.to_owned();
    assert_eq!(to, "/admin/projects/joedocs?granted_key=ci");
    let page = server.get(&to, Some(pam)).await?;
    assert!(page.body.contains("Granted API key ci on project joedocs."));
    assert!(
        page.body
            .contains("data-grant=\"ci\"><td>ci</td><td>write</td>"),
        "{}",
        page.body
    );
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let (tool, _, outcome) = server.audit()?.into_iter().rev().nth(1).ok_or("no row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:keys.grant", "ok")
    );
    // Another project, or a key's own page: refused.
    for (path, fields) in [
        (
            "/admin/projects/notes/keys",
            vec![("key", "ci"), ("permission", "read")],
        ),
        ("/admin/projects/notes/keys/remove", vec![("key", "ci")]),
        (
            "/admin/keys/ci/grant",
            vec![("project", "joedocs"), ("permission", "read")],
        ),
    ] {
        let refused = server.post_form(path, pam, Some(csrf), &fields).await?;
        assert!(refused_for_role(&refused), "{path}: {}", refused.body);
    }
    assert_eq!(server.get("/admin/keys/ci", Some(pam)).await?.status, 403);
    // Removing the grant.
    let removed = server
        .post_form(
            "/admin/projects/joedocs/keys/remove",
            pam,
            Some(csrf),
            &[("key", "ci")],
        )
        .await?;
    assert_eq!(removed.status, 303, "{}", removed.body);
    let page = server
        .get("/admin/projects/joedocs?ungranted_key=ci", Some(pam))
        .await?;
    assert!(page.body.contains("No API key is granted this project."));
    // A writer has no Keys section to post from.
    let (will, will_csrf) = &people[2];
    let refused = server
        .post_form(
            "/admin/projects/joedocs/keys",
            will,
            Some(will_csrf),
            &[("key", "ci"), ("permission", "read")],
        )
        .await?;
    assert!(refused_for_role(&refused), "{}", refused.body);
    server.stop().await
}

// --- JD-148 STEP-05: setting roles ------------------------------------------

#[tokio::test]
async fn a_global_admin_sets_a_global_role_but_never_loses_the_last_admin() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    let page = server.get("/admin/users", Some(gina)).await?;
    assert!(
        page.body.contains("<th scope=\"col\" data-sort>Role</th>"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("id=\"u-role\""),
        "the create form asks for the role"
    );
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    // The role form is on the User page (JD-148 AMD01-D-06).
    let page = server.get("/admin/users/will", Some(gina)).await?;
    assert!(page.body.contains("id=\"role-will\""), "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let set = server
        .post_form(
            "/admin/users/will/role",
            gina,
            Some(csrf),
            &[("role", "reader")],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    let to = set.header("location").ok_or("no location")?.to_owned();
    let page = server.get(&to, Some(gina)).await?;
    assert!(
        page.body.contains("Set the global role of will to reader."),
        "{}",
        page.body
    );
    let (tool, _, outcome) = server.audit()?.into_iter().rev().nth(1).ok_or("no row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:users.role", "ok")
    );
    // Will is a reader now: the new document page needs a writer.
    let (will, _) = &people[2];
    assert!(refused_for_role(
        &server.get("/admin/documents/new", Some(will)).await?
    ));
    // The last active global admin keeps the role: she cannot change her
    // own (JD-148 AMD02-D-03), and no one else is a global admin.
    let refused = server
        .post_form(
            "/admin/users/gina/role",
            gina,
            Some(csrf),
            &[("role", "writer")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("you cannot change your own global role; another admin must do it"),
        "{}",
        refused.body
    );
    // Only a global admin sets one.
    let (pam, pam_csrf) = &people[3];
    let refused = server
        .post_form(
            "/admin/users/rita/role",
            pam,
            Some(pam_csrf),
            &[("role", "writer")],
        )
        .await?;
    assert!(refused_for_role(&refused), "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn a_user_created_on_the_web_gets_the_role_chosen() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    let created = server
        .post_form(
            "/admin/users",
            gina,
            Some(csrf),
            &[("name", "nina"), ("role", "writer")],
        )
        .await?;
    assert_eq!(created.status, 200, "{}", created.body);
    let page = server.get("/admin/users", Some(gina)).await?;
    let row = page
        .body
        .split("data-user=\"nina\"")
        .nth(1)
        .and_then(|rest| rest.split("</tr>").next())
        .ok_or("no row for nina")?;
    assert!(
        row.contains("<td data-sort-value=\"writer\">writer</td>"),
        "{row}"
    );
    // With no role sent, the web makes a reader (D-02).
    let created = server
        .post_form("/admin/users", gina, Some(csrf), &[("name", "rory")])
        .await?;
    assert_eq!(created.status, 200, "{}", created.body);
    let page = server.get("/admin/users", Some(gina)).await?;
    let row = page
        .body
        .split("data-user=\"rory\"")
        .nth(1)
        .and_then(|rest| rest.split("</tr>").next())
        .ok_or("no row for rory")?;
    assert!(
        row.contains("<td data-sort-value=\"reader\">reader</td>"),
        "{row}"
    );
    server.stop().await
}

#[tokio::test]
async fn a_project_admin_sets_and_clears_project_roles() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, csrf) = &people[3];
    let page = server.get("/admin/projects/joedocs", Some(pam)).await?;
    assert!(page.body.contains("id=\"roles-heading\""), "{}", page.body);
    assert!(
        page.body.contains("data-role-user=\"rita\""),
        "{}",
        page.body
    );
    assert!(
        !page.body.contains("data-role-user=\"gina\""),
        "a global admin is not listed"
    );
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let set = server
        .post_form(
            "/admin/projects/joedocs/roles",
            pam,
            Some(csrf),
            &[("user", "rita"), ("role", "writer")],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    let to = set.header("location").ok_or("no location")?.to_owned();
    let page = server.get(&to, Some(pam)).await?;
    assert!(
        page.body
            .contains("Set the role of rita on joedocs to writer."),
        "{}",
        page.body
    );
    let (tool, _, outcome) = server.audit()?.into_iter().rev().nth(1).ok_or("no row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:projects.role", "ok")
    );
    let (rita, _) = &people[0];
    assert_eq!(
        server
            .get("/admin/documents/JD-2/edit", Some(rita))
            .await?
            .status,
        200
    );
    // Cleared: back to the global role.
    let cleared = server
        .post_form(
            "/admin/projects/joedocs/roles",
            pam,
            Some(csrf),
            &[("user", "rita"), ("role", "")],
        )
        .await?;
    assert_eq!(cleared.status, 303, "{}", cleared.body);
    let to = cleared.header("location").ok_or("no location")?.to_owned();
    let page = server.get(&to, Some(pam)).await?;
    assert!(
        page.body
            .contains("Cleared the role of rita on joedocs: their global role applies."),
        "{}",
        page.body
    );
    assert!(refused_for_role(
        &server.get("/admin/documents/JD-2/edit", Some(rita)).await?
    ));
    // A global admin has no project role; a writer cannot set one.
    let refused = server
        .post_form(
            "/admin/projects/joedocs/roles",
            pam,
            Some(csrf),
            &[("user", "gina"), ("role", "reader")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let (will, will_csrf) = &people[2];
    let refused = server
        .post_form(
            "/admin/projects/joedocs/roles",
            will,
            Some(will_csrf),
            &[("user", "rita"), ("role", "writer")],
        )
        .await?;
    assert!(refused_for_role(&refused), "{}", refused.body);
    assert!(
        !server
            .get("/admin/projects/joedocs", Some(will))
            .await?
            .body
            .contains("roles-heading")
    );
    server.stop().await
}

#[tokio::test]
async fn a_projects_owner_stays_one_of_its_admins() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    // Rita is a reader on joedocs: she cannot own it.
    let refused = server
        .post_form(
            "/admin/projects/joedocs/fields",
            gina,
            Some(csrf),
            &[("owner", "rita")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("admin"), "{}", refused.body);
    // Pam, its admin, can; then her role there cannot drop below admin.
    let owned = server
        .post_form(
            "/admin/projects/joedocs/fields",
            gina,
            Some(csrf),
            &[("owner", "pam")],
        )
        .await?;
    assert_eq!(owned.status, 303, "{}", owned.body);
    let refused = server
        .post_form(
            "/admin/projects/joedocs/roles",
            gina,
            Some(csrf),
            &[("user", "pam"), ("role", "writer")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("owner"), "{}", refused.body);
    server.stop().await
}

// --- JD-148 amendment 01 ----------------------------------------------------

#[tokio::test]
async fn automatic_refreshes_and_stream_openings_leave_the_idle_deadline_where_it_was()
-> TestResult<()> {
    let server = start_full(|_| {}, stream_fixture).await?;
    let same_site = "Sec-Fetch-Site: same-origin\r\n";
    // Used at T; the idle limit is 24 hours by default.
    let cookie = server.login().await?;
    let auto = format!("Cookie: {cookie}\r\nX-JoeDocs-Refresh: auto\r\n");
    for _ in 0..2 {
        // T+10h, then T+20h.
        server.clock.advance(10 * 3600);
        let refetch = server
            .send("GET", "/admin/board?fragment=1", &auto, "")
            .await?;
        assert_eq!(refetch.status, 200, "{}", refetch.body);
        let reload = server
            .send("GET", "/admin/documents/AL-7", &auto, "")
            .await?;
        assert_eq!(reload.status, 200, "{}", reload.body);
        let board = server.open_stream("", &cookie, same_site).await?;
        assert_eq!(board.status, 200, "{}", board.head);
        let document = server
            .open_stream_at(
                "/admin/documents/AL-7/stream?revision=1",
                &cookie,
                same_site,
            )
            .await?;
        assert_eq!(document.status, 200, "{}", document.head);
        drop((board, document));
    }
    // T+24h+1m: none of them was the session's use.
    server.clock.advance(4 * 3600 + 60);
    let ended = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(ended.status, 303, "{}", ended.body);
    // A person's own refetch, without the header, moves the deadline.
    let cookie = server.login().await?;
    server.clock.advance(20 * 3600);
    let manual = server.get("/admin/board?fragment=1", Some(&cookie)).await?;
    assert_eq!(manual.status, 200, "{}", manual.body);
    server.clock.advance(4 * 3600 + 60);
    let kept = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(kept.status, 200, "{}", kept.body);
    // An automatic request is still refused once the idle limit passes.
    server.clock.advance(25 * 3600);
    let auto = format!("Cookie: {cookie}\r\nX-JoeDocs-Refresh: auto\r\n");
    let late = server
        .send("GET", "/admin/board?fragment=1", &auto, "")
        .await?;
    assert_eq!(late.status, 303, "{}", late.body);
    server.stop().await
}

/// Sets `alice`'s project role on `project` in the test server's
/// database, or clears it: what an admin's change would leave there.
fn set_alice_role_in_db(server: &Server, project: &str, role: Option<&str>) -> TestResult<()> {
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let user: String = conn.query_row("SELECT id FROM users WHERE name = 'alice'", [], |r| {
        r.get(0)
    })?;
    let project: i64 =
        conn.query_row("SELECT id FROM projects WHERE name = ?1", [project], |r| {
            r.get(0)
        })?;
    conn.execute(
        "DELETE FROM project_roles WHERE user_id = ?1 AND project_id = ?2",
        rusqlite::params![user, project],
    )?;
    if let Some(role) = role {
        conn.execute(
            "INSERT INTO project_roles (user_id, project_id, role, set_at, set_by) VALUES (?1, ?2, ?3, '2026-12-19T00:00:00Z', 'test')",
            rusqlite::params![user, project, role],
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn the_link_map_leaves_out_a_hidden_document_both_ways() -> TestResult<()> {
    let (server, alice) = start_hidden_with(|store| {
        let actor = joedocs::store::Actor::new("laptop-key", "claude-code");
        let linking = store.create(
            &actor,
            joedocs::store::NewDocument {
                project: "hideaway".into(),
                title: "Zebra links".into(),
                content: "See JD-5.\n".into(),
                ..joedocs::store::NewDocument::default()
            },
        )?;
        assert_eq!(linking.id, "HW-3");
        Ok(())
    })
    .await?;
    let admin = server.login().await?;
    let full = server.get("/admin/documents/JD-5", Some(&admin)).await?;
    let map = link_map_section(&full.body);
    for id in ["HW-1", "HW-3"] {
        assert!(map.contains(id), "{id} in the global admin's map: {map}");
    }
    let page = server.get("/admin/documents/JD-5", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let map = link_map_section(&page.body);
    assert!(!map.contains("HW-"), "{map}");
    assert!(!map.contains("outside your project set"), "{map}");
    server.stop().await
}

#[tokio::test]
async fn a_document_stream_ends_once_its_project_is_hidden() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    let admin = server.login().await?;
    let csrf = server.csrf(&admin).await?;
    let same_site = "Sec-Fetch-Site: same-origin\r\n";
    let wait = std::time::Duration::from_millis(1500);
    // An edit after the role change: no revision, the stream ends.
    let mut stream = server
        .open_stream_at("/admin/documents/JD-5/stream?revision=1", &alice, same_site)
        .await?;
    assert_eq!(stream.status, 200, "{}", stream.head);
    assert!(stream.wait_for("retry: 2000", wait).await?);
    set_alice_role_in_db(&server, "joedocs", Some("no_access"))?;
    let converted = server
        .post_form("/admin/documents/JD-5/convert", &admin, Some(&csrf), &[])
        .await?;
    assert!(converted.status < 400, "{}", converted.body);
    assert!(
        stream.wait_for("event: gone", wait).await?,
        "{}",
        stream.seen
    );
    assert!(!stream.seen.contains("event: revision"), "{}", stream.seen);
    assert!(stream.ends_within(wait).await?);
    // An archive after the role change ends it the same way.
    set_alice_role_in_db(&server, "joedocs", None)?;
    let mut stream = server
        .open_stream_at("/admin/documents/JD-5/stream?revision=2", &alice, same_site)
        .await?;
    assert_eq!(stream.status, 200, "{}", stream.head);
    assert!(stream.wait_for("retry: 2000", wait).await?);
    set_alice_role_in_db(&server, "joedocs", Some("no_access"))?;
    let archived = server
        .post_form(
            "/admin/documents/JD-5/archive",
            &admin,
            Some(&csrf),
            &[("reason", "done")],
        )
        .await?;
    assert!(archived.status < 400, "{}", archived.body);
    assert!(
        stream.wait_for("event: gone", wait).await?,
        "{}",
        stream.seen
    );
    assert!(!stream.seen.contains("event: revision"), "{}", stream.seen);
    server.stop().await
}

/// `HW-3` in the hidden project, a multi-file document with the file
/// `items/first`, for files to join, and `HW-4`, archived with one.
fn joinable_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument, NewFile};
    let actor = Actor::new("laptop-key", "claude-code");
    for (id, title) in [("HW-3", "Zebra items"), ("HW-4", "Zebra old items")] {
        let made = store.create(
            &actor,
            NewDocument {
                project: "hideaway".into(),
                title: title.into(),
                content: "Items.\n".into(),
                multifile: true,
                ..NewDocument::default()
            },
        )?;
        assert_eq!(made.id, id);
        store.create_file(
            &actor,
            &NewFile {
                document_id: made.id,
                file: "items/first".into(),
                content: "Taken.\n".into(),
                ..NewFile::default()
            },
        )?;
    }
    store.archive(&actor, "HW-4", "obsolete")?;
    Ok(())
}

/// The revision `id` is at, read from the database.
fn revision_in_db(server: &Server, id: &str) -> TestResult<u64> {
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    Ok(
        conn.query_row("SELECT revision FROM documents WHERE id = ?1", [id], |r| {
            r.get(0)
        })?,
    )
}

#[tokio::test]
async fn a_file_joins_only_a_document_its_mover_may_write_to() -> TestResult<()> {
    let (server, alice) = start_hidden_with(joinable_fixture).await?;
    set_alice_role_in_db(&server, "joedocs", Some("admin"))?;
    let csrf = server.csrf(&alice).await?;
    let path = "/admin/documents/JD-3/move-file";
    let fields = [("file", "items/one"), ("to", "HW-3"), ("as", "moved")];
    let before = revision_in_db(&server, "JD-3")?;
    for role in ["reader", "comment_only"] {
        set_alice_role_in_db(&server, "hideaway", Some(role))?;
        let refused = server.post_form(path, &alice, Some(&csrf), &fields).await?;
        assert_eq!(refused.status, 403, "{role}: {}", refused.body);
        assert!(
            refused
                .body
                .contains("This needs the writer role or above on project hideaway."),
            "{role}: {}",
            refused.body
        );
        let (action, _, outcome) = server.audit()?.pop().ok_or("no audit row")?;
        assert_eq!(
            (action.as_str(), outcome.as_str()),
            ("admin:document.move_file", "role_required")
        );
        assert_eq!(revision_in_db(&server, "JD-3")?, before, "{role}");
        assert_eq!(revision_in_db(&server, "HW-3")?, 2, "{role}");
    }
    // A writer there adds files, so a file may join; its admin role on
    // the project it leaves is as before.
    set_alice_role_in_db(&server, "hideaway", Some("writer"))?;
    let moved = server.post_form(path, &alice, Some(&csrf), &fields).await?;
    assert_eq!(moved.status, 303, "{}", moved.body);
    assert_eq!(revision_in_db(&server, "HW-3")?, 3);
    let back = server
        .post_form(
            "/admin/documents/HW-3/move-file",
            &alice,
            Some(&csrf),
            &[("file", "moved"), ("to", "JD-3")],
        )
        .await?;
    assert!(refused_for_role(&back), "{}", back.body);
    server.stop().await
}

#[tokio::test]
async fn a_move_answers_for_a_hidden_document_as_for_a_missing_one() -> TestResult<()> {
    let (server, alice) = start_hidden_with(joinable_fixture).await?;
    set_alice_role_in_db(&server, "joedocs", Some("admin"))?;
    let csrf = server.csrf(&alice).await?;
    // A source that could move, and every kind of request that is wrong
    // for another reason too: whichever is said first, it is the same.
    for (source, file, new, links) in [
        ("JD-3", "items/one", "moved", ""),
        ("JD-3", "items/one", "moved", "1"),
        ("JD-3", "items/one", "", ""),
        ("JD-3", "items/one", "items/first", ""),
        ("JD-3", "items/one", "../out", ""),
        ("JD-3", "items/none", "moved", ""),
        ("JD-3", "Backlog", "moved", ""),
        ("JD-1", "items/one", "moved", ""),
    ] {
        let mut replies = Vec::new();
        // Missing; then live, archived, and each without files.
        for to in ["HW-99", "HW-3", "HW-4", "HW-1", "HW-2"] {
            let reply = server
                .post_form(
                    &format!("/admin/documents/{source}/move-file"),
                    &alice,
                    Some(&csrf),
                    &[
                        ("file", file),
                        ("to", to),
                        ("as", new),
                        ("rewrite_links", links),
                    ],
                )
                .await?;
            let (_, _, outcome) = server.audit()?.pop().ok_or("no audit row")?;
            replies.push((to, reply.status, outcome, reply.body.replace(to, "ID")));
        }
        let (_, status, outcome, body) = replies.remove(0);
        assert!(matches!(status, 400 | 404), "{source} {file}: {body}");
        for (to, hidden, said, text) in replies {
            let case = format!("{source} {file} as '{new}' to {to}");
            assert_eq!((hidden, &said), (status, &outcome), "{case}: {text}");
            assert_eq!(text, body, "{case}");
        }
    }
    assert_eq!(revision_in_db(&server, "HW-3")?, 2);
    server.stop().await
}

#[tokio::test]
async fn the_preview_answers_for_a_hidden_document_as_for_a_missing_one() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    let csrf = server.csrf(&alice).await?;
    let mut replies = Vec::new();
    for id in ["HW-1", "HW-2", "JD-999"] {
        let reply = server
            .post_form(
                "/admin/preview",
                &alice,
                Some(&csrf),
                &[("project", "joedocs"), ("document", id), ("content", "x")],
            )
            .await?;
        replies.push((id, reply.status, reply.body.replace(id, "ID")));
    }
    assert_eq!(replies[0].1, 404, "{}", replies[0].2);
    for (id, status, body) in &replies[1..] {
        assert_eq!(*status, replies[0].1, "{id}: {body}");
        assert_eq!(*body, replies[0].2, "{id}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_project_set_refuses_a_hidden_project_as_an_unknown_one() -> TestResult<()> {
    let (server, alice) = start_hidden().await?;
    let csrf = server.csrf(&alice).await?;
    let made = server
        .post_form(
            "/admin/account/sets",
            &alice,
            Some(&csrf),
            &[("name", "Mine"), ("project", "joedocs")],
        )
        .await?;
    assert_eq!(made.status, 303, "{}", made.body);
    let page = server.get("/admin/account", Some(&alice)).await?;
    let mine = set_ids(&page.body)[0].clone();
    let update = format!("/admin/account/sets/{mine}");
    for path in ["/admin/account/sets", update.as_str()] {
        for (hidden, missing) in [
            (vec!["hideaway"], vec!["nowhere"]),
            (vec!["joedocs", "hideaway"], vec!["joedocs", "nowhere"]),
        ] {
            let send = |projects: &[&'static str]| {
                let mut fields = vec![("name", "Other")];
                fields.extend(projects.iter().map(|p| ("project", *p)));
                fields
            };
            let refused = server
                .post_form(path, &alice, Some(&csrf), &send(&hidden))
                .await?;
            let unknown = server
                .post_form(path, &alice, Some(&csrf), &send(&missing))
                .await?;
            assert_eq!(refused.status, unknown.status, "{path} {hidden:?}");
            assert!(refused.status >= 400, "{path}: {}", refused.body);
            assert_eq!(
                refused.body.replace("hideaway", "NAME"),
                unknown.body.replace("nowhere", "NAME"),
                "{path} {hidden:?}"
            );
        }
    }
    // Nothing was saved.
    let page = server.get("/admin/account", Some(&alice)).await?;
    assert!(!page.body.contains("Other"), "{}", page.body);
    assert_eq!(set_ids(&page.body), [mine]);
    server.stop().await
}

#[tokio::test]
async fn the_web_resets_the_last_active_global_admin_only_once_there_is_another() -> TestResult<()>
{
    let (server, initial) = start_with_user(|_| {}).await?;
    let dir = server.dir.path().to_owned();
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    let made = joedocs_cli(&dir, &["user", "create", "bob", "--role", "reader"])?;
    let bob = made.lines().last().ok_or("no one-time password")?;
    signed_in_as(&server, "bob", bob).await?;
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
            .post_form(
                &format!("/admin/users/alice/{action}"),
                &cookie,
                Some(&csrf),
                &[],
            )
            .await?;
        assert_eq!(refused.status, 400, "{action}: {}", refused.body);
        assert!(refused.body.contains(why), "{action}: {}", refused.body);
    }
    // On the server, the reset is the recovery path, and still works.
    let local = joedocs_cli(&dir, &["user", "reset-totp", "alice"])?;
    assert!(
        local.contains("Cleared the authenticator of alice"),
        "{local}"
    );
    server.stop().await
}

#[tokio::test]
async fn making_a_user_a_global_admin_on_the_web_says_how_many_project_roles_it_cleared()
-> TestResult<()> {
    let (server, initial) = start_with_user(|_| {}).await?;
    let dir = server.dir.path().to_owned();
    let (cookie, csrf, _) = signed_in_user(&server, &initial).await?;
    joedocs_cli(&dir, &["project", "add", "joedocs", "--key", "JD"])?;
    joedocs_cli(&dir, &["user", "create", "bob", "--role", "reader"])?;
    joedocs_cli(&dir, &["project", "role", "joedocs", "bob", "writer"])?;
    let set = server
        .post_form(
            "/admin/users/bob/role",
            &cookie,
            Some(&csrf),
            &[("role", "admin")],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    let back = set.header("location").ok_or("no location")?.to_owned();
    let page = server.get(&back, Some(&cookie)).await?;
    assert!(
        page.body.contains(
            "Set the global role of bob to admin. Cleared their 1 project role: a global admin is an admin of every project."
        ),
        "{}",
        page.body
    );
    server.stop().await
}

#[tokio::test]
async fn the_key_file_hint_names_edit_front_matter_keys_only_to_those_who_have_it() -> TestResult<()>
{
    let (server, people) = start_roles().await?;
    for (who, offered) in [(0, false), (2, false), (3, true), (4, true)] {
        let page = server
            .get("/admin/projects/joedocs", Some(&people[who].0))
            .await?;
        assert_eq!(page.status, 200, "{}", page.body);
        let section = segment(
            &page.body,
            "<section class=\"project-file\" aria-labelledby=\"keys-file-heading\">",
            "</section>",
        );
        assert!(
            section.contains("No project key file: the built-in and server lists apply."),
            "{}: {section}",
            ROLE_PEOPLE[who].0
        );
        assert_eq!(
            section.contains("Edit front matter keys"),
            offered,
            "{}: {section}",
            ROLE_PEOPLE[who].0
        );
    }
    server.stop().await
}

// --- JD-148 AMD01-08: the User page and the Users page filter ---------------

/// Runs `sql` on the test server's database.
fn in_db(server: &Server, sql: &str) -> TestResult<()> {
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    conn.execute_batch(sql)?;
    Ok(())
}

/// The one value `sql` reads from the server's database, as text ("" for
/// NULL).
fn from_db(server: &Server, sql: &str) -> TestResult<String> {
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let value: Option<String> = conn.query_row(sql, [], |r| r.get(0))?;
    Ok(value.unwrap_or_default())
}

/// The table row of `user` on the Users page `body`, or "" when it has none.
fn user_row<'a>(body: &'a str, user: &str) -> &'a str {
    body.split(&format!("<tr data-user=\"{user}\""))
        .nth(1)
        .and_then(|rest| rest.split("</tr>").next())
        .unwrap_or("")
}

#[tokio::test]
async fn the_user_page_shows_a_user_their_projects_and_their_forms() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, _) = &people[4];
    let page = server.get("/admin/users/pam", Some(gina)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    for part in [
        "<h1>",
        ">pam<",
        "id=\"role-pam\"",
        "action=\"/admin/users/pam/role\"",
        "action=\"/admin/users/pam/email\"",
        "id=\"user-email\"",
        "action=\"/admin/users/pam/disable\"",
        "action=\"/admin/users/pam/reset-password\"",
        "action=\"/admin/users/pam/reset-totp\"",
        "<dt>Email validated</dt><dd>-</dd>",
        "<dt>State</dt><dd>active</dd>",
        "<dt>Devices</dt><dd>0</dd>",
        "Last sign-in (UTC)",
        "Created (UTC)",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    // Every project, with pam's role there and where it comes from.
    let joedocs = segment(&page.body, "<tr data-project=\"joedocs\">", "</tr>");
    assert!(
        joedocs.contains("<td>admin</td><td>project role</td>")
            && joedocs.contains("action=\"/admin/users/pam/project-role\""),
        "{joedocs}"
    );
    let notes = segment(&page.body, "<tr data-project=\"notes\">", "</tr>");
    assert!(
        notes.contains("<td>reader</td><td>global role (reader)</td>"),
        "{notes}"
    );
    // A global admin is admin of every project, with no project form.
    let page = server.get("/admin/users/gina", Some(gina)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body
            .contains("A global admin is an admin of every project.")
            && !page.body.contains("/admin/users/gina/project-role"),
        "{}",
        page.body
    );
    let (tool, _, outcome) = server.audit()?.pop().ok_or("no audit row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:users.list", "ok")
    );
    // An unknown name.
    let missing = server.get("/admin/users/nobody", Some(gina)).await?;
    assert_eq!(missing.status, 404, "{}", missing.body);
    // Someone who is not a global admin.
    let (pam, _) = &people[3];
    let refused = server.get("/admin/users/will", Some(pam)).await?;
    assert!(refused_for_role(&refused), "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_session_cannot_open_or_post_to_the_user_page() -> TestResult<()> {
    let server = start().await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/users/alice", Some(&cookie)).await?;
    assert_eq!(page.status, 403, "{}", page.body);
    assert!(page.body.contains("signed-in user"), "{}", page.body);
    for (path, fields) in [
        ("/admin/users/alice/email", vec![("email", "a@example.com")]),
        (
            "/admin/users/alice/project-role",
            vec![("project", "joedocs"), ("role", "reader")],
        ),
    ] {
        let refused = server
            .post_form(path, &cookie, Some(&csrf), &fields)
            .await?;
        assert_eq!(refused.status, 403, "{path}: {}", refused.body);
    }
    let outcomes: Vec<_> = server
        .audit()?
        .into_iter()
        .filter(|(t, _, _)| {
            [
                "admin:users.list",
                "admin:users.email",
                "admin:projects.role",
            ]
            .contains(&t.as_str())
        })
        .map(|(t, _, o)| format!("{t} {o}"))
        .collect();
    assert_eq!(
        outcomes,
        [
            "admin:users.list user_required",
            "admin:users.email user_required",
            "admin:projects.role user_required"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn the_user_page_sets_and_clears_the_email() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    let back = |reply: &Reply| reply.header("location").map(str::to_owned);
    let set = server
        .post_form(
            "/admin/users/will/email",
            gina,
            Some(csrf),
            &[("email", " will@example.com ")],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    let to = back(&set).ok_or("no location")?;
    assert!(to.starts_with("/admin/users/will?"), "{to}");
    let page = server.get(&to, Some(gina)).await?;
    assert!(
        page.body
            .contains("Set the email of will to will@example.com.")
            && page.body.contains("value=\"will@example.com\""),
        "{}",
        page.body
    );
    let (tool, _, outcome) = server.audit()?.into_iter().rev().nth(1).ok_or("no row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:users.email", "ok")
    );
    let bad = server
        .post_form(
            "/admin/users/will/email",
            gina,
            Some(csrf),
            &[("email", "will.example.com")],
        )
        .await?;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(
        bad.body.contains("is not an email address") && bad.body.contains("id=\"user-email\""),
        "{}",
        bad.body
    );
    let cleared = server
        .post_form(
            "/admin/users/will/email",
            gina,
            Some(csrf),
            &[("clear", "1")],
        )
        .await?;
    assert_eq!(cleared.status, 303, "{}", cleared.body);
    let page = server
        .get(&back(&cleared).ok_or("no location")?, Some(gina))
        .await?;
    assert!(
        page.body.contains("Cleared the email of will."),
        "{}",
        page.body
    );
    server.stop().await
}

#[tokio::test]
async fn the_user_page_sets_and_clears_a_project_role() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    let back = |reply: &Reply| reply.header("location").map(str::to_owned);
    let set = server
        .post_form(
            "/admin/users/will/project-role",
            gina,
            Some(csrf),
            &[("project", "joedocs"), ("role", "comment_only")],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    let page = server
        .get(&back(&set).ok_or("no location")?, Some(gina))
        .await?;
    assert!(
        page.body
            .contains("Set the role of will on joedocs to comment_only."),
        "{}",
        page.body
    );
    let row = segment(&page.body, "<tr data-project=\"joedocs\">", "</tr>");
    assert!(
        row.contains("<td>comment_only</td><td>project role</td>"),
        "{row}"
    );
    let (tool, _, outcome) = server.audit()?.into_iter().rev().nth(1).ok_or("no row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:projects.role", "ok")
    );
    let cleared = server
        .post_form(
            "/admin/users/will/project-role",
            gina,
            Some(csrf),
            &[("project", "joedocs"), ("role", "")],
        )
        .await?;
    assert_eq!(cleared.status, 303, "{}", cleared.body);
    let page = server
        .get(&back(&cleared).ok_or("no location")?, Some(gina))
        .await?;
    assert!(
        page.body
            .contains("Cleared the role of will on joedocs: their global role applies."),
        "{}",
        page.body
    );
    // A global admin has no project role to set.
    let refused = server
        .post_form(
            "/admin/users/gina/project-role",
            gina,
            Some(csrf),
            &[("project", "joedocs"), ("role", "reader")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn the_users_actions_and_role_form_return_to_the_user_page() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    for (path, fields, user) in [
        ("/admin/users/will/role", vec![("role", "reader")], "will"),
        ("/admin/users/rita/disable", vec![], "rita"),
        ("/admin/users/rita/enable", vec![], "rita"),
    ] {
        let done = server.post_form(path, gina, Some(csrf), &fields).await?;
        assert_eq!(done.status, 303, "{path}: {}", done.body);
        let to = done.header("location").ok_or("no location")?.to_owned();
        assert!(
            to.starts_with(&format!("/admin/users/{user}?done=")),
            "{to}"
        );
        let page = server.get(&to, Some(gina)).await?;
        assert!(page.body.contains("class=\"notice ok\""), "{}", page.body);
    }
    // A refusal shows the User page with the reason.
    let refused = server
        .post_form(
            "/admin/users/gina/role",
            gina,
            Some(csrf),
            &[("role", "writer")],
        )
        .await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("you cannot change your own global role; another admin must do it")
            && refused.body.contains("id=\"user-role-heading\""),
        "{}",
        refused.body
    );
    // The reset's page leads back to the User page.
    let reset = server
        .post_form("/admin/users/carl/reset-password", gina, Some(csrf), &[])
        .await?;
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert!(
        reset.body.contains("href=\"/admin/users/carl\""),
        "{}",
        reset.body
    );
    server.stop().await
}

#[tokio::test]
async fn the_users_table_links_each_name_and_has_no_actions_or_role_form() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, _) = &people[4];
    let page = server.get("/admin/users", Some(gina)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let row = user_row(&page.body, "will");
    assert!(
        row.contains("<a href=\"/admin/users/will\">will</a>"),
        "{row}"
    );
    assert!(row.contains(">writer<"), "{row}");
    for gone in [
        "id=\"role-will\"",
        "/admin/users/will/disable",
        ">Actions<",
        "Manage</summary>",
    ] {
        assert!(!page.body.contains(gone), "{gone}: {}", page.body);
    }
    assert!(page.body.contains("Create user"), "{}", page.body);
    server.stop().await
}

/// Puts the [`start_roles`] users in every state Hide inactive users
/// tells apart (JD-148 AMD02-D-01): rita disabled, carl's setup expired,
/// will locked, nina waiting for setup, and rory removed.
async fn users_in_every_state(server: &Server, gina: &str, csrf: &str) -> TestResult<()> {
    let disabled = server
        .post_form("/admin/users/rita/disable", gina, Some(csrf), &[])
        .await?;
    assert_eq!(disabled.status, 303, "{}", disabled.body);
    for name in ["nina", "rory"] {
        let created = server
            .post_form(
                "/admin/users",
                gina,
                Some(csrf),
                &[("name", name), ("role", "reader")],
            )
            .await?;
        assert_eq!(created.status, 200, "{}", created.body);
    }
    in_db(
        server,
        "UPDATE users SET must_change_password = 1, initial_password_until = '2000-01-01T00:00:00Z' WHERE name = 'carl';
         INSERT INTO sign_in_throttle (user_id, failures, locked_until, updated_at)
         SELECT id, 5, '2999-01-01T00:00:00Z', '2026-01-01T00:00:00Z' FROM users WHERE name = 'will';
         UPDATE users SET removed_at = '2026-01-01T00:00:00Z' WHERE name = 'rory';",
    )
}

#[tokio::test]
async fn hide_inactive_users_hides_disabled_setup_expired_and_removed_users() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (gina, csrf) = &people[4];
    users_in_every_state(&server, gina, csrf).await?;
    let all = server.get("/admin/users", Some(gina)).await?;
    for user in ["rita", "carl", "will", "nina", "rory", "gina"] {
        assert!(
            !user_row(&all.body, user).is_empty(),
            "{user}: {}",
            all.body
        );
    }
    assert!(
        all.body.contains("name=\"inactive\" value=\"hide\"")
            && all.body.contains("Hide inactive users")
            && !all
                .body
                .contains("name=\"inactive\" value=\"hide\" id=\"uf-inactive\" checked"),
        "{}",
        all.body
    );
    let hidden = server.get("/admin/users?inactive=hide", Some(gina)).await?;
    assert_eq!(hidden.status, 200, "{}", hidden.body);
    assert_eq!(html_problems(&hidden.body), Vec::<String>::new());
    for user in ["rita", "carl", "rory"] {
        assert!(user_row(&hidden.body, user).is_empty(), "{user} shown");
    }
    for user in ["will", "nina", "pam", "gina"] {
        assert!(!user_row(&hidden.body, user).is_empty(), "{user} hidden");
    }
    assert!(
        hidden.body.contains("id=\"uf-inactive\" checked"),
        "{}",
        hidden.body
    );
    // htmx asks for the table alone.
    let part = server
        .send(
            "GET",
            "/admin/users?inactive=hide",
            &format!("Cookie: {gina}\r\nHX-Request: true\r\nHX-Request-Type: partial\r\n"),
            "",
        )
        .await?;
    assert_eq!(part.status, 200, "{}", part.body);
    assert!(
        !part.body.contains("<html") && !user_row(&part.body, "will").is_empty(),
        "{}",
        part.body
    );
    assert!(user_row(&part.body, "rita").is_empty(), "{}", part.body);
    server.stop().await
}

#[tokio::test]
async fn hide_inactive_users_in_the_roles_section_hides_disabled_setup_expired_and_removed_users()
-> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, _) = &people[3];
    let (gina, csrf) = &people[4];
    users_in_every_state(&server, gina, csrf).await?;
    let listed = |body: &str, user: &str| {
        segment(body, "<section class=\"project-roles\"", "</section>")
            .contains(&format!("data-role-user=\"{user}\""))
    };
    let all = server.get("/admin/projects/joedocs", Some(pam)).await?;
    assert_eq!(all.status, 200, "{}", all.body);
    for user in ["rita", "carl", "will", "nina", "pam"] {
        assert!(listed(&all.body, user), "{user}: {}", all.body);
    }
    // A removed user is never listed: no role on any project applies.
    assert!(!listed(&all.body, "rory"), "{}", all.body);
    let hidden = server
        .get("/admin/projects/joedocs?inactive=hide", Some(pam))
        .await?;
    assert_eq!(hidden.status, 200, "{}", hidden.body);
    assert_eq!(html_problems(&hidden.body), Vec::<String>::new());
    for user in ["rita", "carl", "rory"] {
        assert!(!listed(&hidden.body, user), "{user} shown");
    }
    for user in ["will", "nina", "pam"] {
        assert!(listed(&hidden.body, user), "{user} hidden");
    }
    server.stop().await
}

/// The Users page and a project's Roles section show their one switch on
/// one line, `Filter:` and the switch, with no filter bar, panel, chip,
/// count or Clear all (JD-148 AMD02-D-02).
#[tokio::test]
async fn a_single_switch_filter_is_one_line_without_chips_or_clear_all() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, _) = &people[3];
    let (gina, _) = &people[4];
    for (who, path, form, prefix) in [
        (gina, "/admin/users", "users-filters", "uf"),
        (pam, "/admin/projects/joedocs", "roles-filters", "rf"),
    ] {
        for query in ["", "?inactive=hide"] {
            let page = server.get(&format!("{path}{query}"), Some(who)).await?;
            assert_eq!(page.status, 200, "{}", page.body);
            assert_eq!(html_problems(&page.body), Vec::<String>::new());
            let filters = segment(
                &page.body,
                &format!("<form class=\"board-filters\" id=\"{form}\""),
                "</form>",
            );
            for gone in [
                "data-filter-chips",
                "data-filter-clear",
                "data-filter-count",
                "data-filter-bar",
                "data-filter-panel",
                "filters-apply",
                ">Show<",
                "Clear all",
            ] {
                assert!(!filters.contains(gone), "{path}{query} {gone}: {filters}");
            }
            assert_eq!(filters.matches("Filter:").count(), 1, "{filters}");
            let line = segment(filters, "<div class=\"filter-line\"", "</div>");
            assert!(
                line.contains(&format!("id=\"{prefix}-filter-label\">Filter:</span>"))
                    && line.contains(&format!("aria-labelledby=\"{prefix}-filter-label\""))
                    && line.contains(&format!(
                        "name=\"inactive\" value=\"hide\" id=\"{prefix}-inactive\"{}>",
                        if query.is_empty() { "" } else { " checked" }
                    ))
                    && line.contains("Hide inactive users"),
                "{path}{query}: {filters}"
            );
            assert!(filters.contains("data-filter-form"), "{filters}");
        }
    }
    server.stop().await
}

// --- JD-148 AMD01-09: the project's Roles section ---------------------------

#[tokio::test]
async fn the_roles_section_sits_after_agents_md_with_the_users_columns() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, pam_csrf) = &people[3];
    let (gina, csrf) = &people[4];
    let disabled = server
        .post_form("/admin/users/rita/disable", gina, Some(csrf), &[])
        .await?;
    assert_eq!(disabled.status, 303, "{}", disabled.body);
    let page = server.get("/admin/projects/joedocs", Some(pam)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let at = |part: &str| page.body.find(part).ok_or(format!("no {part}"));
    let (agents, roles, keys) = (
        at("id=\"agents-heading\"")?,
        at("id=\"roles-heading\"")?,
        at("id=\"keys-file-heading\"")?,
    );
    assert!(agents < roles && roles < keys, "{agents} {roles} {keys}");
    let cards = segment(&page.body, "<section class=\"cards\"", "</section>");
    assert!(!cards.contains("roles-heading"), "still a card: {cards}");
    let section = segment(&page.body, "<section class=\"project-roles\"", "</section>");
    let headers: Vec<&str> = section
        .split("<th scope=\"col\"")
        .skip(1)
        .filter_map(|cell| cell.split('>').nth(1))
        .map(|text| text.trim_end_matches("</th"))
        .collect();
    assert_eq!(
        headers,
        [
            "User",
            "Role",
            "From",
            "State",
            "Authenticator",
            "Last sign-in (UTC)",
            "Change"
        ],
        "{section}"
    );
    assert!(section.contains("<table data-sortable>"), "{section}");
    // The disabled user is listed with their state; a project admin gets
    // no link to the User page.
    let rita = segment(section, "<tr data-role-user=\"rita\">", "</tr>");
    assert!(
        rita.contains("<td>disabled</td>") && !rita.contains("href=\"/admin/users/rita\""),
        "{rita}"
    );
    let will = segment(section, "<tr data-role-user=\"will\">", "</tr>");
    assert!(will.contains("<td>active</td>"), "{will}");
    // Hide inactive users.
    assert!(section.contains("Hide inactive users"), "{section}");
    let hidden = server
        .get("/admin/projects/joedocs?inactive=hide", Some(pam))
        .await?;
    assert_eq!(hidden.status, 200, "{}", hidden.body);
    let section = segment(
        &hidden.body,
        "<section class=\"project-roles\"",
        "</section>",
    );
    assert!(
        !section.contains("data-role-user=\"rita\"")
            && section.contains("data-role-user=\"will\"")
            && section.contains("id=\"rf-inactive\" checked"),
        "{section}"
    );
    // A global admin's names link to the User page.
    let page = server.get("/admin/projects/joedocs", Some(gina)).await?;
    let section = segment(&page.body, "<section class=\"project-roles\"", "</section>");
    assert!(
        section.contains("<a href=\"/admin/users/rita\">rita</a>"),
        "{section}"
    );
    // The form still sets a role.
    let set = server
        .post_form(
            "/admin/projects/joedocs/roles",
            pam,
            Some(pam_csrf),
            &[("user", "will"), ("role", "reader")],
        )
        .await?;
    assert_eq!(set.status, 303, "{}", set.body);
    server.stop().await
}

#[tokio::test]
async fn htmx_gets_the_roles_table_alone_and_only_a_project_admin() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, _) = &people[3];
    let (gina, csrf) = &people[4];
    let disabled = server
        .post_form("/admin/users/rita/disable", gina, Some(csrf), &[])
        .await?;
    assert_eq!(disabled.status, 303, "{}", disabled.body);
    // htmx asks for the table alone.
    let part = server
        .send(
            "GET",
            "/admin/projects/joedocs?inactive=hide",
            &format!("Cookie: {pam}\r\nHX-Request: true\r\nHX-Request-Type: partial\r\n"),
            "",
        )
        .await?;
    assert_eq!(part.status, 200, "{}", part.body);
    assert!(
        !part.body.contains("<html")
            && part.body.contains("data-role-user=\"will\"")
            && !part.body.contains("data-role-user=\"rita\""),
        "{}",
        part.body
    );
    // A reader asking for the table alone is refused.
    let (carl, _) = &people[1];
    let refused = server
        .send(
            "GET",
            "/admin/projects/joedocs",
            &format!("Cookie: {carl}\r\nHX-Request: true\r\nHX-Request-Type: partial\r\n"),
            "",
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_session_has_no_roles_section_and_cannot_set_one() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let csrf = server.csrf(&cookie).await?;
    let page = server.get("/admin/projects/joedocs", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains("roles-heading"), "{}", page.body);
    assert!(page.body.contains("keys-heading"), "{}", page.body);
    let refused = server
        .post_form(
            "/admin/projects/joedocs/roles",
            &cookie,
            Some(&csrf),
            &[("user", "alice"), ("role", "reader")],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(refused.body.contains("signed-in user"), "{}", refused.body);
    let (tool, _, outcome) = server.audit()?.pop().ok_or("no audit row")?;
    assert_eq!(
        (tool.as_str(), outcome.as_str()),
        ("admin:projects.role", "user_required")
    );
    server.stop().await
}

// --- JD-148 AMD02-02: no self-changes ---------------------------------------

/// The refusal of a change a person may not make to themselves (JD-148
/// AMD02-D-03): `400 invalid_argument`, saying another admin must do it.
fn refused_for_self(reply: &Reply, what: &str) -> bool {
    reply.status == 400
        && reply
            .body
            .contains(&format!("you cannot {what}; another admin must do it"))
}

#[tokio::test]
async fn a_person_cannot_change_their_own_roles_state_or_authenticator_on_the_web() -> TestResult<()>
{
    let (server, people) = start_roles().await?;
    let (pam, pam_csrf) = &people[3];
    let (gina, csrf) = &people[4];
    // Will is a second active global admin, so no last-admin rule applies.
    in_db(
        &server,
        "UPDATE users SET role = 'admin' WHERE name = 'will';",
    )?;
    for (path, fields, what) in [
        (
            "/admin/users/gina/role",
            vec![("role", "writer")],
            "change your own global role",
        ),
        ("/admin/users/gina/disable", vec![], "disable yourself"),
        (
            "/admin/users/gina/reset-totp",
            vec![],
            "reset your own authenticator",
        ),
        (
            "/admin/users/gina/project-role",
            vec![("project", "joedocs"), ("role", "reader")],
            "change your own project role",
        ),
    ] {
        let refused = server.post_form(path, gina, Some(csrf), &fields).await?;
        assert!(refused_for_self(&refused, what), "{path}: {}", refused.body);
    }
    let refused = server
        .post_form(
            "/admin/projects/joedocs/roles",
            pam,
            Some(pam_csrf),
            &[("user", "pam"), ("role", "reader")],
        )
        .await?;
    assert!(
        refused_for_self(&refused, "change your own project role"),
        "{}",
        refused.body
    );
    // Nothing changed.
    let gina_row = from_db(
        &server,
        "SELECT role || ',' || coalesce(disabled_at, '-') || ',' || coalesce(totp_enrolled_at, '-') FROM users WHERE name = 'gina'",
    )?;
    assert!(
        gina_row.starts_with("admin,-,") && !gina_row.ends_with(",-"),
        "{gina_row}"
    );
    let pam_role = from_db(
        &server,
        "SELECT pr.role FROM project_roles pr JOIN users u ON u.id = pr.user_id JOIN projects p ON p.id = pr.project_id WHERE u.name = 'pam' AND p.name = 'joedocs'",
    )?;
    assert_eq!(pam_role, "admin");
    // The same changes to another user are allowed.
    for (path, fields, status) in [
        ("/admin/users/will/role", vec![("role", "writer")], 303),
        ("/admin/users/rita/disable", vec![], 303),
        ("/admin/users/carl/reset-totp", vec![], 200),
        (
            "/admin/users/carl/project-role",
            vec![("project", "joedocs"), ("role", "reader")],
            303,
        ),
    ] {
        let done = server.post_form(path, gina, Some(csrf), &fields).await?;
        assert_eq!(done.status, status, "{path}: {}", done.body);
    }
    let done = server
        .post_form(
            "/admin/projects/joedocs/roles",
            pam,
            Some(pam_csrf),
            &[("user", "will"), ("role", "reader")],
        )
        .await?;
    assert_eq!(done.status, 303, "{}", done.body);
    server.stop().await
}

#[tokio::test]
async fn a_persons_own_user_page_and_roles_row_have_no_forms_for_themselves() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let (pam, _) = &people[3];
    let (gina, _) = &people[4];
    let own = server.get("/admin/users/gina", Some(gina)).await?;
    assert_eq!(own.status, 200, "{}", own.body);
    assert_eq!(html_problems(&own.body), Vec::<String>::new());
    for gone in [
        "action=\"/admin/users/gina/role\"",
        "commandfor=\"disable-gina\"",
        "action=\"/admin/users/gina/disable\"",
        "commandfor=\"reset-totp-gina\"",
        "action=\"/admin/users/gina/reset-totp\"",
    ] {
        assert!(!own.body.contains(gone), "{gone}: {}", own.body);
    }
    let role = segment(
        &own.body,
        "aria-labelledby=\"user-role-heading\"",
        "</article>",
    );
    assert!(
        role.contains("<p class=\"role-text\">admin</p>")
            && role.contains("Another admin changes your global role."),
        "{role}"
    );
    // Reset password stays offered.
    assert!(
        own.body.contains("commandfor=\"reset-password-gina\"")
            && own
                .body
                .contains("action=\"/admin/users/gina/reset-password\""),
        "{}",
        own.body
    );
    // Another user's page keeps every form.
    let other = server.get("/admin/users/rita", Some(gina)).await?;
    for kept in [
        "action=\"/admin/users/rita/role\"",
        "commandfor=\"disable-rita\"",
        "commandfor=\"reset-totp-rita\"",
        "commandfor=\"reset-password-rita\"",
    ] {
        assert!(other.body.contains(kept), "{kept}: {}", other.body);
    }
    // Pam's own row in the Roles section has no Change form; the others do.
    let page = server.get("/admin/projects/joedocs", Some(pam)).await?;
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let section = segment(&page.body, "<section class=\"project-roles\"", "</section>");
    let row = |user: &str| segment(section, &format!("<tr data-role-user=\"{user}\">"), "</tr>");
    assert!(
        !row("pam").contains("<form") && row("pam").contains("Another admin sets yours."),
        "{}",
        row("pam")
    );
    assert!(row("will").contains("<form"), "{}", row("will"));
    server.stop().await
}

// --- JD-156 STEP-06: the Skills page ----------------------------------------

/// The links of `body`'s side menu, in order.
fn menu_links(body: &str) -> TestResult<Vec<String>> {
    let nav = body
        .split("<nav class=\"sidenav\"")
        .nth(1)
        .and_then(|rest| rest.split("</nav>").next())
        .ok_or("no navigation")?;
    Ok(nav
        .split("<a href=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_owned)
        .collect())
}

/// The row of `name` on the Skills page.
fn skill_row<'a>(body: &'a str, name: &str) -> TestResult<&'a str> {
    Ok(body
        .split(&format!("<tr data-skill=\"{name}\">"))
        .nth(1)
        .and_then(|rest| rest.split("</tr>").next())
        .ok_or(format!("no row for {name}"))?)
}

/// `(server, folder)`: [`start_full`] with `setup`, serving a skills folder
/// that overrides `joedocs-planner` and adds `team-notes`.
async fn start_with_skills(
    setup: impl FnOnce(&mut Store) -> TestResult<()>,
) -> TestResult<(Server, TempDir)> {
    use std::os::unix::fs::PermissionsExt;
    let folder = TempDir::new()?;
    for (name, text) in [
        (
            "joedocs-planner",
            "---\nname: joedocs-planner\ndescription: Our own planner.\nlicense: MIT\ntags: [planning, in-house]\naliases:\n  - our-planner\n---\n\n# Our planner\n\nSee ((JD-1)) and [[Alpha plan]].\n",
        ),
        (
            "team-notes",
            "---\nname: team-notes\ndescription: How <we> take notes.\n---\n\n# Team notes\n",
        ),
    ] {
        let dir = folder.path().join(name);
        std::fs::create_dir(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
        let file = dir.join("SKILL.md");
        std::fs::write(&file, text)?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;
    }
    let dir = folder.path().to_path_buf();
    let settings = joedocs::skills::Settings {
        dir: dir.clone(),
        extension: true,
    };
    let catalogue = joedocs::skills::Catalogue::load(&settings, &[], &joedocs::fs::RealFs)?;
    let server = start_options(
        move |c| c.skills.dir = dir,
        move |options| options.catalogue = catalogue,
        setup,
    )
    .await?;
    Ok((server, folder))
}

#[tokio::test]
async fn the_menu_offers_skills_between_users_and_audit_to_every_role() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let mut cookies: Vec<(&str, String)> = ROLE_PEOPLE
        .iter()
        .zip(&people)
        .map(|((name, _), (cookie, _))| (*name, cookie.clone()))
        .collect();
    cookies.push(("the admin token", server.login().await?));
    for (who, cookie) in cookies {
        let page = server.get("/admin/", Some(&cookie)).await?;
        let links = menu_links(&page.body)?;
        let at = links
            .iter()
            .position(|l| l == "/admin/skills")
            .ok_or(format!("{who}: no Skills in {links:?}"))?;
        if who == "gina" || who == "the admin token" {
            assert_eq!(links[at - 1], "/admin/users", "{who}");
            assert_eq!(links[at + 1], "/admin/audit", "{who}");
        } else {
            assert_eq!(links[at - 1], "/admin/projects", "{who}");
            assert_eq!(links[at + 1], "/admin/archive", "{who}");
        }
        let skills = server.get("/admin/skills", Some(&cookie)).await?;
        assert_eq!(skills.status, 200, "{who}: {}", skills.body);
        assert_eq!(html_problems(&skills.body), Vec::<String>::new(), "{who}");
        assert!(
            skills
                .body
                .contains("<a href=\"/admin/skills\" aria-current=\"page\">"),
            "{who}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn a_person_with_no_access_anywhere_is_not_offered_the_skills() -> TestResult<()> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(
        |_| {},
        move |store| {
            fixture(store)?;
            let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
            let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
            store.create_user_as(
                "nora",
                joedocs::store::GlobalRole::NoAccess,
                &hash,
                &joedocs::auth::OsRandom,
            )?;
            if let Ok(mut slot) = keep.lock() {
                password.expose_secret().clone_into(&mut slot);
            }
            Ok(())
        },
    )
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    let (cookie, _, _) = signed_in_as(&server, "nora", &password).await?;
    let home = server.get("/admin/", Some(&cookie)).await?;
    assert_eq!(home.status, 200, "{}", home.body);
    assert!(!menu_links(&home.body)?.contains(&"/admin/skills".to_owned()));
    for path in ["/admin/skills", "/admin/skills/joedocs-planner"] {
        let reply = server.get(path, Some(&cookie)).await?;
        assert!(refused_for_role(&reply), "{path}: {}", reply.status);
        assert!(!reply.body.contains("Delivery Planner"), "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn the_skills_page_lists_every_skill_the_server_serves() -> TestResult<()> {
    // No project at all: the page does not depend on one.
    let server = start_with(|_| {}).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/skills", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let catalogue = joedocs::skills::Catalogue::built_in()?;
    assert_eq!(
        page.body.matches("<tr data-skill=").count(),
        catalogue.entries().len()
    );
    assert!(catalogue.get("joedocs-agents").is_some());
    for entry in catalogue.entries() {
        let row = skill_row(&page.body, &entry.name)?;
        for part in [
            format!("<a href=\"/admin/skills/{0}\">{0}</a>", entry.name),
            format!(">{}<", entry.kind.as_str()),
            ">built-in<".to_owned(),
            format!(">{}<", catalogue.release()),
            format!(">{}<", entry.size),
            entry.digest.clone(),
        ] {
            assert!(row.contains(&part), "{}: {part} in {row}", entry.name);
        }
        let start: String = entry
            .description
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || " .,-".contains(*c))
            .collect();
        assert!(start.len() > 10, "{}: {start}", entry.name);
        assert!(row.contains(&start), "{}: {start} in {row}", entry.name);
    }
    server.stop().await
}

#[tokio::test]
async fn the_skills_page_marks_an_override_and_an_added_skill() -> TestResult<()> {
    let (server, folder) = start_with_skills(fixture).await?;
    let cookie = server.login().await?;
    let page = server.get("/admin/skills", Some(&cookie)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let from = "from the server's skills folder";
    let planner = skill_row(&page.body, "joedocs-planner")?.replace("&#39;", "'");
    for part in ["overrides the built-in", from, "Our own planner."] {
        assert!(planner.contains(part), "{part} in {planner}");
    }
    let added = skill_row(&page.body, "team-notes")?.replace("&#39;", "'");
    for part in [">added<", from, "How &#60;we&#62; take notes."] {
        assert!(added.contains(part), "{part} in {added}");
    }
    assert!(!added.contains("overrides the built-in"), "{added}");
    let builder = skill_row(&page.body, "joedocs-builder")?;
    assert!(!builder.contains("overrides"), "{builder}");

    // The override's text is what is shown, its front matter as properties
    // and its links to documents resolving to nothing (D-17).
    let page = server
        .get("/admin/skills/joedocs-planner", Some(&cookie))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    for part in [
        "Our planner</h2>",
        "<dt>license</dt>",
        "overrides the built-in",
    ] {
        assert!(page.body.contains(part), "{part} in {}", page.body);
    }
    // Tags and aliases too, each once: no other part of the page has them
    // (JD-157 LOW-02).
    for part in [
        "<dt>tags</dt>",
        ">planning</span>, <span class=\"value\">in-house</span>",
        "<dt>aliases</dt>",
        "<span class=\"value\">our-planner</span>",
    ] {
        assert_eq!(
            page.body.matches(part).count(),
            1,
            "{part} in {}",
            page.body
        );
    }
    assert!(
        !page.body.contains("href=\"/admin/documents/JD-1"),
        "{}",
        page.body
    );
    let text = page
        .body
        .split("<div class=\"markdown\"")
        .nth(1)
        .ok_or("no text")?;
    for absent in ["license: MIT", "tags:", "aliases:"] {
        assert!(!text.contains(absent), "{absent} in {text}");
    }
    drop(folder);
    server.stop().await
}

#[tokio::test]
async fn only_a_global_admin_sees_where_a_skill_is_on_disk() -> TestResult<()> {
    let initial = Arc::new(std::sync::Mutex::new(String::new()));
    let keep = Arc::clone(&initial);
    let (server, folder) = start_with_skills(move |store| {
        fixture(store)?;
        let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
        let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
        store.create_user_as(
            "will",
            joedocs::store::GlobalRole::Writer,
            &hash,
            &joedocs::auth::OsRandom,
        )?;
        if let Ok(mut slot) = keep.lock() {
            password.expose_secret().clone_into(&mut slot);
        }
        Ok(())
    })
    .await?;
    let password = initial.lock().map(|p| p.clone()).unwrap_or_default();
    let (writer, _, _) = signed_in_as(&server, "will", &password).await?;
    let admin = server.login().await?;
    let root = folder.path().display().to_string();
    for name in ["joedocs-planner", "team-notes"] {
        let path = format!("/admin/skills/{name}");
        let shown = server.get(&path, Some(&admin)).await?;
        assert!(
            shown.body.contains(&format!("{root}/{name}/SKILL.md")),
            "{name}: {}",
            shown.body
        );
        let hidden = server.get(&path, Some(&writer)).await?;
        assert_eq!(hidden.status, 200, "{name}: {}", hidden.body);
        assert!(hidden.body.contains("SKILL.md"), "{name}");
        assert!(!hidden.body.contains(&root), "{name}: {}", hidden.body);
    }
    let list = server.get("/admin/skills", Some(&writer)).await?;
    assert!(!list.body.contains(&root), "{}", list.body);
    // A built-in skill has no file on disk to name.
    let built_in = server
        .get("/admin/skills/joedocs-builder", Some(&admin))
        .await?;
    assert!(!built_in.body.contains(&root), "{}", built_in.body);
    server.stop().await
}

#[tokio::test]
async fn a_skills_page_shows_its_text_and_writes_nothing() -> TestResult<()> {
    let server = start_full(|_| {}, fixture).await?;
    let cookie = server.login().await?;
    let rows = server.audit()?.len();
    let catalogue = joedocs::skills::Catalogue::built_in()?;
    for entry in catalogue.entries() {
        let path = format!("/admin/skills/{}", entry.name);
        let page = server.get(&path, Some(&cookie)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_eq!(html_problems(&page.body), Vec::<String>::new(), "{path}");
        assert!(page.body.contains(&entry.digest), "{path}");
        assert!(!page.body.contains("title-icon"), "{path}");
        let content = page
            .body
            .split("<main")
            .nth(1)
            .and_then(|rest| rest.split("</main>").next())
            .ok_or("no main")?;
        assert!(!content.contains("<form"), "{path}");
    }
    let planner = server
        .get("/admin/skills/joedocs-planner", Some(&cookie))
        .await?;
    for part in [
        "<a href=\"/admin/skills\">Skills</a>",
        "JoeDocs Delivery Planner</h2>",
        "<code>SKILL.md</code>",
        "<h1>joedocs-planner</h1>",
        "<p class=\"lede\">Evidence-led delivery planner",
    ] {
        assert!(planner.body.contains(part), "{part}: {}", planner.body);
    }
    server.get("/admin/skills", Some(&cookie)).await?;
    for path in ["/admin/skills/nope", "/admin/skills/joedocs-planner/x"] {
        let missing = server.get(path, Some(&cookie)).await?;
        assert_eq!(missing.status, 404, "{path}: {}", missing.body);
    }
    // Neither a page nor an unknown skill's name is logged; the last path
    // is no Skills page, and is logged as any unknown address.
    let audit = server.audit()?;
    let tools: Vec<&str> = audit[rows..].iter().map(|(t, _, _)| t.as_str()).collect();
    assert_eq!(tools, ["admin:web.unknown"]);
    // A request without a session is refused, and logged, as on any page.
    let refused = server.get("/admin/skills", None).await?;
    assert_ne!(refused.status, 200);
    let csrf = server.csrf(&cookie).await?;
    let posted = server
        .post_form("/admin/skills", &cookie, Some(&csrf), &[])
        .await?;
    assert_eq!(posted.status, 404, "{}", posted.body);
    server.stop().await
}

// --- JD-159 STEP-04: pinned projects ------------------------------------------

/// Six projects, `p1` to `p6`, titled "Project 1" and so on; `P1` has a
/// document.
fn pins_fixture(store: &mut Store) -> TestResult<()> {
    use joedocs::store::{Actor, NewDocument};
    for n in 1..=6 {
        store.add_project(
            &format!("p{n}"),
            &format!("P{n}"),
            Some(&format!("Project {n}")),
        )?;
    }
    store.create(
        &Actor::new("laptop-key", "claude-code"),
        NewDocument {
            project: "p1".into(),
            doc_type: Some("notes".into()),
            title: "A note".into(),
            content: "# A note\n".into(),
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

/// The pins the menu of `page` draws: `(address, title, current)`.
fn menu_pins(page: &Reply) -> Vec<(String, String, bool)> {
    page.body
        .split("<a class=\"nav-pin\" href=\"")
        .skip(1)
        .filter_map(|rest| {
            let tag = rest.split('>').next()?;
            let title = segment(rest, "<span class=\"nav-pin-title\">", "</span>");
            Some((
                tag.split('"').next()?.to_owned(),
                title.rsplit('>').next()?.to_owned(),
                tag.contains("aria-current=\"page\""),
            ))
        })
        .collect()
}

/// The titles of [`menu_pins`].
fn pin_titles(page: &Reply) -> Vec<String> {
    menu_pins(page).into_iter().map(|(_, t, _)| t).collect()
}

/// The pins cookie `reply` sets, as `name=value`.
fn pins_cookie(reply: &Reply) -> Option<String> {
    set_cookie(reply, "joedocs_pins")
}

/// Whether `reply` says nothing about the pins cookie.
fn leaves_pins(reply: &Reply) -> bool {
    !reply.cookies().iter().any(|c| c.contains("joedocs_pins="))
}

/// Pins (or unpins) `project` as `session`, with the pins `pins` so far.
async fn pin(
    server: &Server,
    (session, csrf): (&str, &str),
    pins: &str,
    project: &str,
    on: bool,
) -> TestResult<Reply> {
    server
        .post_form(
            &format!("/admin/projects/{project}/pin"),
            &format!("{session}; {pins}"),
            Some(csrf),
            &[("pinned", if on { "1" } else { "0" })],
        )
        .await
}

/// `p<n>` pinned for each of `projects`, in order: the pins cookie.
async fn pinned(server: &Server, who: (&str, &str), projects: &[u8]) -> TestResult<String> {
    let mut pins = "x=y".to_owned();
    for n in projects {
        let reply = pin(server, who, &pins, &format!("p{n}"), true).await?;
        assert_eq!(reply.status, 303, "{}", reply.body);
        pins = pins_cookie(&reply).ok_or("no pins cookie")?;
    }
    Ok(pins)
}

#[tokio::test]
async fn pinned_projects_show_in_the_menu_in_order() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, pins_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    let home = server.get("/admin/", Some(&alice)).await?;
    assert_eq!(pin_titles(&home), [] as [&str; 0]);
    // Each project's page and its row in the list offer Pin.
    let page = server.get("/admin/projects/p2", Some(&alice)).await?;
    assert!(
        page.body.contains("aria-label=\"Pin Project 2\""),
        "{}",
        page.body
    );
    let list = server.get("/admin/projects", Some(&alice)).await?;
    for n in 1..=6 {
        assert!(
            list.body
                .contains(&format!("aria-label=\"Pin Project {n}\"")),
            "{n}"
        );
    }

    // The route needs the CSRF token.
    let refused = server
        .post_form("/admin/projects/p2/pin", &alice, None, &[("pinned", "1")])
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(leaves_pins(&refused));

    // Pinned: back to the project's page, with a cookie of 400 days.
    let reply = pin(&server, who, "x=y", "p2", true).await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(reply.header("location"), Some("/admin/projects/p2"));
    let cookie = reply
        .cookies()
        .into_iter()
        .find(|c| c.starts_with("joedocs_pins="))
        .ok_or("no pins cookie")?;
    assert!(
        cookie.ends_with("; HttpOnly; SameSite=Strict; Path=/; Max-Age=34560000"),
        "{cookie}"
    );
    assert!(
        !cookie.contains("p2") && !cookie.contains("Project"),
        "{cookie}"
    );

    let pins = pinned(&server, who, &[2, 1]).await?;
    let both = format!("{alice}; {pins}");
    let page = server.get("/admin/projects/p1", Some(&both)).await?;
    assert_eq!(
        menu_pins(&page),
        [
            (
                "/admin/projects/p2".to_owned(),
                "Project 2".to_owned(),
                false
            ),
            (
                "/admin/projects/p1".to_owned(),
                "Project 1".to_owned(),
                true
            ),
        ]
    );
    // The open pinned project is the current page, in place of Projects.
    assert!(
        page.body.contains("<a href=\"/admin/projects\">"),
        "{}",
        page.body
    );
    assert!(page.body.contains("aria-label=\"Unpin Project 1\""));
    let page = server.get("/admin/projects/p3", Some(&both)).await?;
    assert!(
        page.body
            .contains("<a href=\"/admin/projects\" aria-current=\"page\">"),
        "{}",
        page.body
    );

    // Unpinned.
    let reply = pin(&server, who, &pins, "p2", false).await?;
    let pins = pins_cookie(&reply).ok_or("no pins cookie")?;
    let home = server
        .get("/admin/", Some(&format!("{alice}; {pins}")))
        .await?;
    assert_eq!(pin_titles(&home), ["Project 1"]);
    // The last one: nothing is left to keep.
    let reply = pin(&server, who, &pins, "p1", false).await?;
    assert!(
        reply
            .cookies()
            .iter()
            .any(|c| c.starts_with("joedocs_pins=;") && c.contains("Max-Age=0")),
        "{}",
        reply.head
    );
    // A pin is private to its user, so it is not in the audit log.
    assert_eq!(outcomes_of(&server, "admin:web.pin")?, ["forbidden"]);
    server.stop().await
}

#[tokio::test]
async fn a_pin_over_the_limit_is_refused_and_names_the_pinned() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, pins_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    let pins = pinned(&server, who, &[3, 1, 2]).await?;
    let refused = pin(&server, who, &pins, "p4", true).await?;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("Project 3, Project 1 and Project 2 are pinned, and 3 is the most"),
        "{}",
        refused.body
    );
    assert!(leaves_pins(&refused), "{}", refused.head);
    // One already pinned is no new pin.
    let again = pin(&server, who, &pins, "p1", true).await?;
    assert_eq!(again.status, 303, "{}", again.body);
    assert_eq!(pins_cookie(&again).as_deref(), Some(pins.as_str()));

    // htmx gets the button with the message, or with the menu's item.
    let list = server.get("/admin/projects", Some(&alice)).await?;
    let set = page_set(&list.body)?;
    let headers = format!(
        "Cookie: {alice}; {pins}\r\nOrigin: {}\r\nSec-Fetch-Site: same-origin\r\nHX-Request: true\r\n",
        server.origin()
    );
    let reply = server
        .send(
            "POST",
            &format!("/admin/projects/p4/pin?set={set}"),
            &headers,
            &form(&[("csrf", &csrf), ("pinned", "1")]),
        )
        .await?;
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert!(
        reply.body.contains("class=\"pin-message\"") && !reply.body.contains("hx-swap-oob"),
        "{}",
        reply.body
    );
    let reply = server
        .send(
            "POST",
            &format!("/admin/projects/p1/pin?set={set}"),
            &headers,
            &form(&[("csrf", &csrf), ("pinned", "0")]),
        )
        .await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("aria-label=\"Pin Project 1\"")
            && reply.body.contains("hx-swap-oob=\"true\""),
        "{}",
        reply.body
    );
    assert_eq!(pin_titles(&reply), ["Project 3", "Project 2"]);
    assert!(!reply.body.contains("<html"));
    server.stop().await
}

#[tokio::test]
async fn a_pin_limit_of_zero_turns_pinning_off() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        |config| config.admin.web_pinned_projects = 0,
        pins_fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for path in ["/admin/projects", "/admin/projects/p1"] {
        let page = server.get(path, Some(&alice)).await?;
        assert!(!page.body.contains("/pin\""), "{path}: {}", page.body);
    }
    let refused = pin(&server, (&alice, &csrf), "x=y", "p1", true).await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(leaves_pins(&refused));
    server.stop().await
}

#[tokio::test]
async fn pins_the_person_may_not_view_are_not_drawn() -> TestResult<()> {
    let (server, alice_initial, bob_initial) =
        start_with_two_users_configured(|_| {}, pins_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // A second active admin, so alice's global role may be lowered.
    signed_in_as(&server, "bob", &bob_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    let pins = pinned(&server, who, &[1, 2, 3]).await?;
    let both = format!("{alice}; {pins}");
    // Outside the active set: not drawn, and still counted.
    server
        .post_form(
            "/admin/account/sets",
            &alice,
            Some(&csrf),
            &[("name", "Work"), ("project", "p2"), ("project", "p4")],
        )
        .await?;
    let account = server.get("/admin/account", Some(&alice)).await?;
    let set = set_ids(&account.body).pop().ok_or("no set")?;
    let switched = server
        .post_form(
            "/admin/account/project-set",
            &alice,
            Some(&csrf),
            &[("set", &set), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(switched.status, 303, "{}", switched.body);
    let home = server.get("/admin/", Some(&both)).await?;
    assert_eq!(pin_titles(&home), ["Project 2"], "{set}");
    let refused = pin(&server, who, &pins, "p4", true).await?;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(refused.body.contains("Project 1, Project 2 and Project 3"));

    // Hidden from the person: neither drawn nor counted, nor named. An ID
    // that names no project is nothing either.
    {
        use joedocs::store::{GlobalRole, Role};
        let root = server.dir.path();
        let paths = Paths {
            home: root.join("vault"),
            state_dir: root.join("state"),
        };
        let mut store = Store::open(
            paths.clone(),
            Settings::from_config(&Config::default()),
            Box::new(GitCli::new(paths.git_dir(), &paths.home)),
            Arc::new(FixedClock::at(1_793_000_100)),
        )?;
        store.set_user_role("alice", GlobalRole::Reader)?;
        store.set_project_role("bob", "p1", "alice", Some(Role::NoAccess))?;
        store.set_project_role("bob", "p3", "alice", Some(Role::NoAccess))?;
    }
    let odd = format!("{alice}; {pins}.99999");
    let home = server.get("/admin/", Some(&odd)).await?;
    assert_eq!(home.status, 200);
    assert_eq!(pin_titles(&home), ["Project 2"]);
    for hint in ["Project 1", "Project 3", "/p1", "/p3", "99999"] {
        assert!(!home.body.contains(hint), "{hint}");
    }
    let hidden = pin(&server, who, &pins, "p1", false).await?;
    assert_eq!(hidden.status, 404, "{}", hidden.body);
    let reply = pin(&server, who, &format!("{pins}.99999"), "p4", true).await?;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let kept = pins_cookie(&reply).ok_or("no pins cookie")?;
    assert!(!kept.contains("99999"), "{kept}");
    server.stop().await
}

#[tokio::test]
async fn pins_survive_signing_out_and_belong_to_one_user() -> TestResult<()> {
    let (server, alice_initial, bob_initial) =
        start_with_two_users_configured(|_| {}, pins_fixture).await?;
    let (alice, csrf, secret) = signed_in_as(&server, "alice", &alice_initial).await?;
    let pins = pinned(&server, (&alice, &csrf), &[1, 2]).await?;
    // Signing out, and the pages without a session, leave the cookie.
    let out = server
        .post_form(
            "/admin/logout",
            &format!("{alice}; {pins}"),
            Some(&csrf),
            &[],
        )
        .await?;
    assert_eq!(out.status, 303);
    assert!(leaves_pins(&out), "{}", out.head);
    let login = server.get("/admin/login", Some(&pins)).await?;
    assert!(leaves_pins(&login), "{}", login.head);
    let sent_away = server.get("/admin/", Some(&pins)).await?;
    assert!(leaves_pins(&sent_away), "{}", sent_away.head);
    // The same user again: the pins are back.
    let again = server
        .post_public(
            "/admin/sign-in",
            Some(&pins),
            &[
                ("user", "alice"),
                ("password", USER_PASSWORD),
                ("code", &code_for(&server, &secret)),
            ],
        )
        .await?;
    assert_eq!(again.status, 303, "{}", again.body);
    assert!(leaves_pins(&again), "{}", again.head);
    let alice = set_cookie(&again, "joedocs_session").ok_or("no session cookie")?;
    let home = server
        .get("/admin/", Some(&format!("{alice}; {pins}")))
        .await?;
    assert_eq!(pin_titles(&home), ["Project 1", "Project 2"]);
    assert!(leaves_pins(&home), "{}", home.head);

    // Another user: no pins drawn, and the cookie is deleted.
    let (bob, _, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let home = server
        .get("/admin/", Some(&format!("{bob}; {pins}")))
        .await?;
    assert_eq!(pin_titles(&home), [] as [&str; 0]);
    let cleared: Vec<_> = home
        .cookies()
        .into_iter()
        .filter(|c| c.contains("joedocs_pins=;") && c.contains("Max-Age=0"))
        .collect();
    assert_eq!(cleared.len(), 2, "{}", home.head);

    // An admin token's session: no pins, no button, the cookie left alone.
    let token = server.login().await?;
    let list = server
        .get("/admin/projects", Some(&format!("{token}; {pins}")))
        .await?;
    assert_eq!(pin_titles(&list), [] as [&str; 0]);
    assert!(!list.body.contains("/pin\""), "{}", list.body);
    assert!(leaves_pins(&list), "{}", list.head);
    let csrf = server.csrf(&token).await?;
    let refused = pin(&server, (&token, &csrf), &pins, "p1", true).await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn the_pins_cookie_is_renewed_once_a_day_by_a_page_opened() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        |config| {
            config.admin.auth_session_lifetime_expiry = 168;
            config.admin.auth_session_idle_expiry = 72;
        },
        pins_fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let pins = pinned(&server, (&alice, &csrf), &[2, 1]).await?;
    let both = format!("{alice}; {pins}");
    let page = server.get("/admin/", Some(&both)).await?;
    assert!(leaves_pins(&page), "{}", page.head);
    server.clock.advance(24 * 3600);
    // Not by a part of a page, a script's refresh, a preview or a download.
    for (path, header) in [
        ("/admin/documents", "HX-Request: true\r\n"),
        ("/admin/board", "X-JoeDocs-Refresh: auto\r\n"),
        ("/admin/board/preview/P1-1", ""),
        ("/admin/documents/P1-1/download", ""),
        ("/admin/search/suggest?q=note", ""),
        ("/admin/board", "Sec-Fetch-Dest: empty\r\n"),
    ] {
        let reply = server
            .send("GET", path, &format!("Cookie: {both}\r\n{header}"), "")
            .await?;
        assert!(leaves_pins(&reply), "{path} {header}: {}", reply.head);
    }
    let page = server
        .send(
            "GET",
            "/admin/",
            &format!("Cookie: {both}\r\nSec-Fetch-Dest: document\r\n"),
            "",
        )
        .await?;
    let renewed = pins_cookie(&page).ok_or("not renewed")?;
    assert_ne!(renewed, pins);
    let both = format!("{alice}; {renewed}");
    let page = server.get("/admin/", Some(&both)).await?;
    assert_eq!(pin_titles(&page), ["Project 2", "Project 1"]);
    assert!(leaves_pins(&page), "{}", page.head);

    // A cookie that makes no sense draws nothing and is no error.
    for bad in [
        "joedocs_pins=",
        "joedocs_pins=nonsense",
        "joedocs_pins=a.b.c.d",
        "joedocs_pins=....",
        "joedocs_pins=<script>",
    ] {
        let page = server
            .get("/admin/", Some(&format!("{alice}; {bad}")))
            .await?;
        assert_eq!(page.status, 200, "{bad}");
        assert_eq!(pin_titles(&page), [] as [&str; 0], "{bad}");
    }
    server.stop().await
}

// --- JD-159 STEP-05: create a sub-file ------------------------------------------

/// The Actions menu's address for a new file of `id`, when `page` has it.
fn offers_new_file(page: &Reply, id: &str) -> bool {
    page.body.contains(&format!(
        "<a role=\"menuitem\" href=\"/admin/documents/{id}/files/new\">New file</a>"
    ))
}

#[tokio::test]
async fn a_user_creates_a_file_in_a_document() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    // Offered on the latest revision of an editable type, its files' pages
    // included; never on an earlier one, nor on a plan.
    for (path, id, offered) in [
        ("/admin/documents/JD-3", "JD-3", true),
        ("/admin/documents/JD-3?file=items/one", "JD-3", true),
        ("/admin/documents/JD-3?version=1", "JD-3", false),
        ("/admin/documents/JD-1", "JD-1", false),
    ] {
        let page = server.get(path, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        assert_eq!(offers_new_file(&page, id), offered, "{path}");
    }
    let page = server
        .get("/admin/documents/JD-3/files/new", Some(&alice))
        .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for part in [
        "<h1>New file</h1>",
        "<label for=\"file-path\">File path</label>",
        "data-document=\"JD-3\"",
        "data-draft-key=\"joedocs-draft:v2:alice:/admin/documents/JD-3/files\"",
        "<label for=\"edit-tags\">Tags</label>",
        ">Create</button>",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }

    let made = server
        .post_form(
            "/admin/documents/JD-3/files",
            &alice,
            Some(&csrf),
            &[
                ("path", " items/two.md "),
                ("tags", "web, two"),
                ("content", "Item two.\r\nMore.\r\n"),
                ("draft_sent", "abc-1"),
            ],
        )
        .await?;
    assert_eq!(made.status, 303, "{}", made.body);
    let location = made.header("location").ok_or("no location")?.to_owned();
    assert_eq!(
        location,
        "/admin/documents/JD-3?file=items%2Ftwo&done=file-created&sent=abc-1"
    );
    let page = server.get(&location, Some(&alice)).await?;
    assert!(
        page.body
            .contains("Created items/two; JD-3 is now at revision 3."),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("joedocs-draft:v2:alice:/admin/documents/JD-3/files")
    );
    let stored = std::fs::read_to_string(
        server
            .dir
            .path()
            .join("vault/joedocs/notes/Backlog/items/two.md"),
    )?;
    for part in ["created_by: alice", "- web", "- two", "client: joedocs-web"] {
        assert!(stored.contains(part), "{part}: {stored}");
    }
    assert!(stored.ends_with("Item two.\nMore.\n"), "{stored}");
    assert_eq!(outcomes_of(&server, "admin:document.create_file")?, ["ok"]);
    server.stop().await
}

#[tokio::test]
async fn a_refused_new_file_keeps_the_text() -> TestResult<()> {
    let (server, alice_initial, _) =
        start_with_two_users_configured(|config| config.documents.max_files = 2, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let post = async |id: &str, path: &str| {
        server
            .post_form(
                &format!("/admin/documents/{id}/files"),
                &alice,
                Some(&csrf),
                &[("path", path), ("tags", "kept"), ("content", "My <text>.")],
            )
            .await
    };
    let kept = |reply: &Reply, status: u16, path: &str| {
        assert_eq!(reply.status, status, "{path}: {}", reply.body);
        for part in [
            "My &#60;text&#62;.</textarea>",
            "name=\"tags\" value=\"kept\"",
            "data-draft-keep",
            "class=\"notice error\" role=\"alert\"",
        ] {
            assert!(reply.body.contains(part), "{path}: {part}: {}", reply.body);
        }
        assert!(
            reply
                .body
                .contains(&format!("name=\"path\" value=\"{path}\"")),
            "{path}: {}",
            reply.body
        );
    };
    for (path, status) in [
        ("", 400),
        ("ITEMS/One", 409),
        ("Backlog", 400),
        ("../up", 400),
        ("~comments/3", 400),
        ("a//b", 400),
    ] {
        kept(&post("JD-3", path).await?, status, path);
    }
    // One more fills it; the next is one too many.
    assert_eq!(post("JD-3", "items/two").await?.status, 303);
    kept(&post("JD-3", "items/three").await?, 400, "items/three");
    // A type agents write, by address, and an admin token's session.
    let plan = post("JD-1", "extra").await?;
    assert_eq!(plan.status, 403, "{}", plan.body);
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    let page = server
        .get("/admin/documents/JD-3/files/new", Some(&token))
        .await?;
    assert_eq!(page.status, 403, "{}", page.body);
    let refused = server
        .post_form(
            "/admin/documents/JD-3/files",
            &token,
            Some(&token_csrf),
            &[("path", "x"), ("content", "x")],
        )
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    server.stop().await
}

// --- JD-159 STEP-06: upload a document or a file --------------------------------

/// The value of the page's field `name`: a hidden field, a text field or a
/// text area, its entities read back.
fn field_of(page: &Reply, name: &str) -> String {
    let marker = format!(" name=\"{name}\"");
    let Some(at) = page.body.find(&marker) else {
        return format!("no field {name}");
    };
    let rest = &page.body[at..];
    let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
    let raw = if let Some((_, value)) = tag.split_once(" value=\"") {
        value.split('"').next().unwrap_or("")
    } else {
        let text = &rest[tag.len() + 1..];
        text[..text.find("</textarea>").unwrap_or(0)]
            .strip_prefix('\n')
            .unwrap_or(&text[..text.find("</textarea>").unwrap_or(0)])
    };
    raw.replace("&#60;", "<")
        .replace("&#62;", ">")
        .replace("&#34;", "\"")
        .replace("&#39;", "'")
        .replace("&#38;", "&")
}

const UPLOADED: &str = "\u{feff}---\r\ntitle: Field notes\r\ntags: [web, two]\r\nstatus: review\r\nauthor: <me>\r\nid: JD-9\r\n---\r\n# Heading\r\n\r\nText & [[Backlog]].\r\n";

/// Sends `text` as the file `name` to the upload at `path`, begun in
/// project `begun`.
async fn upload(
    server: &Server,
    (cookie, csrf): (&str, &str),
    (path, begun): (&str, &str),
    (name, text): (&str, &str),
) -> TestResult<Reply> {
    server
        .post_form(
            path,
            cookie,
            Some(csrf),
            &[("project", begun), ("chosen_name", name), ("upload", text)],
        )
        .await
}

const UPLOAD: &str = "/admin/documents/upload";
const UPLOAD_FILE: &str = "/admin/documents/JD-3/files/upload";

#[tokio::test]
async fn the_upload_dialog_asks_for_the_file_only() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for (path, begun) in [
        ("/admin/documents", ""),
        ("/admin/projects/joedocs", "joedocs"),
    ] {
        let page = server.get(path, Some(&alice)).await?;
        let dialog = page
            .body
            .split("<dialog id=\"upload\"")
            .nth(1)
            .and_then(|rest| rest.split("</dialog>").next())
            .ok_or_else(|| format!("{path}: no dialog"))?;
        assert!(dialog.starts_with(" aria-labelledby=\"upload-heading\">"));
        assert!(dialog.contains("action=\"/admin/documents/upload\""));
        assert!(
            dialog.contains(&format!("name=\"project\" value=\"{begun}\"")),
            "{path}"
        );
        assert!(dialog.contains("<input type=\"file\""));
        assert!(!dialog.contains("type=\"submit\""), "{path}");
    }
    let project = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    assert!(project.body.contains(
        "<button type=\"button\" role=\"menuitem\" commandfor=\"upload\" command=\"show-modal\">Upload document…</button>"
    ));
    // No page of its own.
    assert_eq!(server.get(UPLOAD, Some(&alice)).await?.status, 404);
    server.stop().await
}

#[tokio::test]
async fn an_uploaded_document_opens_in_the_create_page() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let before = std::fs::read_dir(server.dir.path().join("vault/joedocs/notes"))?.count();
    let page = upload(
        &server,
        (&alice, &csrf),
        (UPLOAD, "joedocs"),
        ("from <disk>.md", UPLOADED),
    )
    .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(field_of(&page, "title"), "Field notes");
    assert_eq!(field_of(&page, "tags"), "web, two");
    assert_eq!(
        field_of(&page, "content"),
        "# Heading\n\nText & [[Backlog]].\n"
    );
    for part in [
        "<h1>New document</h1>",
        "From <b>from &#60;disk&#62;.md</b>.",
        "<li><code>author</code> is not a key an upload keeps",
        "<li><code>id</code> is set by JoeDocs",
        "<option value=\"review\" selected>",
        "<option value=\"joedocs\" selected>",
        " data-draft-uploaded",
        "nothing is stored until then",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    for part in [
        "<dialog id=\"upload\"",
        "The file says",
        " data-draft-keep ",
    ] {
        assert!(!page.body.contains(part), "{part}: {}", page.body);
    }
    // Nothing is stored before Create.
    assert_eq!(
        std::fs::read_dir(server.dir.path().join("vault/joedocs/notes"))?.count(),
        before
    );
    assert_eq!(outcomes_of(&server, "admin:web.upload_document")?.len(), 0);

    // Create is the create page's own; a refusal keeps everything.
    let content = field_of(&page, "content");
    let send = async |title: &str| {
        server
            .post_form(
                "/admin/documents",
                &alice,
                Some(&csrf),
                &[
                    ("uploaded", "from <disk>.md"),
                    ("left_out", "[\"<b>\",\"is <odd>\"]"),
                    ("project", "joedocs"),
                    ("type", "notes"),
                    ("status", "review"),
                    ("title", title),
                    ("tags", "web, two"),
                    ("content", &format!("{content}Edited.\n")),
                ],
            )
            .await
    };
    let refused = send("  ").await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    for part in [
        "<code>&#60;b&#62;</code> is &#60;odd&#62;",
        "From <b>from &#60;disk&#62;.md</b>.",
        " data-draft-keep ",
    ] {
        assert!(refused.body.contains(part), "{part}: {}", refused.body);
    }
    assert!(!refused.body.contains(" data-draft-uploaded"));
    assert_eq!(field_of(&refused, "content"), format!("{content}Edited.\n"));
    let made = send("Field notes").await?;
    assert_eq!(made.status, 303, "{}", made.body);
    let stored = std::fs::read_to_string(
        server
            .dir
            .path()
            .join("vault/joedocs/notes/Field notes/Field notes.md"),
    )?;
    for part in ["status: review", "- web", "- two", "created_by: alice"] {
        assert!(stored.contains(part), "{part}: {stored}");
    }
    assert!(!stored.contains("author"), "{stored}");
    assert!(
        stored.ends_with("---\n# Heading\n\nText & [[Backlog]].\nEdited.\n"),
        "{stored}"
    );
    server.stop().await
}

/// Each field comes from the file when it can be used; the page says why
/// one was not (JD-159 AMD01-REQ-05).
#[tokio::test]
async fn an_uploads_fields_are_checked() -> TestResult<()> {
    let (server, alice_initial, bob_initial) =
        start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    for name in ["other", "readonly", "hidden"] {
        let key = name[..2].to_uppercase();
        let added = server
            .post_form(
                "/admin/projects",
                &alice,
                Some(&csrf),
                &[("name", name), ("key", &key)],
            )
            .await?;
        assert_eq!(added.status, 303, "{}", added.body);
    }
    {
        use joedocs::store::{GlobalRole, Role};
        let mut store = beside(&server)?;
        store.set_user_role("bob", GlobalRole::NoAccess)?;
        for (project, role) in [
            ("joedocs", Role::Writer),
            ("other", Role::Writer),
            ("readonly", Role::Reader),
        ] {
            store.set_project_role("test", project, "bob", Some(role))?;
        }
    }
    let (bob, csrf, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let sent = async |begun: &str, text: &str| {
        upload(&server, (&bob, &csrf), (UPLOAD, begun), ("a.md", text)).await
    };
    // The project: the file's, where bob may write.
    let page = sent("joedocs", "---\nproject: other\n---\nx").await?;
    assert!(page.body.contains("<option value=\"other\" selected>"));
    assert!(page.body.contains(
        "The file says project &#34;other&#34;, so it is chosen in place of &#34;joedocs&#34;."
    ));
    let page = sent("", "---\nproject: other\n---\nx").await?;
    assert!(page.body.contains("<option value=\"other\" selected>"));
    assert!(!page.body.contains("The file says"), "{}", page.body);
    // Otherwise the one begun in, in the same words for a project that is
    // hidden, read-only or not there.
    for name in ["hidden", "readonly", "nowhere"] {
        let page = sent("joedocs", &format!("---\nproject: {name}\n---\nx")).await?;
        assert_eq!(page.status, 200, "{name}");
        assert!(page.body.contains("<option value=\"joedocs\" selected>"));
        assert!(
            page.body.contains(&format!(
                "<p>The file says project &#34;{name}&#34;, where you cannot create documents.</p>"
            )),
            "{name}: {}",
            page.body
        );
        let page = sent("", &format!("---\nproject: {name}\n---\nx")).await?;
        assert!(
            page.body
                .contains("<option value=\"\" selected>Choose a project")
        );
    }
    // The type decides the statuses.
    let page = sent("joedocs", "---\ntype: briefs\nstatus: review\n---\nx").await?;
    assert!(page.body.contains("<option value=\"briefs\" selected>"));
    assert!(!page.body.contains("The file says"), "{}", page.body);
    for doc_type in ["plans", "odd"] {
        let page = sent("joedocs", &format!("---\ntype: {doc_type}\n---\nx")).await?;
        assert!(page.body.contains("<option value=\"notes\" selected>"));
        assert!(page.body.contains(&format!(
            "The file says type &#34;{doc_type}&#34;, which cannot be created in the browser, so &#34;notes&#34; is chosen."
        )));
    }
    let page = sent("joedocs", "---\nstatus: odd\n---\nx").await?;
    assert!(page.body.contains("<option value=\"draft\" selected>"));
    assert!(page.body.contains(
        "The file says status &#34;odd&#34;, which a new document of type notes cannot start in, so &#34;draft&#34; is chosen."
    ));
    // Title: the front matter's, the heading, the file's name.
    for (text, title) in [
        ("---\ntitle: Given\n---\n# Own\n", "Given"),
        ("# Own\n", "Own"),
        ("x", "a"),
    ] {
        assert_eq!(field_of(&sent("joedocs", text).await?, "title"), title);
    }
    // A first empty line stays: a text area drops one of its own.
    let page = sent("joedocs", "---\n---\n\nx").await?;
    assert!(page.body.contains(">\n\nx</textarea>"), "{}", page.body);
    server.stop().await
}

#[tokio::test]
async fn an_upload_is_checked_by_the_server() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(
        |config| {
            config.server.max_document_bytes = 2000;
        },
        fixture,
    )
    .await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let post = async |path: &str, name: &str, text: &str| {
        server
            .post_form(
                path,
                &alice,
                Some(&csrf),
                &[
                    ("project", "joedocs"),
                    ("type", "notes"),
                    ("title", "Kept"),
                    ("chosen_name", name),
                    ("upload", text),
                ],
            )
            .await
    };
    let long = "x".repeat(2001);
    let refusals = [
        (
            "a<b>.txt",
            "x",
            "&#34;a&#60;b&#62;.txt&#34; is not a Markdown file",
        ),
        ("a.md", long.as_str(), "over the limit of 2000"),
        ("a.md", "---\ntitle: [\n---\nx", "invalid front matter YAML"),
        ("a.md", "---\ntitle: x\nx", "is not closed"),
    ];
    // The page it would fill, the dialog open on the reason.
    for (path, heading) in [(UPLOAD, "New document"), (UPLOAD_FILE, "New file")] {
        for (name, text, why) in refusals
            .into_iter()
            .chain([("", "x", "Choose a .md file.")])
        {
            let page = post(path, name, text).await?;
            assert_eq!(page.status, 400, "{path} {why}: {}", page.body);
            assert!(page.body.contains(&format!("<h1>{heading}</h1>")), "{why}");
            let dialog = page
                .body
                .split("<dialog id=\"upload\" aria-labelledby=\"upload-heading\" open>")
                .nth(1)
                .ok_or_else(|| format!("{why}: the dialog is not open: {}", page.body))?;
            assert!(dialog.contains(why), "{path} {why}: {dialog}");
            assert!(dialog.contains(&format!("action=\"{path}\"")), "{path}");
            assert_eq!(field_of(&page, "content"), "", "{why}");
            // A kept draft is left to come back.
            assert!(!page.body.contains(" data-draft-keep "), "{why}");
            assert!(!page.body.contains(" data-draft-uploaded"), "{why}");
        }
    }

    // A type agents write, and an admin token's session.
    let plan = post("/admin/documents/JD-1/files/upload", "a.md", "x").await?;
    assert_eq!(plan.status, 403, "{}", plan.body);
    let token = server.login().await?;
    let token_csrf = server.csrf(&token).await?;
    for path in [UPLOAD, UPLOAD_FILE] {
        let page = upload(
            &server,
            (&token, &token_csrf),
            (path, "joedocs"),
            ("a.md", "x"),
        )
        .await?;
        assert_eq!(page.status, 403, "{path}: {}", page.body);
    }
    server.stop().await
}

/// Upload file opens the new file page, filled in (JD-159 AMD01-REQ-06).
#[tokio::test]
async fn an_uploaded_file_opens_in_the_new_file_page() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let shown = server.get("/admin/documents/JD-3", Some(&alice)).await?;
    assert!(shown.body.contains(
        "<button type=\"button\" role=\"menuitem\" commandfor=\"upload\" command=\"show-modal\">Upload file…</button>"
    ));
    assert!(
        shown.body.contains(&format!(
            "<form method=\"post\" action=\"{UPLOAD_FILE}\" class=\"stack\" data-upload-dialog"
        )),
        "{}",
        shown.body
    );
    assert_eq!(server.get(UPLOAD_FILE, Some(&alice)).await?.status, 404);
    // Not where New file is not offered.
    let plan = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert!(!plan.body.contains("data-upload-dialog"));

    let sent = async |text: &str| {
        upload(
            &server,
            (&alice, &csrf),
            (UPLOAD_FILE, ""),
            ("field notes.md", text),
        )
        .await
    };
    for (text, content, left_out) in [
        (
            "---\ntitle: T\nstatus: done\nproject: joedocs\ntype: notes\ntags: a\n---\n# Own\n\nText.\n",
            "# Own\n\nText.\n",
            "<li><code>title</code> is not needed: the text has its own heading",
        ),
        (
            "---\ntitle: Given\ntags: a\n---\nText.\n",
            "# Given\n\nText.\n",
            "",
        ),
        ("---\ntags: [a]\n---\nText.\n", "Text.\n", ""),
    ] {
        let page = sent(text).await?;
        assert_eq!(page.status, 200, "{}", page.body);
        assert!(page.body.contains("<h1>New file</h1>"));
        assert!(page.body.contains("From <b>field notes.md</b>."));
        assert!(page.body.contains(" data-draft-uploaded"));
        assert_eq!(field_of(&page, "path"), "field notes", "{text}");
        assert_eq!(field_of(&page, "tags"), "a", "{text}");
        assert_eq!(field_of(&page, "content"), content, "{text}");
        assert!(page.body.contains(left_out), "{text}: {}", page.body);
        assert_eq!(page.body.contains("Left out"), !left_out.is_empty());
    }
    let folder = server.dir.path().join("vault/joedocs/notes/Backlog");
    assert!(!folder.join("field notes.md").exists(), "nothing is stored");

    let create = async |path: &str| {
        server
            .post_form(
                "/admin/documents/JD-3/files",
                &alice,
                Some(&csrf),
                &[
                    ("uploaded", "field notes.md"),
                    ("left_out", "[\"status\",\"is the document's\"]"),
                    ("path", path),
                    ("tags", "a"),
                    ("content", "# Given\n\nEdited.\n"),
                ],
            )
            .await
    };
    for path in ["", "../up"] {
        let refused = create(path).await?;
        assert_eq!(refused.status, 400, "{path}: {}", refused.body);
        for part in [
            "From <b>field notes.md</b>.",
            "<code>status</code>",
            " data-draft-keep ",
        ] {
            assert!(refused.body.contains(part), "{path} {part}");
        }
        assert_eq!(field_of(&refused, "content"), "# Given\n\nEdited.\n");
        assert_eq!(field_of(&refused, "path"), path);
    }
    let made = create("days/field notes").await?;
    assert_eq!(made.status, 303, "{}", made.body);
    let location = made.header("location").ok_or("no location")?.to_owned();
    assert!(location.contains("&done=file-created"), "{location}");
    let stored = std::fs::read_to_string(folder.join("days/field notes.md"))?;
    assert!(stored.ends_with("---\n# Given\n\nEdited.\n"), "{stored}");
    assert!(stored.contains("- a\n"), "{stored}");
    server.stop().await
}

/// The value of each `kept` field of `page`, and of each `keep` box, with
/// whether it is ticked.
fn kept_of(page: &Reply) -> (Vec<String>, Vec<(String, bool)>) {
    let inputs = |marker: &str| -> Vec<String> {
        page.body
            .split(marker)
            .skip(1)
            .filter_map(|rest| rest.split('>').next())
            .map(str::to_owned)
            .collect()
    };
    let value = |tag: &String| {
        tag.split(" value=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("")
            .replace("&#34;", "\"")
            .replace("&#38;", "&")
            .replace("&#39;", "'")
    };
    (
        inputs(" name=\"kept\"").iter().map(value).collect(),
        inputs(" name=\"keep\"")
            .iter()
            .map(|tag| (value(tag), tag.contains(" checked")))
            .collect(),
    )
}

/// A file with every key an upload keeps, and what it does not.
const KEYED: &str = "---
title: Keyed
x_team: {team}
related_documents: [JD-3, src/main.rs]
related_plans: [JD-1]
related_ideas: []
related_issues: [JD-2]
related_reviews: [JD-9]
sources: [https://example.org/a?b=1&c=2]
repository: owner/repo
pr_reference: owner/repo#12
confidence: high
web_research_used: true
approved_by: me
approved_at: 2026-12-25
attention: Look
superseded_by: JD-1
target_version: 1.0
aliases: [Backlog]
id: JD-1
revision: 7
created_by: me
x_nested: {a: 1}
x_none:
author: me
---
Text.
";

/// An upload keeps `x_` keys and a fixed list, checked again on Create
/// (JD-159 AMD01-REQ-07).
#[tokio::test]
async fn an_upload_keeps_informative_keys() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let text = KEYED.replace("{team}", "\"a ${now} & $${client}\"");
    let keys = [
        "x_team",
        "related",
        "related_plans",
        "related_ideas",
        "related_issues",
        "related_reviews",
        "sources",
        "repository",
        "pr_reference",
        "confidence",
        "web_research_used",
    ];
    let left_out = [
        "approved_by",
        "approved_at",
        "attention",
        "superseded_by",
        "target_version",
        "aliases",
        "id",
        "revision",
        "created_by",
        "x_nested",
        "x_none",
        "author",
    ];
    for (path, create, file) in [
        (UPLOAD, "/admin/documents", "Keyed/Keyed.md"),
        (
            UPLOAD_FILE,
            "/admin/documents/JD-3/files",
            "Backlog/keyed.md",
        ),
    ] {
        let page = upload(
            &server,
            (&alice, &csrf),
            (path, "joedocs"),
            ("keyed.md", &text),
        )
        .await?;
        assert_eq!(page.status, 200, "{}", page.body);
        let (kept, boxes) = kept_of(&page);
        assert!(boxes.iter().all(|(_, ticked)| *ticked));
        let shown: Vec<&str> = boxes.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(shown, keys, "{path}");
        assert!(page.body.contains("a ${now} &#38; $${client}"));
        for key in left_out {
            assert!(
                page.body.contains(&format!("<li><code>{key}</code> ")),
                "{path} {key}"
            );
        }
        // Created without `repository`, whose box is cleared.
        let content = field_of(&page, "content");
        let mut fields = vec![
            ("uploaded", "keyed.md"),
            ("project", "joedocs"),
            ("type", "notes"),
            ("status", "draft"),
            ("title", "Keyed"),
            ("path", "keyed"),
            ("tags", ""),
            ("content", content.as_str()),
        ];
        fields.extend(kept.iter().map(|k| ("kept", k.as_str())));
        fields.extend(
            shown
                .iter()
                .filter(|k| **k != "repository")
                .map(|k| ("keep", *k)),
        );
        let made = server
            .post_form(create, &alice, Some(&csrf), &fields)
            .await?;
        assert_eq!(made.status, 303, "{path}: {}", made.body);
        let stored =
            std::fs::read_to_string(server.dir.path().join("vault/joedocs/notes").join(file))?;
        for part in [
            "x_team: a ${now} & $${client}\n",
            "related:\n- JD-3\n- src/main.rs\n",
            "sources:\n- https://example.org/a?b=1&c=2\n",
            "confidence: high\n",
            "web_research_used: true\n",
            "pr_reference: owner/repo#12\n",
        ] {
            assert!(stored.contains(part), "{path} {part}: {stored}");
        }
        for absent in ["repository:", "approved", "attention", "aliases", "author"] {
            assert!(!stored.contains(absent), "{path} {absent}: {stored}");
        }
    }
    server.stop().await
}

/// A bad value is left out with its reason, and a form changed by hand sets
/// no other key.
#[tokio::test]
async fn a_kept_key_is_checked_twice() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = upload(
        &server,
        (&alice, &csrf),
        (UPLOAD, "joedocs"),
        (
            "a.md",
            "---\nconfidence: sure\nrelated: [JD-1]\nrelated_documents: [JD-2]\nrelated_plans: [nope]\nsources: one\nx_a b: 1\ntags: {a: 1}\n---\nx",
        ),
    )
    .await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let (kept, _) = kept_of(&page);
    assert_eq!(kept, ["[\"related\",[\"JD-1\"]]"]);
    for part in [
        "<li><code>confidence</code> must be one of: high, medium, low",
        "<li><code>related_documents</code> is an old name of related, which the file also has",
        "<li><code>related_plans</code> must be a list of document IDs",
        "<li><code>sources</code> must be a list",
        "<li><code>x_a b</code> ",
        "<li><code>tags</code> has a value that cannot be used",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }

    let before = std::fs::read_dir(server.dir.path().join("vault/joedocs/notes"))?.count();
    let documents = [
        ("project", "joedocs"),
        ("type", "notes"),
        ("status", "draft"),
        ("title", "By hand"),
    ];
    for (kept, key, why) in [
        (
            "[\"approved_by\",\"me\"]",
            "approved_by",
            "is not a key an upload keeps",
        ),
        (
            "[\"attention\",\"Look\"]",
            "attention",
            "is not a key an upload keeps",
        ),
        (
            "[\"aliases\",[\"Backlog\"]]",
            "aliases",
            "is not a key an upload keeps",
        ),
        ("[\"id\",\"JD-1\"]", "id", "is set by JoeDocs"),
        ("[\"status\",\"done\"]", "status", "is set by JoeDocs"),
        ("[\"confidence\",\"sure\"]", "confidence", "must be one of"),
        ("[\"x_deep\",{\"a\":1}]", "x_deep", ""),
    ] {
        for (address, extra) in [
            ("/admin/documents", &documents[..]),
            ("/admin/documents/JD-3/files", &[("path", "by-hand")][..]),
        ] {
            let mut fields = vec![
                ("uploaded", "a.md"),
                ("kept", kept),
                ("keep", key),
                ("content", "Typed."),
                ("tags", ""),
            ];
            fields.extend(extra);
            let page = server
                .post_form(address, &alice, Some(&csrf), &fields)
                .await?;
            assert_eq!(page.status, 400, "{address} {kept}: {}", page.body);
            assert!(
                page.body.contains(&format!("&#34;{key}&#34; {why}")),
                "{address} {kept}: {}",
                page.body
            );
            assert_eq!(field_of(&page, "content"), "Typed.");
            assert_eq!(kept_of(&page).1, [(key.to_owned(), true)]);
            // A cleared box is kept cleared, and its key is not looked at.
            fields.retain(|(name, _)| *name != "keep");
            fields.retain(|(name, _)| !matches!(*name, "title" | "path"));
            let page = server
                .post_form(address, &alice, Some(&csrf), &fields)
                .await?;
            assert_eq!(page.status, 400, "{address} {kept}");
            assert!(!page.body.contains(&format!("&#34;{key}&#34; {why}")));
            assert_eq!(kept_of(&page).1, [(key.to_owned(), false)]);
        }
    }
    assert_eq!(
        std::fs::read_dir(server.dir.path().join("vault/joedocs/notes"))?.count(),
        before
    );
    // Without an upload the page shows none of this.
    let plain = server.get("/admin/documents/new", Some(&alice)).await?;
    assert!(!plain.body.contains("kept-keys") && !plain.body.contains("left-out"));
    server.stop().await
}

// --- JD-159 STEP-08: resolving an attention flag with a comment -------------

/// A flag with characters HTML must escape.
const FLAG: &str = "Pick <one>: \"A\" & B?";
const FLAG_HTML: &str = "Pick &#60;one&#62;: &#34;A&#34; &#38; B?";
const RESOLVE: &str = "/admin/documents/JD-1/resolve-attention";

/// Sets document `id`'s flag to `text`, or removes it.
fn set_attention(store: &mut Store, id: &str, text: Option<&str>) -> TestResult<()> {
    let mut set = joedocs::document::front_matter::Fields::new();
    let mut remove = Vec::new();
    match text {
        Some(text) => {
            set.insert("attention".to_owned(), text.into());
        }
        None => remove.push("attention".to_owned()),
    }
    let agent = joedocs::store::Actor::new("laptop-key", "claude-code").with_key("key-1");
    store.change_front_matter(&agent, id, &set, &remove, None)?;
    Ok(())
}

/// The server's store opened beside it, as another program writes.
fn beside(server: &Server) -> TestResult<Store> {
    let paths = joedocs::store::Paths {
        home: server.dir.path().join("vault"),
        state_dir: server.dir.path().join("state"),
    };
    Ok(Store::open(
        paths.clone(),
        joedocs::store::Settings::from_config(&Config::default()),
        Box::new(joedocs::history::GitCli::new(paths.git_dir(), &paths.home)),
        Arc::new(joedocs::clock::SystemClock),
    )?)
}

/// [`comments_server`] with JD-1, a plan, flagged.
async fn attention_server(edit: impl FnOnce(&mut Config)) -> TestResult<(Server, String, String)> {
    start_with_two_users_configured(edit, |store| {
        comments_fixture(store)?;
        set_attention(store, "JD-1", Some(FLAG))
    })
    .await
}

#[tokio::test]
async fn attention_shows_on_the_document_page() -> TestResult<()> {
    // Whatever may be edited here: a plan's flag is resolved too (D-06).
    let (server, alice_initial, _) = attention_server(|config| {
        config.documents.editable_types = Vec::new();
    })
    .await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    let notice = segment(
        &page.body,
        "<div class=\"notice warn attention-notice\"",
        "</div>",
    );
    assert!(notice.contains(FLAG_HTML), "{notice}");
    let link = format!("href=\"{RESOLVE}\">Resolve attention with comment</a>");
    assert!(notice.contains(&link), "{notice}");
    assert!(
        page.body.contains(&format!("<a role=\"menuitem\" {link}")),
        "{}",
        page.body
    );
    // Not on an older revision, nor on a document without a flag.
    for path in ["/admin/documents/JD-1?version=1", "/admin/documents/JD-2"] {
        let quiet = server.get(path, Some(&alice)).await?;
        assert_eq!(quiet.status, 200, "{path}: {}", quiet.body);
        assert!(!quiet.body.contains("attention-notice"), "{path}");
        assert!(!quiet.body.contains("resolve-attention"), "{path}");
    }
    // An admin token's session reads it, and cannot answer it.
    let token = server.login().await?;
    let page = server.get("/admin/documents/JD-1", Some(&token)).await?;
    assert!(page.body.contains("attention-notice"), "{}", page.body);
    assert!(!page.body.contains("resolve-attention"), "{}", page.body);
    let refused = server.get(RESOLVE, Some(&token)).await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    server.stop().await
}

#[tokio::test]
async fn a_reader_sees_the_attention_and_cannot_resolve_it() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    set_attention(&mut beside(&server)?, "JD-3", Some("Which?"))?;
    for (person, (name, level)) in people.iter().zip(ROLE_PEOPLE) {
        let page = server.get("/admin/documents/JD-3", Some(&person.0)).await?;
        assert_eq!(page.status, 200, "{name}: {}", page.body);
        assert!(page.body.contains("attention-notice"), "{name}");
        assert_eq!(
            page.body.contains("resolve-attention"),
            level >= 3,
            "{name}"
        );
    }
    server.stop().await
}

#[tokio::test]
async fn attention_is_resolved_with_a_comment() -> TestResult<()> {
    let (server, alice_initial, _) = attention_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let before = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    let status = segment(&before.body, "<p class=\"doc-meta\">", "</span>").to_owned();
    let page = server.get(RESOLVE, Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(field_of(&page, "attention"), FLAG);
    assert!(
        page.body
            .contains(&format!("<form method=\"post\" action=\"{RESOLVE}\"")),
        "{}",
        page.body
    );
    for part in [
        "does not approve the document or change its status",
        "data-max-bytes=",
        "<textarea id=\"comment-text\" name=\"content\"",
        "<a class=\"button secondary\" href=\"/admin/documents/JD-1\">Cancel</a>",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    // Its draft is not the comment page's.
    let new = server
        .get("/admin/documents/JD-1/comments/new", Some(&alice))
        .await?;
    let draft = |page: &Reply| segment(&page.body, "data-draft-key=\"", "\" ").to_owned();
    assert!(
        draft(&page).contains("/resolve-attention"),
        "{}",
        draft(&page)
    );
    assert_ne!(draft(&page), draft(&new));

    let sent = server
        .post_form(
            RESOLVE,
            &alice,
            Some(&csrf),
            &[
                ("attention", FLAG),
                ("content", "Take *A*."),
                ("draft_sent", "send-1"),
            ],
        )
        .await?;
    assert_eq!(sent.status, 303, "{}", sent.body);
    let to = "/admin/documents/JD-1/comments?done=resolved&comment=4&sent=send-1";
    assert_eq!(sent.header("location"), Some(format!("{to}#c4").as_str()));
    let tab = server.get(to, Some(&alice)).await?;
    assert!(
        tab.body.contains(
            "<p class=\"notice ok\" role=\"status\">Attention resolved with comment JD-1-4.</p>"
        ),
        "{}",
        tab.body
    );
    let comment = segment(
        &tab.body,
        "<article class=\"comment\" id=\"c4\"",
        "</article>",
    );
    let mark = format!("<p class=\"comment-resolved\"><strong>Resolved:</strong> {FLAG_HTML}</p>");
    let at = comment.find(&mark).ok_or("no mark")?;
    assert!(
        at < comment.find("<em>A</em>").ok_or("no body")?,
        "{comment}"
    );
    assert_eq!(tab.body.matches("comment-resolved").count(), 1);

    let after = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert!(!after.body.contains("attention-notice"), "{}", after.body);
    assert!(after.body.contains(&status), "{status}");
    assert_eq!(
        outcomes_of(&server, "admin:documents.resolve_attention")?,
        ["ok"]
    );
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let named: String = conn.query_row(
        "SELECT document_id FROM audit_log WHERE tool = 'admin:documents.resolve_attention'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(named, "JD-1");
    server.stop().await
}

#[tokio::test]
async fn a_changed_attention_keeps_the_text_and_shows_the_flag_now() -> TestResult<()> {
    let (server, alice_initial, _) = attention_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let post = async |flag: &str, text: &str| {
        let fields = [("attention", flag), ("content", text)];
        server
            .post_form(RESOLVE, &alice, Some(&csrf), &fields)
            .await
    };
    let commits_before = commits(&server)?.len();
    let changed = post("An older flag", "Take <A>.").await?;
    assert_eq!(changed.status, 409, "{}", changed.body);
    assert!(changed.body.contains("role=\"alert\""), "{}", changed.body);
    assert!(
        changed.body.contains("Take &#60;A&#62;."),
        "{}",
        changed.body
    );
    assert_eq!(field_of(&changed, "attention"), FLAG);
    let empty = post(FLAG, " ").await?;
    assert_eq!(empty.status, 400, "{}", empty.body);
    assert_eq!(field_of(&empty, "attention"), FLAG);
    assert_eq!(commits(&server)?.len(), commits_before);

    // Gone meanwhile: the text is kept, and there is nothing to send.
    set_attention(&mut beside(&server)?, "JD-1", None)?;
    let gone = post(FLAG, "Take <A>.").await?;
    assert_eq!(gone.status, 409, "{}", gone.body);
    assert!(gone.body.contains("Take &#60;A&#62;."), "{}", gone.body);
    assert!(
        !gone.body.contains(">Resolve attention</button>"),
        "{}",
        gone.body
    );
    // Opened without a flag, the page says so and has no form.
    let page = server.get(RESOLVE, Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("JD-1 has no attention flag"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("comment-text"), "{}", page.body);
    assert_eq!(
        outcomes_of(&server, "admin:documents.resolve_attention")?,
        ["conflict", "invalid_argument", "conflict"]
    );
    server.stop().await
}

// --- JD-159 amendment 03: fixes from the first reviews ----------------------------

/// The path, revision, files and history of `id`.
fn shape_of(server: &Server, id: &str) -> TestResult<(String, u64, Vec<String>, u64)> {
    let store = beside(server)?;
    let info = store.document_info(id)?;
    Ok((
        info.path,
        info.revision,
        store
            .list_files(id, None)?
            .into_iter()
            .map(|f| f.file)
            .collect(),
        store.history(id, 1, 50)?.total,
    ))
}

/// Alice, whom the fixtures make an admin, as a `writer` from here on:
/// what only an admin may do is refused to her.
async fn alice_as_a_writer(server: &Server, initial: &str) -> TestResult<(String, String)> {
    beside(server)?.set_user_role("alice", joedocs::store::GlobalRole::Writer)?;
    let (alice, csrf, _) = signed_in_as(server, "alice", initial).await?;
    let keys = server.get("/admin/keys", Some(&alice)).await?;
    assert_eq!(keys.status, 403, "alice is still an admin: {}", keys.body);
    Ok((alice, csrf))
}

#[tokio::test]
async fn a_new_file_never_converts_a_single_file_document() -> TestResult<()> {
    let (server, alice_initial, bob_initial) = start_with_two_users_configured(
        |_| {},
        |store| {
            use joedocs::store::{Actor, NewDocument};
            fixture(store)?;
            let made = store.create(
                &Actor::new("laptop-key", "claude-code"),
                NewDocument {
                    project: "joedocs".into(),
                    title: "Legacy".into(),
                    doc_type: Some("notes".into()),
                    content: "Old.\n".into(),
                    ..NewDocument::default()
                },
            )?;
            assert_eq!(made.id, "JD-5");
            Ok(())
        },
    )
    .await?;
    let (alice, csrf) = alice_as_a_writer(&server, &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    let upload_to = "/admin/documents/JD-5/files/upload";
    let create = async || {
        server
            .post_form(
                "/admin/documents/JD-5/files",
                &alice,
                Some(&csrf),
                &[("path", "extra"), ("content", "x")],
            )
            .await
    };
    let before = shape_of(&server, "JD-5")?;
    let page = server.get("/admin/documents/JD-5", Some(&alice)).await?;
    assert!(!offers_new_file(&page, "JD-5"), "{}", page.body);
    assert!(!page.body.contains(upload_to), "{}", page.body);
    for reply in [
        server
            .get("/admin/documents/JD-5/files/new", Some(&alice))
            .await?,
        create().await?,
        upload(&server, who, (upload_to, "joedocs"), ("a.md", "x")).await?,
    ] {
        assert_eq!(reply.status, 400, "{}", reply.body);
        assert!(reply.body.contains("converts it first"), "{}", reply.body);
    }
    assert_eq!(shape_of(&server, "JD-5")?, before);

    // Converting it is an admin's, and Alice can add the file after it.
    let refused = server
        .post_form("/admin/documents/JD-5/convert", &alice, Some(&csrf), &[])
        .await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(shape_of(&server, "JD-5")?, before);
    let (bob, bobs_csrf, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    let converted = server
        .post_form("/admin/documents/JD-5/convert", &bob, Some(&bobs_csrf), &[])
        .await?;
    assert_eq!(converted.status, 303, "{}", converted.body);
    let made = create().await?;
    assert_eq!(made.status, 303, "{}", made.body);
    assert_eq!(shape_of(&server, "JD-5")?.1, before.1 + 2);
    server.stop().await
}

#[tokio::test]
async fn both_uploads_take_the_same_sizes_and_audits() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    for (to, tool) in [
        (UPLOAD, "admin:web.upload_document"),
        (UPLOAD_FILE, "admin:web.upload_file"),
    ] {
        // Over the 64 KiB of an ordinary form, as sent.
        for text in ["a".repeat(80 * 1024), "é".repeat(12 * 1024)] {
            let taken = upload(&server, who, (to, "joedocs"), ("a.md", &text)).await?;
            assert_eq!(taken.status, 200, "{to}");
            assert_eq!(field_of(&taken, "content"), text, "{to}");
        }
        let nothing: [String; 0] = [];
        assert_eq!(outcomes_of(&server, tool)?, nothing, "{to}");
        let refused = upload(&server, who, (to, "joedocs"), ("a.txt", "x")).await?;
        assert_eq!(refused.status, 400, "{to}: {}", refused.body);
        assert_eq!(outcomes_of(&server, tool)?, ["invalid_argument"], "{to}");
    }
    server.stop().await
}

#[tokio::test]
async fn an_upload_is_measured_whole_as_the_dialog_does() -> TestResult<()> {
    const LIMIT: usize = 2000;
    let (server, alice_initial, _) =
        start_with_two_users_configured(|c| c.server.max_document_bytes = 2000, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    // Mostly front matter, many lines, `extra` bytes over the limit.
    let file = |extra: usize| {
        let head = "---\ntitle: T\nx_a: b\n".to_owned() + &"# comment\n".repeat(150);
        let tail = "---\nText\n";
        let filler = LIMIT + extra - head.len() - tail.len() - 1;
        let text = format!("{head}{}\n{tail}", "#".repeat(filler));
        assert_eq!(text.len(), LIMIT + extra);
        text
    };
    for to in [UPLOAD, UPLOAD_FILE] {
        for ends in ["\n", "\r\n"] {
            let at = file(0).replace('\n', ends);
            let taken = upload(&server, who, (to, "joedocs"), ("a.md", &at)).await?;
            assert_eq!(taken.status, 200, "{to}: {}", taken.body);
            let over = file(1).replace('\n', ends);
            let refused = upload(&server, who, (to, "joedocs"), ("a.md", &over)).await?;
            assert_eq!(refused.status, 400, "{to}: {}", refused.body);
            assert!(
                refused
                    .body
                    .contains("is 2001 bytes, over the limit of 2000"),
                "{to}: {}",
                refused.body
            );
        }
        // The request's own limit: four times the document's, and 64 KiB.
        let huge = "a".repeat(4 * LIMIT + 64 * 1024);
        let refused = upload(&server, who, (to, "joedocs"), ("a.md", &huge)).await?;
        assert_eq!(refused.status, 413, "{to}: {}", refused.body);
    }
    server.stop().await
}

#[tokio::test]
async fn an_unclosed_header_is_refused_and_a_rule_is_not() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    for to in [UPLOAD, UPLOAD_FILE] {
        for text in [
            "---\ntitle: x\nText",
            "---\n\ntitle: x\nText",
            "---\n# note\nstatus: draft\nText",
        ] {
            let refused = upload(&server, who, (to, "joedocs"), ("a.md", text)).await?;
            assert_eq!(refused.status, 400, "{to} {text}: {}", refused.body);
            assert!(refused.body.contains("not closed"), "{}", refused.body);
        }
        for text in [
            "---\nText",
            "---\n\n# Heading\n\nText",
            "---\n\nNote: this is text",
        ] {
            let taken = upload(&server, who, (to, "joedocs"), ("a.md", text)).await?;
            assert_eq!(taken.status, 200, "{to} {text}: {}", taken.body);
            assert_eq!(field_of(&taken, "content"), text, "{to}");
        }
    }
    server.stop().await
}

#[tokio::test]
async fn a_pin_from_a_page_of_another_set_changes_nothing() -> TestResult<()> {
    let (server, alice_initial, _) = start_with_two_users_configured(|_| {}, pins_fixture).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &alice_initial).await?;
    let who = (alice.as_str(), csrf.as_str());
    let pins = pinned(&server, who, &[1]).await?;
    let both = format!("{alice}; {pins}");
    let press = async |set: &str, project: &str| {
        let headers = format!(
            "Cookie: {both}\r\nOrigin: {}\r\nSec-Fetch-Site: same-origin\r\nHX-Request: true\r\n",
            server.origin()
        );
        server
            .send(
                "POST",
                &format!("/admin/projects/{project}/pin{set}"),
                &headers,
                &form(&[("csrf", &csrf), ("pinned", "1")]),
            )
            .await
    };
    let token = async || {
        let list = server.get("/admin/projects", Some(&both)).await?;
        let set = page_set(&list.body)?;
        // Each button sends its page's token.
        assert!(
            list.body
                .contains(&format!("hx-post=\"/admin/projects/p2/pin?set={set}\"")),
            "{}",
            list.body
        );
        TestResult::Ok(format!("?set={set}"))
    };
    let notice = |reply: &Reply| {
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert!(reply.body.contains("data-set-changed"), "{}", reply.body);
        assert!(leaves_pins(reply), "{}", reply.head);
        assert!(!reply.body.contains("nav-pin"), "{}", reply.body);
    };
    let all = token().await?;
    notice(&press("", "p2").await?);
    server
        .post_form(
            "/admin/account/sets",
            &alice,
            Some(&csrf),
            &[("name", "Work"), ("project", "p2")],
        )
        .await?;
    let account = server.get("/admin/account", Some(&alice)).await?;
    let id = set_ids(&account.body).pop().ok_or("no set")?;
    server
        .post_form(
            "/admin/account/project-set",
            &alice,
            Some(&csrf),
            &[("set", &id), ("back", "/admin/")],
        )
        .await?;
    // Another set, then the same set with other projects.
    notice(&press(&all, "p2").await?);
    let work = token().await?;
    let changed = server
        .post_form(
            &format!("/admin/account/sets/{id}"),
            &alice,
            Some(&csrf),
            &[("name", "Work"), ("project", "p2"), ("project", "p3")],
        )
        .await?;
    assert_eq!(changed.status, 303, "{}", changed.body);
    notice(&press(&work, "p2").await?);
    // The page as it is now pins, and a plain form needs no token.
    let reply = press(&token().await?, "p2").await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(pin_titles(&reply), ["Project 2"]);
    assert!(pins_cookie(&reply).is_some());
    let plain = pin(&server, who, &pins, "p2", true).await?;
    assert_eq!(plain.status, 303, "{}", plain.body);
    server.stop().await
}

#[tokio::test]
async fn attention_is_resolved_outside_the_active_set() -> TestResult<()> {
    let (server, alice_initial, _) = attention_server(|_| {}).await?;
    let (alice, csrf) = alice_as_a_writer(&server, &alice_initial).await?;
    // An empty set covers no project.
    server
        .post_form(
            "/admin/account/sets",
            &alice,
            Some(&csrf),
            &[("name", "Nothing")],
        )
        .await?;
    let account = server.get("/admin/account", Some(&alice)).await?;
    let empty = set_ids(&account.body).pop().ok_or("no set")?;
    let switched = server
        .post_form(
            "/admin/account/project-set",
            &alice,
            Some(&csrf),
            &[("set", &empty), ("back", "/admin/")],
        )
        .await?;
    assert_eq!(switched.status, 303, "{}", switched.body);

    // The document page offers the status change and the resolution.
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body
            .contains("action=\"/admin/documents/JD-1/status\""),
        "{}",
        page.body
    );
    assert_eq!(
        page.body.matches(&format!("href=\"{RESOLVE}\"")).count(),
        2,
        "{}",
        page.body
    );
    let shown = beside(&server)?.document_info("JD-1")?;
    assert_ne!(shown.status, "review");
    let moved = server
        .post_form(
            "/admin/documents/JD-1/status",
            &alice,
            Some(&csrf),
            &[
                ("status", "review"),
                ("revision", &shown.revision.to_string()),
                ("reason", "Ready."),
            ],
        )
        .await?;
    assert_eq!(moved.status, 303, "{}", moved.body);
    assert_eq!(beside(&server)?.document_info("JD-1")?.status, "review");
    let form_page = server.get(RESOLVE, Some(&alice)).await?;
    assert_eq!(form_page.status, 200, "{}", form_page.body);
    // Its editor previews, as the comment page's does.
    let preview = server
        .post_form(
            "/admin/preview",
            &alice,
            Some(&csrf),
            &[
                ("project", "joedocs"),
                ("document", "JD-1"),
                ("content", "Take *A*."),
            ],
        )
        .await?;
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert!(preview.body.contains("<em>A</em>"), "{}", preview.body);
    let sent = server
        .post_form(
            RESOLVE,
            &alice,
            Some(&csrf),
            &[("attention", FLAG), ("content", "Take *A*.")],
        )
        .await?;
    assert_eq!(sent.status, 303, "{}", sent.body);
    let store = beside(&server)?;
    assert_eq!(store.attention_text("JD-1")?, None);
    // Editing there stays refused.
    let edit = server
        .get("/admin/documents/JD-1/edit", Some(&alice))
        .await?;
    assert_eq!(edit.status, 403, "{}", edit.body);
    server.stop().await
}

#[tokio::test]
async fn resolving_attention_keeps_its_other_refusals() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    set_attention(&mut beside(&server)?, "JD-3", Some("Which?"))?;
    let before = shape_of(&server, "JD-3")?;
    let to = "/admin/documents/JD-3/resolve-attention";
    let fields = [("attention", "Which?"), ("content", "This one.")];
    for ((cookie, csrf), (name, level)) in people.iter().zip(ROLE_PEOPLE) {
        if level >= 3 {
            continue;
        }
        for refused in [
            server.get(to, Some(cookie)).await?,
            server.post_form(to, cookie, Some(csrf), &fields).await?,
        ] {
            assert_eq!(refused.status, 403, "{name}: {}", refused.body);
        }
    }
    let token = server.login().await?;
    let csrf = server.csrf(&token).await?;
    let refused = server.post_form(to, &token, Some(&csrf), &fields).await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    // A writer the project is hidden from finds no document.
    beside(&server)?.set_project_role(
        "test",
        "joedocs",
        "will",
        Some(joedocs::store::Role::NoAccess),
    )?;
    let (will, csrf) = people.get(2).ok_or("no will")?;
    for hidden in [
        server.get(to, Some(will)).await?,
        server.post_form(to, will, Some(csrf), &fields).await?,
    ] {
        assert_eq!(hidden.status, 404, "{}", hidden.body);
        assert!(!hidden.body.contains("Which?"), "{}", hidden.body);
    }
    assert_eq!(shape_of(&server, "JD-3")?, before);
    let store = beside(&server)?;
    assert_eq!(store.attention_text("JD-3")?.as_deref(), Some("Which?"));
    server.stop().await
}
