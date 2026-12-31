//! Tests of the web interface's page scripts in real browsers: headless
//! Chrome (or Chromium) through chromedriver and headless Firefox through
//! geckodriver, driven with `WebDriver` commands (`common/webdriver.rs`).
//!
//! Each test starts `joedocs serve` on a temporary store, writes documents
//! over MCP, signs the browser in, and checks what the scripts do. They
//! are ignored by `just test` and `just ci`; `just test-browser` runs them,
//! and CI's `browser` job runs that. A failing test keeps a screenshot in
//! `target/browser-screenshots/`.

#[path = "browser/answer_cards.rs"]
mod answer_cards;
#[path = "browser/answers.rs"]
mod answers;
#[path = "browser/approvals.rs"]
mod approvals;
#[path = "browser/back.rs"]
mod back;
#[path = "common/codes.rs"]
mod codes;
#[expect(dead_code, reason = "these tests use only the MCP client helpers")]
mod common;
#[path = "browser/lights.rs"]
mod lights;
#[path = "browser/on_this_page.rs"]
mod on_this_page;
#[path = "browser/questions.rs"]
mod questions;
#[path = "browser/restore.rs"]
mod restore;
// Only this crate uses the WebDriver client, so it is not in common/mod.rs.
#[path = "common/webdriver.rs"]
mod webdriver;

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tempfile::TempDir;

use common::TestResult;
use webdriver::{
    ARROW_DOWN, ARROW_LEFT, ARROW_RIGHT, Browser, CONTROL, Driver, END, ENTER, ESCAPE, SHIFT,
    SPACE, Session,
};

/// How long a page may take to show what a test waits for.
const WAIT: Duration = Duration::from_secs(15);

/// A `joedocs serve` on a temporary store with the web interface on, a
/// project `demo`, a write key for it and an admin token; stopped when
/// dropped.
struct Server {
    child: Child,
    dir: TempDir,
    /// `http://127.0.0.1:<port>`.
    base: String,
    key: String,
    admin_token: String,
    totp_secret: Vec<u8>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `joedocs` with a clean environment pointed at the store in `dir`.
fn joedocs(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_joedocs"));
    cmd.env_clear()
        .env("HOME", dir)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("JOEDOCS__STORAGE__HOME", dir.join("vault"))
        .env("JOEDOCS__STORAGE__STATE_DIR", dir.join("state"))
        .env("JOEDOCS__SERVER__BIND", "127.0.0.1:0")
        .env("JOEDOCS__ADMIN__ENABLED", "true")
        .env("JOEDOCS__ADMIN__WEB_UI", "true")
        .current_dir(dir);
    if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", profile);
    }
    cmd
}

/// What `joedocs <args>` prints on the store in `dir`.
fn cli(dir: &Path, args: &[&str]) -> TestResult<String> {
    let output = joedocs(dir).args(args).output()?;
    if !output.status.success() {
        return Err(format!(
            "joedocs {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The last line of `text`: the token `key create` and `admin-token
/// create` print.
fn last_line(text: &str) -> TestResult<String> {
    Ok(text.lines().last().ok_or("no output")?.trim().to_owned())
}

impl Server {
    /// Starts the server with `env` added to its environment (such as
    /// configuration overrides).
    async fn start(env: &[(&str, &str)]) -> TestResult<Self> {
        let dir = TempDir::new()?;
        cli(dir.path(), &["init"])?;
        cli(
            dir.path(),
            &["project", "add", "demo", "--key", "DEMO", "--title", "Demo"],
        )?;
        let key = last_line(&cli(
            dir.path(),
            &["key", "create", "browser", "--grant", "demo:write"],
        )?)?;
        let created = cli(dir.path(), &["admin-token", "create", "browser"])?;
        let admin_token = last_line(&created)?;
        let secret = created
            .split("secret=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .ok_or("no TOTP secret")?;
        let totp_secret = joedocs::totp::base32_decode(secret).ok_or("bad base32")?;
        let mut child = joedocs(dir.path())
            .envs(env.iter().copied())
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        // The first line names the address; a thread reads the rest, so
        // the pipe never fills.
        let stdout = child.stdout.take().ok_or("no server output")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            if let Some(Ok(first)) = lines.next() {
                let _ = tx.send(first);
            }
            for _ in lines {}
        });
        let mut server = Self {
            child,
            dir,
            base: String::new(),
            key,
            admin_token,
            totp_secret,
        };
        let first = rx
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| "joedocs serve printed nothing")?;
        let authority = first
            .trim()
            .strip_prefix("JoeDocs MCP endpoint: http://")
            .and_then(|rest| rest.strip_suffix("/mcp"))
            .ok_or_else(|| format!("unexpected first line: {first}"))?;
        server.base = format!("http://{authority}");
        server.wait_healthy().await?;
        Ok(server)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn wait_healthy(&self) -> TestResult<()> {
        let http = webdriver::http()?;
        let started = Instant::now();
        loop {
            if let Ok(reply) = http.get(self.url("/health")).send().await
                && reply.status().is_success()
            {
                return Ok(());
            }
            if started.elapsed() > Duration::from_secs(60) {
                return Err(format!(
                    "joedocs serve never answered /health (store in {})",
                    self.dir.path().display()
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The structured result of an MCP tool call that must succeed.
    async fn mcp(&self, tool: &str, args: Value) -> TestResult<Value> {
        let client = common::connect(&self.url("/mcp"), &self.key).await?;
        let result = common::call(&client, tool, args).await;
        client.cancel().await?;
        let result = result?;
        if result.is_error == Some(true) {
            return Err(format!("{tool}: {result:?}").into());
        }
        Ok(result.structured_content.ok_or("no structured content")?)
    }

    /// Creates a document in `demo` and returns its ID.
    async fn new_document(&self, title: &str, content: &str) -> TestResult<String> {
        self.new_document_with(json!({ "title": title, "content": content }))
            .await
    }

    /// Creates a note in `demo` with the `new_document` arguments in
    /// `args`, and returns its ID.
    async fn new_document_with(&self, mut args: Value) -> TestResult<String> {
        args["project"] = json!("demo");
        args["type"] = json!("notes");
        let created = self.mcp("new_document", args).await?;
        Ok(created["document_id"]
            .as_str()
            .ok_or_else(|| format!("no id in {created}"))?
            .to_owned())
    }

    /// Writes a new revision of document `id` over revision `revision`.
    async fn update_document(&self, id: &str, revision: u64, content: &str) -> TestResult<()> {
        self.mcp(
            "update_document",
            json!({ "document_id": id, "content": content, "expected_revision": revision }),
        )
        .await?;
        Ok(())
    }

    /// The admin token's TOTP code now.
    fn code(&self) -> TestResult<String> {
        let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        Ok(joedocs::totp::code(
            &self.totp_secret,
            joedocs::totp::step_at(now),
        ))
    }
}

/// How a test's browser is opened.
#[derive(Clone, Copy)]
enum Opens {
    /// As a person's browser.
    Plain,
    /// One that prefers reduced motion.
    ReducedMotion,
    /// One whose driver does not wait for a page to load before the next
    /// command, for tests of a page that has not run its scripts yet.
    Unwaited,
}

/// A signed-in browser on a fresh server. Fields drop in order: the
/// session (and its browser), the driver, then the server.
struct Page {
    session: Session,
    _driver: Driver,
    server: Server,
}

impl Page {
    /// A signed-in browser on a fresh server with `env`.
    async fn open(browser: Browser, env: &[(&str, &str)], opens: Opens) -> TestResult<Self> {
        let server = Server::start(env).await?;
        let driver = Driver::start(browser).await?;
        let session = match opens {
            Opens::Plain => driver.session().await?,
            Opens::ReducedMotion => driver.reduced_motion_session().await?,
            Opens::Unwaited => driver.unwaited_session().await?,
        };
        session.window_size(1280, 1000).await?;
        let page = Self {
            session,
            _driver: driver,
            server,
        };
        page.sign_in().await?;
        Ok(page)
    }

    /// Signs in through the sign-in page's admin token form.
    async fn sign_in(&self) -> TestResult<()> {
        let s = &self.session;
        s.goto(&self.server.url("/admin/login")).await?;
        s.wait_across_pages(
            "the sign-in page",
            "return document.readyState === 'complete' && document.querySelector('.token-sign-in summary') !== null;",
            WAIT,
        )
        .await?;
        s.click(&s.find(".token-sign-in summary").await?).await?;
        s.type_into(&s.find("#token").await?, &self.server.admin_token)
            .await?;
        s.type_into(&s.find("#code").await?, &self.server.code()?)
            .await?;
        s.click(&s.find(".token-sign-in button[type=submit]").await?)
            .await?;
        s.wait_across_pages(
            "the Overview after signing in",
            "return location.pathname === '/admin/' && document.documentElement.classList.contains('js');",
            WAIT,
        )
        .await?;
        Ok(())
    }

    /// Opens `path` on the server and waits until `app.js` has run.
    async fn goto(&self, path: &str) -> TestResult<()> {
        self.session.goto(&self.server.url(path)).await?;
        self.session
            .wait_for(
                &format!("{path} to load"),
                "return document.readyState === 'complete' && document.documentElement.classList.contains('js');",
                WAIT,
            )
            .await?;
        Ok(())
    }

    /// A number the page's `script` returns.
    async fn number(&self, script: &str) -> TestResult<f64> {
        let value = self.session.run(script, &[]).await?;
        value
            .as_f64()
            .ok_or_else(|| format!("not a number: {value} from {script}").into())
    }
}

/// Where a failing test's screenshot goes: `target/browser-screenshots/`.
fn screenshot_path(test: &str, browser: Browser) -> PathBuf {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .map_or_else(|| PathBuf::from("target"), Path::to_path_buf);
    target
        .join("browser-screenshots")
        .join(format!("{test}-{browser}.png"))
}

/// Runs `body` on a signed-in `browser`, and keeps a screenshot when it
/// fails.
async fn in_browser(
    browser: Browser,
    test: &str,
    body: impl AsyncFnOnce(&Page) -> TestResult<()>,
) -> TestResult<()> {
    in_browser_with(browser, test, &[], body).await
}

/// As [`in_browser`], with `env` added to the server's environment.
async fn in_browser_with(
    browser: Browser,
    test: &str,
    env: &[(&str, &str)],
    body: impl AsyncFnOnce(&Page) -> TestResult<()>,
) -> TestResult<()> {
    in_browser_opened(browser, test, env, Opens::Plain, body).await
}

/// As [`in_browser`], in a browser whose driver does not wait for pages to
/// load ([`Opens::Unwaited`]).
async fn in_unwaited_browser(
    browser: Browser,
    test: &str,
    body: impl AsyncFnOnce(&Page) -> TestResult<()>,
) -> TestResult<()> {
    in_browser_opened(browser, test, &[], Opens::Unwaited, body).await
}

/// As [`in_browser_with`]; with `reduced`, in a browser that prefers
/// reduced motion.
async fn in_browser_motion(
    browser: Browser,
    test: &str,
    env: &[(&str, &str)],
    reduced: bool,
    body: impl AsyncFnOnce(&Page) -> TestResult<()>,
) -> TestResult<()> {
    let opens = if reduced {
        Opens::ReducedMotion
    } else {
        Opens::Plain
    };
    in_browser_opened(browser, test, env, opens, body).await
}

/// As [`in_browser_with`], in a browser opened as `opens` says.
async fn in_browser_opened(
    browser: Browser,
    test: &str,
    env: &[(&str, &str)],
    opens: Opens,
    body: impl AsyncFnOnce(&Page) -> TestResult<()>,
) -> TestResult<()> {
    let page = Page::open(browser, env, opens)
        .await
        .map_err(|e| format!("{browser}: could not open the page: {e}"))?;
    let Err(error) = body(&page).await else {
        return Ok(());
    };
    let path = screenshot_path(test, browser);
    let kept = match page.session.screenshot(&path).await {
        Ok(()) => format!("screenshot: {}", path.display()),
        Err(e) => format!("no screenshot: {e}"),
    };
    Err(format!("{browser}: {error} ({kept})").into())
}

/// Fails with `message` unless `condition` holds.
fn ensure(condition: bool, message: impl FnOnce() -> String) -> TestResult<()> {
    if condition {
        Ok(())
    } else {
        Err(message().into())
    }
}

// --- JD-118: the text width after a live update -----------------------------

const WIDTH_BODY: &str = "## Heading\n\nA paragraph long enough to fill the text column several times over, so that its width is the column's and not its own: the quick brown fox jumps over the lazy dog, again and again and again.\n";

/// The rendered heading's width in CSS pixels.
const HEADING_WIDTH: &str = "return document.querySelector('.markdown[data-text-width] > :is(h1, h2, h3, h4, h5, h6)').getBoundingClientRect().width;";

/// After a live update swaps a new revision into the Rendered view, the
/// text keeps `admin.web_text_width` (JD-118: it collapsed to 0 px, one
/// character per line, because `--text-width` was lost).
async fn text_width_after_a_live_update(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Width test", WIDTH_BODY).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    page.session
        .run(
            "window.joedocsSwaps = 0; document.addEventListener('joedocs:swapped', () => { window.joedocsSwaps += 1; });",
            &[],
        )
        .await?;
    let before = page.number(HEADING_WIDTH).await?;
    ensure(before > 100.0, || {
        format!("the heading is {before} px wide before the update")
    })?;
    let updated = WIDTH_BODY.replace("again and again", "again, and again");
    page.server.update_document(&id, 1, &updated).await?;
    page.session
        .wait_for(
            "joedocs:swapped after the new revision",
            "return window.joedocsSwaps > 0 && document.querySelector('[data-doc-page]').dataset.revision === '2';",
            WAIT,
        )
        .await?;
    let after = page.number(HEADING_WIDTH).await?;
    ensure((after - before).abs() < 0.5, || {
        format!("the heading was {before} px wide before the live update and {after} px after")
    })
}

/// A stand-in driver: a shell script in `dir` that counts its runs in
/// `dir/runs`, then runs `body`.
fn stand_in_driver(dir: &Path, body: &str) -> TestResult<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let script = dir.join("driver");
    let runs = dir.join("runs");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho run >> '{}'\n{body}\n", runs.display()),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(script)
}

/// How many times the stand-in driver in `dir` ran.
fn stand_in_runs(dir: &Path) -> TestResult<usize> {
    Ok(std::fs::read_to_string(dir.join("runs"))?.lines().count())
}

// JD-133: these two run in `just test`, as they need no browser.
#[tokio::test]
async fn driver_that_exits_early_says_why_and_is_retried_once() -> TestResult<()> {
    let dir = TempDir::new()?;
    let program = stand_in_driver(
        dir.path(),
        "echo 'starting up'\necho 'no browser binary found' >&2\nexit 3",
    )?;
    let Err(error) = Driver::start_program(Browser::Chrome, &program, &[], WAIT).await else {
        return Err("the stand-in driver started".into());
    };
    let message = error.to_string();
    for part in [
        "exited before reporting its port",
        "exit status: 3",
        "no browser binary found",
        "starting up",
    ] {
        ensure(message.contains(part), || {
            format!("the error has no {part:?}: {message}")
        })?;
    }
    let runs = stand_in_runs(dir.path())?;
    ensure(runs == 2, || {
        format!("the driver ran {runs} times, not twice")
    })
}

#[tokio::test]
async fn driver_that_never_reports_its_port_names_the_time_limit() -> TestResult<()> {
    let dir = TempDir::new()?;
    let program = stand_in_driver(dir.path(), "echo 'waiting'\nexec sleep 30")?;
    let limit = Duration::from_millis(500);
    let Err(error) = Driver::start_program(Browser::Firefox, &program, &[], limit).await else {
        return Err("the stand-in driver started".into());
    };
    let message = error.to_string();
    ensure(
        message.contains("did not report its port within 500ms") && message.contains("waiting"),
        || format!("the error names no time limit or output: {message}"),
    )?;
    let runs = stand_in_runs(dir.path())?;
    ensure(runs == 1, || {
        format!("a timed-out driver ran {runs} times, not once")
    })
}

/// JD-179 STEP-01: every start gives the driver a `TMPDIR` of its own, and
/// a driver that never comes up leaves none of them behind.
#[tokio::test]
async fn a_driver_that_fails_leaves_no_folder() -> TestResult<()> {
    let dir = TempDir::new()?;
    let folders = dir.path().join("folders");
    let program = stand_in_driver(
        dir.path(),
        &format!(
            "echo \"$TMPDIR\" >> '{}'\nmkdir -p \"$TMPDIR/profile/cache\"\nexit 3",
            folders.display()
        ),
    )?;
    if Driver::start_program(Browser::Chrome, &program, &[], WAIT)
        .await
        .is_ok()
    {
        return Err("the stand-in driver started".into());
    }
    let used = std::fs::read_to_string(&folders)?;
    let used: Vec<&Path> = used.lines().map(Path::new).collect();
    ensure(used.len() == 2 && used[0] != used[1], || {
        format!("not a folder of its own for each start: {used:?}")
    })?;
    for folder in used {
        ensure(folder != std::env::temp_dir(), || {
            format!("the driver ran in the shared {}", folder.display())
        })?;
        ensure(!folder.exists(), || {
            format!("{} is left behind", folder.display())
        })?;
    }
    Ok(())
}

/// The sockets in `dir` and below it.
fn sockets_in(dir: &Path) -> TestResult<Vec<PathBuf>> {
    use std::os::unix::fs::FileTypeExt as _;
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            found.extend(sockets_in(&entry.path())?);
        } else if kind.is_socket() {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// JD-179 STEP-01: what a browser writes to the temporary folder goes to
/// its driver's own, which is gone once the driver has stopped. A socket's
/// path there stays short enough for macOS.
async fn a_browser_leaves_no_folder(browser: Browser) -> TestResult<()> {
    let driver = Driver::start(browser).await?;
    let folder = driver.folder().to_path_buf();
    let session = driver.session().await?;
    session.goto("about:blank").await?;
    let written = std::fs::read_dir(&folder)?.count();
    ensure(written > 0, || {
        format!("{browser} wrote nothing to {}", folder.display())
    })?;
    let sockets = sockets_in(&folder)?;
    ensure(browser == Browser::Firefox || !sockets.is_empty(), || {
        format!("{browser} made no socket in {}", folder.display())
    })?;
    for socket in sockets {
        let length = socket.as_os_str().len();
        ensure(length < 100, || {
            format!("{} has {length} characters", socket.display())
        })?;
    }
    drop(session);
    drop(driver);
    ensure(!folder.exists(), || {
        format!("{} is left behind", folder.display())
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_leaves_no_temporary_folder() -> TestResult<()> {
    a_browser_leaves_no_folder(Browser::Chrome).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_leaves_no_temporary_folder() -> TestResult<()> {
    a_browser_leaves_no_folder(Browser::Firefox).await
}

/// JD-137 AMD01-06 (JD-139 LOW-02): a driver that closes its stdout
/// without a port and stays alive fails start-up as a timeout within the
/// limit, with its output, started once, and is killed and reaped. The
/// start runs on a thread of its own with a watchdog, so the test ends
/// even when the start hangs.
#[test]
fn driver_that_closes_its_output_and_stays_is_a_timeout() -> TestResult<()> {
    let dir = TempDir::new()?;
    let pid_file = dir.path().join("pid");
    let program = stand_in_driver(
        dir.path(),
        &format!(
            "echo $$ > '{}'\necho 'closing my output'\nexec >&-\nexec sleep 20",
            pid_file.display()
        ),
    )?;
    let limit = Duration::from_millis(500);
    let (tx, rx) = std::sync::mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|runtime| {
                runtime.block_on(async {
                    match Driver::start_program(Browser::Firefox, &program, &[], limit).await {
                        Ok(_) => Err("the stand-in driver started".to_owned()),
                        Err(error) => Ok(error.to_string()),
                    }
                })
            });
        let _ = tx.send(result);
    });
    let message = rx
        .recv_timeout(limit + Duration::from_secs(5))
        .map_err(|_| "the driver start-up hung past its time limit")??;
    ensure(started.elapsed() < limit + Duration::from_secs(3), || {
        format!("the start-up took {:?}", started.elapsed())
    })?;
    ensure(
        message.contains("did not report its port within 500ms")
            && message.contains("closing my output"),
        || format!("the error names no time limit or output: {message}"),
    )?;
    let runs = stand_in_runs(dir.path())?;
    ensure(runs == 1, || {
        format!("the driver ran {runs} times, not once")
    })?;
    let pid = std::fs::read_to_string(&pid_file)?.trim().to_owned();
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid])
        .stderr(std::process::Stdio::null())
        .status()?
        .success();
    ensure(!alive, || format!("the driver {pid} is still running"))
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_keeps_the_text_width_after_a_live_update() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "text-width",
        text_width_after_a_live_update,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_keeps_the_text_width_after_a_live_update() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "text-width",
        text_width_after_a_live_update,
    )
    .await
}

// --- The keyboard and the mouse reach the controls ---------------------------

const PRESSED: &str =
    "return document.querySelector('[data-width-toggle]').getAttribute('aria-pressed');";

/// Enter and Space, sent as `WebDriver` key actions, activate a focused
/// button, and a hover and a pointer click reach it too: the top bar's
/// width toggle.
/// JD-81 found key presses did nothing in headless Firefox; this checks
/// the driver's key actions do.
async fn keys_and_pointer_activate_a_button(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let pressed = |want: &'static str| {
        format!(
            "return document.querySelector('[data-width-toggle]').getAttribute('aria-pressed') === '{want}';"
        )
    };
    let start = page.session.run(PRESSED, &[]).await?;
    ensure(start == json!("false"), || {
        format!("the width toggle starts at aria-pressed={start}")
    })?;
    let focused = page
        .session
        .run(
            "const b = document.querySelector('[data-width-toggle]'); b.focus(); return document.activeElement === b;",
            &[],
        )
        .await?;
    ensure(focused == json!(true), || {
        "the toggle took no focus".to_owned()
    })?;
    page.session.press(ENTER).await?;
    page.session
        .wait_for("Enter to press the toggle", &pressed("true"), WAIT)
        .await?;
    page.session.press(SPACE).await?;
    page.session
        .wait_for("Space to release the toggle", &pressed("false"), WAIT)
        .await?;
    let toggle = page.session.find("[data-width-toggle]").await?;
    page.session.hover(&toggle).await?;
    page.session
        .wait_for(
            "the mouse to hover over the toggle",
            "return document.querySelector('[data-width-toggle]').matches(':hover');",
            WAIT,
        )
        .await?;
    page.session.pointer_click(&toggle).await?;
    page.session
        .wait_for(
            "a pointer click to press the toggle",
            &pressed("true"),
            WAIT,
        )
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_keys_and_pointer_activate_a_button() -> TestResult<()> {
    in_browser(Browser::Chrome, "keys", keys_and_pointer_activate_a_button).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_keys_and_pointer_activate_a_button() -> TestResult<()> {
    in_browser(Browser::Firefox, "keys", keys_and_pointer_activate_a_button).await
}

// --- JD-119: old suggestion rows cannot be followed --------------------------

/// Holds back every later suggestion request: `window.joedocsHeld` counts
/// them, and `window.joedocsRelease()` lets them go.
const HOLD_SUGGESTIONS: &str = r"
const real = window.fetch;
const held = [];
window.joedocsHeld = 0;
window.joedocsRelease = () => {
  window.fetch = real;
  for (const go of held.splice(0)) go();
};
window.fetch = (...args) => {
  if (!String(args[0]).includes('/admin/search/suggest')) return real(...args);
  window.joedocsHeld += 1;
  return new Promise((resolve, reject) => held.push(() => real(...args).then(resolve, reject)));
};
";

/// Where the window is: its path, the search words in its address, whether
/// it is still the page the test marked, and the search box's text.
const WHERE: &str = "return { path: location.pathname, q: new URLSearchParams(location.search).get('q'), marked: window.joedocsMarker === 1, text: document.getElementById('global-search')?.value ?? null };";

/// On the Overview, shows the suggestions for "Alpha" (with the document
/// `id` among them), then holds the next reply back and types " zzz", so
/// the rows shown are for the old text. Returns the old row's selector.
async fn old_rows_showing(page: &Page, id: &str) -> TestResult<String> {
    let s = &page.session;
    page.goto("/admin/").await?;
    s.run("window.joedocsMarker = 1;", &[]).await?;
    let search = s.find("#global-search").await?;
    s.type_into(&search, "Alpha").await?;
    let row = format!("#suggest-list [role=option][data-id=\"{id}\"]");
    s.wait_for(
        "the suggestions for Alpha",
        &format!(
            "const l = document.getElementById('suggest-list'); return !l.hidden && !!l.querySelector('[data-id=\"{id}\"]');"
        ),
        WAIT,
    )
    .await?;
    s.run(HOLD_SUGGESTIONS, &[]).await?;
    s.type_into(&search, " zzz").await?;
    s.wait_for(
        "the suggestion request for the new text",
        "return window.joedocsHeld > 0 && document.getElementById('global-search').value === 'Alpha zzz';",
        WAIT,
    )
    .await?;
    let shown = s
        .run(
            &format!(
                "const r = document.querySelector('{row}'); return !!r && r.checkVisibility();"
            ),
            &[],
        )
        .await?;
    ensure(shown == json!(true), || {
        "the old row is not shown while the reply is held back".to_owned()
    })?;
    Ok(row)
}

/// While the reply for the new text is held back, a click on an old row
/// opens nothing (JD-119).
async fn a_click_on_an_old_row_opens_nothing(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Alpha report", "The alpha report.\n")
        .await?;
    let row = old_rows_showing(page, &id).await?;
    let s = &page.session;
    s.click(&s.find(&row).await?).await?;
    // The reply then arrives: the list is for the new text, and the page
    // is still the Overview.
    let released = s.run("window.joedocsRelease();", &[]).await;
    let waited = s
        .wait_across_pages(
            "the reply for the new text",
            "const l = document.getElementById('suggest-list'); return location.pathname !== '/admin/' || (!!l && !l.hidden && l.textContent.includes('Alpha zzz'));",
            WAIT,
        )
        .await;
    let after = s.run(WHERE, &[]).await?;
    ensure(
        after["path"] == json!("/admin/") && after["marked"] == json!(true),
        || format!("a click on an old row opened {after}"),
    )?;
    released?;
    waited.map(|_| ())
}

/// While the reply is held back, the down arrow then Enter opens no old row:
/// the form searches the new text (JD-119).
async fn arrow_down_then_enter_opens_no_old_row(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Alpha report", "The alpha report.\n")
        .await?;
    old_rows_showing(page, &id).await?;
    page.session.press(ARROW_DOWN).await?;
    page.session.press(ENTER).await?;
    searched_the_new_text(page, "ArrowDown then Enter").await
}

/// While the reply is held back, Enter alone searches the new text.
async fn enter_alone_searches_the_new_text(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Alpha report", "The alpha report.\n")
        .await?;
    old_rows_showing(page, &id).await?;
    page.session.press(ENTER).await?;
    searched_the_new_text(page, "Enter").await
}

/// The window left the Overview for the search page, for "Alpha zzz".
async fn searched_the_new_text(page: &Page, keys: &str) -> TestResult<()> {
    page.session
        .wait_across_pages(
            &format!("{keys} to leave the Overview"),
            "return location.pathname !== '/admin/' && document.readyState === 'complete';",
            WAIT,
        )
        .await?;
    let after = page.session.run(WHERE, &[]).await?;
    ensure(
        after["path"] == json!("/admin/search") && after["q"] == json!("Alpha zzz"),
        || format!("{keys} opened {after}, not the search for 'Alpha zzz'"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_click_on_an_old_suggestion_opens_nothing() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "old-row-click",
        a_click_on_an_old_row_opens_nothing,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_click_on_an_old_suggestion_opens_nothing() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "old-row-click",
        a_click_on_an_old_row_opens_nothing,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_arrow_down_then_enter_opens_no_old_suggestion() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "old-row-keys",
        arrow_down_then_enter_opens_no_old_row,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_arrow_down_then_enter_opens_no_old_suggestion() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "old-row-keys",
        arrow_down_then_enter_opens_no_old_row,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_enter_searches_the_new_text_while_a_reply_is_held() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "held-enter",
        enter_alone_searches_the_new_text,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_enter_searches_the_new_text_while_a_reply_is_held() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "held-enter",
        enter_alone_searches_the_new_text,
    )
    .await
}

// --- JD-120: the last status chip returns the active statuses ----------------

/// Thirteen statuses, as `a_long_status_list_is_a_picker` in `tests/web.rs`:
/// more than twelve, so the Board's status filter is a picker with chips.
const THIRTEEN_STATUSES: &str = r#"["draft", "review", "approved", "in-progress", "done", "parked", "superseded", "rejected", "extra-1", "extra-2", "extra-3", "extra-4", "extra-5"]"#;

/// Ten of them active (every one but the closed ones), so more are lit by
/// default than the picker shows as chips.
const TEN_ACTIVE_STATUSES: &str = r#"["draft", "review", "approved", "in-progress", "parked", "extra-1", "extra-2", "extra-3", "extra-4", "extra-5"]"#;

/// The Board's status filter as the page shows it.
const STATUS_FILTER: &str = r#"
const group = document.querySelector('[data-filter-group="status"]');
const badge = document.querySelector('[data-filter-count]');
return {
  lit: [...group.querySelectorAll('input[name="status"]:checked')].map((i) => i.value),
  defaults: group.dataset.filterDefault.split(',').filter((v) => v),
  picker_chips: group.querySelectorAll('[data-picker-chips] .fchip').length,
  opener: group.querySelector('[data-picker-open]').firstChild.textContent,
  bar_chips: [...document.querySelectorAll('[data-filter-chips] .fchip-text')].map((c) => c.textContent),
  count: badge.hidden ? '' : badge.textContent,
  address: location.search,
  said: window.joedocsSaid || [],
};
"#;

/// Keeps everything the live region says in `window.joedocsSaid`: the
/// Board's own update can replace a note before a test reads it.
const KEEP_SAID: &str = r"
window.joedocsSaid = [];
const region = document.getElementById('live-region');
new MutationObserver(() => window.joedocsSaid.push(region.textContent))
  .observe(region, { childList: true, characterData: true, subtree: true });
";

/// The script that checks the Board has `n` statuses lit.
fn lit_statuses_are(n: usize) -> String {
    format!(
        "return document.querySelectorAll('[data-filter-group=\"status\"] input[name=\"status\"]:checked').length === {n};"
    )
}

/// Removing every status chip in the Board's picker, one by one, returns
/// the active statuses and says so (JD-120: the chip's remove button skipped
/// the back-to-default rule, leaving no status chosen). JD-128 REQ-14: the
/// default is the active statuses, no longer the open ones.
async fn the_last_status_chip_returns_the_active_statuses(page: &Page) -> TestResult<()> {
    page.server
        .new_document_with(json!({ "title": "Open work", "content": "Open.\n" }))
        .await?;
    page.server
        .new_document_with(
            json!({ "title": "Finished work", "content": "Done.\n", "status": "done" }),
        )
        .await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    let start = s.run(STATUS_FILTER, &[]).await?;
    let lit = start["lit"].as_array().map_or(0, Vec::len);
    ensure(
        lit > 6 && start["picker_chips"] == json!(6) && start["bar_chips"] == json!([]),
        || format!("the Board did not start at the active statuses in a picker: {start}"),
    )?;
    s.run(KEEP_SAID, &[]).await?;
    for removed in 1..=lit {
        let chip = s
            .find("[data-filter-group=\"status\"] [data-picker-chips] .fchip button")
            .await?;
        s.click(&chip).await?;
        if removed < lit {
            s.wait_for(
                &format!("{removed} status chips to be removed"),
                &lit_statuses_are(lit - removed),
                WAIT,
            )
            .await?;
        }
    }
    let announced = s
        .wait_for(
            "the announcement that the statuses are back to active",
            "return window.joedocsSaid.some((text) => text.includes('Statuses: back to active'));",
            WAIT,
        )
        .await;
    let end = s.run(STATUS_FILTER, &[]).await?;
    announced.map_err(|e| format!("{e}; after the last chip: {end}"))?;
    ensure(
        end["lit"] == start["lit"]
            && end["bar_chips"] == json!([])
            && end["count"] == json!("")
            && end["address"] == json!(""),
        || {
            format!(
                "after the last chip the status filter is {end}, not the active statuses {start}"
            )
        },
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_last_status_chip_returns_the_active_statuses() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "last-status-chip",
        &[
            ("JOEDOCS__DOCUMENTS__STATUSES", THIRTEEN_STATUSES),
            ("JOEDOCS__DOCUMENTS__ACTIVE_STATUSES", TEN_ACTIVE_STATUSES),
        ],
        the_last_status_chip_returns_the_active_statuses,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_last_status_chip_returns_the_active_statuses() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "last-status-chip",
        &[
            ("JOEDOCS__DOCUMENTS__STATUSES", THIRTEEN_STATUSES),
            ("JOEDOCS__DOCUMENTS__ACTIVE_STATUSES", TEN_ACTIVE_STATUSES),
        ],
        the_last_status_chip_returns_the_active_statuses,
    )
    .await
}

// --- JD-122: the link map's card, pop-up and fold ----------------------------

/// A hub note named by seven notes: the hub's map draws five of them and
/// lists the other two behind "+2 more". Returns the hub's ID.
async fn map_hub(server: &Server) -> TestResult<String> {
    let hub = server.new_document("Hub", "The hub.\n").await?;
    for n in 1..=7 {
        server
            .new_document_with(json!({
                "title": format!("Spoke {n}"),
                "content": "A spoke.\n",
                "front_matter": { "related": [hub] },
            }))
            .await?;
    }
    Ok(hub)
}

/// The ID of the one card showing, or `null`.
const CARD_SHOWING: &str = "const shown = [...document.querySelectorAll('.lm-card')].filter((c) => !c.hidden); return shown.length === 1 ? shown[0].id : (shown.length === 0 ? null : 'several');";

/// The card the first node of the wide drawing names.
const FIRST_CARD: &str = "return document.querySelector('.lm-w a.lm-node').dataset.card;";

/// The pop-up behind "+N more": `null` while hidden, else its state.
const POP_STATE: &str = r"
const pop = document.getElementById('lm-pop-in-notes');
const button = document.querySelector('.lm-w [data-pop]');
if (!pop || pop.hidden) { return null; }
const active = document.activeElement;
return {
  expanded: button.getAttribute('aria-expanded'),
  links: pop.querySelectorAll('a[href]').length,
  focus: pop.contains(active) ? (active.getAttribute('href') || active.className) : 'outside',
};";

/// The pop-up open, with focus on its first link.
const POP_OPEN: &str = r"
const pop = document.getElementById('lm-pop-in-notes');
const button = document.querySelector('.lm-w [data-pop]');
const first = pop.querySelector('a[href]');
return !pop.hidden && button.getAttribute('aria-expanded') === 'true'
  && pop.querySelectorAll('a[href]').length === 2 && document.activeElement === first;";

/// The pop-up closed.
const POP_CLOSED: &str = "return document.getElementById('lm-pop-in-notes').hidden && document.querySelector('.lm-w [data-pop]').getAttribute('aria-expanded') === 'false';";

/// Focus on the "+N more" button.
const ON_BUTTON: &str =
    "return document.activeElement === document.querySelector('.lm-w [data-pop]');";

/// Waits until the card showing is `want` (a card's ID, or null for none).
async fn card_is(page: &Page, what: &str, want: Value) -> TestResult<()> {
    let script = format!("return (() => {{ {CARD_SHOWING} }})() === {want};");
    page.session.wait_for(what, &script, WAIT).await.map(|_| ())
}

/// The map's card shows on a pointer rest, stays while the pointer is on
/// it, closes on Escape; shows on focus; and on a first tap, which then
/// does not follow the link (JD-122 AC-14).
async fn the_map_card_opens_on_hover_focus_and_tap(page: &Page) -> TestResult<()> {
    let hub = map_hub(&page.server).await?;
    page.goto(&format!("/admin/documents/{hub}")).await?;
    let first = page.session.run(FIRST_CARD, &[]).await?;
    let node = page.session.find(".lm-w a.lm-node").await?;
    // A pointer rest.
    page.session.hover(&node).await?;
    card_is(page, "the card after a pointer rest", first.clone()).await?;
    let card = page
        .session
        .find(&format!("#{}", first.as_str().unwrap_or("")))
        .await?;
    page.session.hover(&card).await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let still = page.session.run(CARD_SHOWING, &[]).await?;
    ensure(still == first, || {
        format!("the card closed under the pointer: {still}")
    })?;
    page.session.press(ESCAPE).await?;
    card_is(page, "Escape to close the card", Value::Null).await?;
    // Focus, then Escape: the card closes and focus stays on the node.
    page.session
        .run("document.querySelector('.lm-w a.lm-node').focus();", &[])
        .await?;
    card_is(page, "the card on focus", first.clone()).await?;
    page.session.press(ESCAPE).await?;
    card_is(page, "Escape to close the focused node's card", Value::Null).await?;
    let kept = page
        .session
        .run(
            "return document.activeElement === document.querySelector('.lm-w a.lm-node');",
            &[],
        )
        .await?;
    ensure(kept == json!(true), || {
        "focus left the node on Escape".to_owned()
    })?;
    page.session
        .run("document.activeElement.blur();", &[])
        .await?;
    // A first tap shows the card and stays on the page.
    let path = format!("/admin/documents/{hub}");
    page.session.tap(&node).await?;
    card_is(page, "the card on a first tap", first).await?;
    let here = page.session.run("return location.pathname;", &[]).await?;
    ensure(here == json!(path), || {
        format!("the first tap left the page for {here}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_map_card_opens_on_hover_focus_and_tap() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "map-card",
        the_map_card_opens_on_hover_focus_and_tap,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_map_card_opens_on_hover_focus_and_tap() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "map-card",
        the_map_card_opens_on_hover_focus_and_tap,
    )
    .await
}

/// JD-138 STEP-03: a document named only in another document's comment
/// is an incoming node, and its card, shown on a pointer rest, says the
/// link is in that comment.
async fn an_incoming_text_link_shows_its_card(page: &Page) -> TestResult<()> {
    let hub = page.server.new_document("Hub", "The hub.\n").await?;
    let commenter = page
        .server
        .new_document("Commenter", "Nothing yet.\n")
        .await?;
    page.server
        .mcp(
            "add_comment",
            json!({ "document_id": commenter, "content": format!("See (({hub})).") }),
        )
        .await?;
    page.goto(&format!("/admin/documents/{hub}")).await?;
    let side = page
        .session
        .run(
            "return document.querySelector('.lm-w a.lm-node').dataset.side;",
            &[],
        )
        .await?;
    ensure(side == json!("in"), || {
        format!("the commenter is drawn on side {side}, not on the left")
    })?;
    let first = page.session.run(FIRST_CARD, &[]).await?;
    let node = page.session.find(".lm-w a.lm-node").await?;
    page.session.hover(&node).await?;
    card_is(page, "the incoming node's card", first.clone()).await?;
    let text = page
        .session
        .run(
            "return document.getElementById(arguments[0]).textContent;",
            &[first],
        )
        .await?;
    let want = format!("Mentioned in the text, in comment {commenter}-1");
    ensure(text.as_str().is_some_and(|t| t.contains(&want)), || {
        format!("the card says {text}, not {want}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_incoming_text_link_shows_its_card() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "map-incoming",
        an_incoming_text_link_shows_its_card,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_incoming_text_link_shows_its_card() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "map-incoming",
        an_incoming_text_link_shows_its_card,
    )
    .await
}

/// "+N more" opens a pop-up listing the group's other documents: by a
/// click, Enter or Space; focus moves to its first link; Escape and its
/// Close button close it and give focus back; a tap elsewhere dismisses
/// it (JD-122 CHECKPOINT 1).
async fn the_more_button_opens_a_pop_up_list(page: &Page) -> TestResult<()> {
    let hub = map_hub(&page.server).await?;
    page.goto(&format!("/admin/documents/{hub}")).await?;
    let (opened, closed, on_button) = (POP_OPEN, POP_CLOSED, ON_BUTTON);
    let button = page.session.find(".lm-w [data-pop]").await?;
    // A click.
    page.session.pointer_click(&button).await?;
    page.session
        .wait_for("a click to open the pop-up", opened, WAIT)
        .await?;
    page.session.press(ESCAPE).await?;
    page.session
        .wait_for("Escape to close the pop-up", closed, WAIT)
        .await?;
    page.session
        .wait_for("focus back on the button", on_button, WAIT)
        .await?;
    // Enter, then Close.
    page.session.press(ENTER).await?;
    page.session
        .wait_for("Enter to open the pop-up", opened, WAIT)
        .await?;
    page.session
        .click(
            &page
                .session
                .find("#lm-pop-in-notes [data-pop-close]")
                .await?,
        )
        .await?;
    page.session
        .wait_for("Close to close the pop-up", closed, WAIT)
        .await?;
    page.session
        .wait_for("focus back on the button after Close", on_button, WAIT)
        .await?;
    // Space, then a tap elsewhere.
    page.session.press(SPACE).await?;
    page.session
        .wait_for("Space to open the pop-up", opened, WAIT)
        .await?;
    let same = page.session.run("return location.pathname;", &[]).await?;
    ensure(same == json!(format!("/admin/documents/{hub}")), || {
        format!("Space left the page for {same}")
    })?;
    page.session.tap(&page.session.find("h1").await?).await?;
    page.session
        .wait_for("a tap elsewhere to close the pop-up", closed, WAIT)
        .await?;
    // Its links lead to the documents.
    page.session.pointer_click(&button).await?;
    page.session
        .wait_for("the pop-up again", opened, WAIT)
        .await?;
    let href = page
        .session
        .run(
            "return document.querySelector('#lm-pop-in-notes a[href]').getAttribute('href');",
            &[],
        )
        .await?;
    page.session.press(ENTER).await?;
    let want = format!("return location.pathname === {href};");
    page.session
        .wait_across_pages("Enter on a listed document to open it", &want, WAIT)
        .await
        .map(|_| ())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_more_button_opens_a_pop_up_list() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "map-pop-up",
        the_more_button_opens_a_pop_up_list,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_more_button_opens_a_pop_up_list() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "map-pop-up",
        the_more_button_opens_a_pop_up_list,
    )
    .await
}

/// After a live update no old card stays, the card opens beside the new
/// node, and an open pop-up is open again with focus where it was
/// (JD-122 AC-15, CHECKPOINT 1).
async fn the_map_works_after_a_live_update(page: &Page) -> TestResult<()> {
    let hub = map_hub(&page.server).await?;
    page.goto(&format!("/admin/documents/{hub}")).await?;
    page.session
        .run(
            "window.joedocsSwaps = 0; document.addEventListener('joedocs:swapped', () => { window.joedocsSwaps += 1; });",
            &[],
        )
        .await?;
    // A card open, and the pop-up open with focus on its second link.
    let first = page.session.run(FIRST_CARD, &[]).await?;
    page.session
        .hover(&page.session.find(".lm-w a.lm-node").await?)
        .await?;
    card_is(page, "the card before the update", first.clone()).await?;
    page.session
        .pointer_click(&page.session.find(".lm-w [data-pop]").await?)
        .await?;
    let second = page
        .session
        .run(
            "const link = document.querySelectorAll('#lm-pop-in-notes a[href]')[1]; link.focus(); return link.getAttribute('href');",
            &[],
        )
        .await?;
    page.server
        .update_document(&hub, 1, "The hub, again.\n")
        .await?;
    page.session
        .wait_for(
            "joedocs:swapped after the new revision",
            "return window.joedocsSwaps > 0 && document.querySelector('[data-doc-page]').dataset.revision === '2';",
            WAIT,
        )
        .await?;
    let after = page.session.run(POP_STATE, &[]).await?;
    ensure(
        after == json!({ "expanded": "true", "links": 2, "focus": second }),
        || format!("the pop-up after the update: {after}, focus was on {second}"),
    )?;
    let card = page.session.run(CARD_SHOWING, &[]).await?;
    ensure(card == Value::Null, || {
        format!("a card stayed after the update: {card}")
    })?;
    page.session.press(ESCAPE).await?;
    // The card opens beside the new node.
    page.session
        .hover(&page.session.find(".lm-w a.lm-node:nth-of-type(2)").await?)
        .await?;
    let second_card = page
        .session
        .run(
            "return document.querySelectorAll('.lm-w a.lm-node')[1].dataset.card;",
            &[],
        )
        .await?;
    card_is(page, "the card on the new node", second_card).await?;
    let beside = page
        .session
        .run(
            r"const node = document.querySelectorAll('.lm-w a.lm-node')[1].getBoundingClientRect();
const card = [...document.querySelectorAll('.lm-card')].find((c) => !c.hidden).getBoundingClientRect();
return Math.abs(card.top - node.top) < 2 && card.left >= node.right;",
            &[],
        )
        .await?;
    ensure(beside == json!(true), || {
        "the card is not beside the new node".to_owned()
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_map_works_after_a_live_update() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "map-live",
        the_map_works_after_a_live_update,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_map_works_after_a_live_update() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "map-live",
        the_map_works_after_a_live_update,
    )
    .await
}

/// The map's fold is remembered across a reload, under its own key, and
/// Expand all and Collapse all leave it alone (JD-122 AC-16, D-13).
async fn the_map_fold_is_remembered(page: &Page) -> TestResult<()> {
    let hub = map_hub(&page.server).await?;
    let path = format!("/admin/documents/{hub}");
    page.goto(&path).await?;
    let open = "return document.querySelector('[data-link-map-fold]').open;";
    let first = page.session.run(open, &[]).await?;
    ensure(first == json!(true), || "the map starts folded".to_owned())?;
    page.session
        .click(&page.session.find("[data-link-map-fold] > summary").await?)
        .await?;
    page.session
        .wait_for("the fold to close", "return !document.querySelector('[data-link-map-fold]').open && localStorage.getItem('joedocs-link-map') === 'closed';", WAIT)
        .await?;
    page.goto(&path).await?;
    let reloaded = page.session.run(open, &[]).await?;
    ensure(reloaded == json!(false), || {
        "the fold opened again after a reload".to_owned()
    })?;
    page.session
        .click(&page.session.find("[data-folds=\"open\"]").await?)
        .await?;
    let after_expand = page.session.run(open, &[]).await?;
    ensure(after_expand == json!(false), || {
        "Expand all opened the map".to_owned()
    })?;
    page.session
        .click(&page.session.find("[data-link-map-fold] > summary").await?)
        .await?;
    page.session
        .click(&page.session.find("[data-folds=\"close\"]").await?)
        .await?;
    let after_collapse = page.session.run(open, &[]).await?;
    ensure(after_collapse == json!(true), || {
        "Collapse all folded the map".to_owned()
    })?;
    page.goto(&path).await?;
    let last = page.session.run(open, &[]).await?;
    ensure(last == json!(true), || {
        "the open fold was not remembered".to_owned()
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_map_fold_is_remembered() -> TestResult<()> {
    in_browser(Browser::Chrome, "map-fold", the_map_fold_is_remembered).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_map_fold_is_remembered() -> TestResult<()> {
    in_browser(Browser::Firefox, "map-fold", the_map_fold_is_remembered).await
}

// --- JD-128 STEP-07: Change status on the document page ----------------------

/// The page's session, signed out of the admin token and signed in as a
/// new user, `alice`, through the first sign-in's setup page.
async fn sign_in_as_a_user(page: &Page) -> TestResult<()> {
    sign_in_as(page, "alice").await
}

/// [`sign_in_as_a_user`] as a new user called `name`.
async fn sign_in_as(page: &Page, name: &str) -> TestResult<()> {
    sign_in_with_secret(page, name).await.map(|_| ())
}

/// [`sign_in_as`], giving the user's authenticator secret.
async fn sign_in_with_secret(page: &Page, name: &str) -> TestResult<Vec<u8>> {
    let created = cli(page.server.dir.path(), &["user", "create", name])?;
    let initial = last_line(&created)?;
    let s = &page.session;
    s.run(
        "document.querySelector('form[action=\"/admin/logout\"]').submit();",
        &[],
    )
    .await?;
    s.wait_across_pages(
        "the sign-in page after signing out",
        "return location.pathname === '/admin/login' && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    s.type_into(&s.find("#user").await?, name).await?;
    s.type_into(&s.find("#password").await?, &initial).await?;
    s.click(
        &s.find("form[action=\"/admin/sign-in\"] button[type=submit]")
            .await?,
    )
    .await?;
    let secret = s
        .wait_across_pages(
            "the setup page",
            "const el = document.getElementById('totp-secret'); return el ? el.textContent.trim() : false;",
            WAIT,
        )
        .await?;
    let secret = joedocs::totp::base32_decode(secret.as_str().ok_or("no secret text")?)
        .ok_or("bad base32")?;
    let password = "correct horse battery staple";
    s.type_into(&s.find("#password").await?, password).await?;
    s.type_into(&s.find("#password-again").await?, password)
        .await?;
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let code = joedocs::totp::code(&secret, joedocs::totp::step_at(now));
    s.type_into(&s.find("#code").await?, &code).await?;
    s.click(
        &s.find("form[action=\"/admin/setup\"] button[type=submit]")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "the Overview after the first sign-in",
        "return location.pathname === '/admin/' && document.documentElement.classList.contains('js');",
        WAIT,
    )
    .await?;
    Ok(secret)
}

/// Whether the Change status dialog is open.
const STATUS_DIALOG_OPEN: &str = "return document.getElementById('status-dialog').open;";

/// Opens the Change status dialog from the Actions menu.
async fn open_status_dialog(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(
        &s.find("[commandfor=\"status-dialog\"][role=\"menuitem\"]")
            .await?,
    )
    .await?;
    s.wait_for("the Change status dialog to open", STATUS_DIALOG_OPEN, WAIT)
        .await?;
    Ok(())
}

/// A signed-in user changes a document's status from its page: the dialog
/// offers only the allowed statuses, Escape cancels it, and Enter in the
/// reason saves the change.
async fn change_status_from_the_document_page(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    sign_in_as_a_user(page).await?;
    let path = format!("/admin/documents/{id}");
    page.goto(&path).await?;
    open_status_dialog(page).await?;
    let offered = page
        .session
        .run(
            "return [...document.querySelectorAll('#status-to option')].map(o => o.value).join(',');",
            &[],
        )
        .await?;
    ensure(offered == json!("review,approved,rejected,parked"), || {
        format!("the dialog offered {offered}")
    })?;
    page.session.press(ESCAPE).await?;
    page.session
        .wait_for(
            "Escape to close the dialog",
            "return !document.getElementById('status-dialog').open;",
            WAIT,
        )
        .await?;
    open_status_dialog(page).await?;
    page.session
        .run(
            "document.getElementById('status-to').value = 'approved';",
            &[],
        )
        .await?;
    let reason = page.session.find("#status-reason").await?;
    page.session.type_into(&reason, "Reviewed").await?;
    page.session.press(ENTER).await?;
    page.session
        .wait_across_pages(
            "the page after the change",
            "return location.search === '?done=status' && document.querySelector('.doc-meta .badge').textContent.trim() === 'approved';",
            WAIT,
        )
        .await?;
    let notice = page
        .session
        .run(
            "return document.querySelector('.notice.ok').textContent.trim();",
            &[],
        )
        .await?;
    ensure(
        notice
            .as_str()
            .is_some_and(|n| n.starts_with(&format!("Changed the status of {id} to approved"))),
        || format!("the notice read {notice}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_change_status_from_the_document_page() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "change-status",
        &[("JOEDOCS__STATUS_WORKFLOW__ENABLED", "true")],
        change_status_from_the_document_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_change_status_from_the_document_page() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "change-status",
        &[("JOEDOCS__STATUS_WORKFLOW__ENABLED", "true")],
        change_status_from_the_document_page,
    )
    .await
}

// --- JD-156 STEP-05: Change status with the workflow off ----------------------

/// With the status workflow off (the default), by keyboard alone: the
/// Actions menu opens the dialog with the statuses a draft may go to,
/// Escape cancels it with the focus back on the menu's button, and Enter in
/// the reason saves the change.
async fn change_status_with_the_workflow_off(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let s = &page.session;
    s.run(
        "document.getElementById('doc-actions-button').focus();",
        &[],
    )
    .await?;
    // Down to Change status, however many items the menu has before it.
    let open = async || -> TestResult<()> {
        s.press(ENTER).await?;
        s.wait_for(
            "the Actions menu, its first item focused",
            "return document.activeElement.getAttribute('role') === 'menuitem';",
            WAIT,
        )
        .await?;
        for _ in 0..12 {
            let there = s
                .run(
                    "return document.activeElement.getAttribute('commandfor') === 'status-dialog';",
                    &[],
                )
                .await?;
            if there == json!(true) {
                break;
            }
            s.press(ARROW_DOWN).await?;
        }
        s.press(ENTER).await?;
        s.wait_for("the Change status dialog to open", STATUS_DIALOG_OPEN, WAIT)
            .await?;
        Ok(())
    };
    open().await?;
    let offered = s
        .run(
            "return [...document.querySelectorAll('#status-to option')].map(o => o.value);",
            &[],
        )
        .await?;
    ensure(
        offered == json!(["review", "approved", "rejected", "parked"]),
        || format!("the dialog offered {offered}"),
    )?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "Escape to close the dialog, the focus back on Actions",
        "return !document.getElementById('status-dialog').open && document.activeElement.id === 'doc-actions-button';",
        WAIT,
    )
    .await?;
    open().await?;
    s.run(
        "document.getElementById('status-to').value = 'rejected';",
        &[],
    )
    .await?;
    let reason = s.find("#status-reason").await?;
    s.type_into(&reason, "Settled by hand").await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the page after the change",
        "return location.search === '?done=status' && document.querySelector('.doc-meta .badge').textContent.trim() === 'rejected';",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_change_status_with_the_workflow_off() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "change-status-off",
        change_status_with_the_workflow_off,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_change_status_with_the_workflow_off() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "change-status-off",
        change_status_with_the_workflow_off,
    )
    .await
}

// --- JD-156 STEP-02: unstarring on the Overview ------------------------------

/// The IDs the Overview's Starred panel lists, in order.
const STARRED_IDS: &str = "[...document.querySelectorAll('.ov-starred tbody:not(.ov-filler) tr')].map(r => r.cells[0].textContent.trim())";

/// Stars `starred`, then opens `viewed`, as the signed-in user. Starring
/// alone views nothing: the reply's way back to the document is not taken.
async fn star_and_view(s: &Session, starred: &[String], viewed: &[String]) -> TestResult<()> {
    s.run(
        "window.joedocsStarred = false;
         const [starred, viewed] = arguments;
         const csrf = document.querySelector('input[name=csrf]').value;
         (async () => {
           for (const id of starred) {
             await fetch(`/admin/documents/${id}/star`, { method: 'POST', redirect: 'manual', body: new URLSearchParams({ csrf, starred: '1' }) });
           }
           for (const id of viewed) {
             await fetch(`/admin/documents/${id}`);
           }
           window.joedocsStarred = true;
         })();",
        &[json!(starred), json!(viewed)],
    )
    .await?;
    s.wait_for("the stars and views", "return window.joedocsStarred;", WAIT)
        .await?;
    Ok(())
}

/// Six starred documents: the star opens "Unstar DEMO-n?" with focus on
/// its button; Escape and a click elsewhere close it with nothing changed
/// and focus back on the star; confirming it unstars the document and
/// brings the sixth up.
async fn unstar_from_the_overview(page: &Page) -> TestResult<()> {
    let mut ids = Vec::new();
    for n in 1..=6 {
        ids.push(
            page.server
                .new_document(&format!("Starred {n}"), "Text\n")
                .await?,
        );
    }
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    star_and_view(s, &ids, &[]).await?;
    page.goto("/admin/").await?;
    let before = s.run(&format!("return {STARRED_IDS};"), &[]).await?;
    let listed = before.as_array().ok_or("no starred rows")?.clone();
    ensure(listed.len() == 5, || format!("starred: {before}"))?;
    let id = listed[0].as_str().ok_or("no ID")?.to_owned();
    let star = s.find(&format!("[popovertarget=\"unstar-{id}\"]")).await?;
    let open = format!(
        "const pop = document.getElementById('unstar-{id}');
         return pop.matches(':popover-open') && pop.contains(document.activeElement) && document.activeElement.textContent.trim() === 'Unstar';"
    );
    let closed = format!(
        "return !document.getElementById('unstar-{id}').matches(':popover-open') && document.activeElement.getAttribute('popovertarget') === 'unstar-{id}';"
    );
    s.pointer_click(&star).await?;
    s.wait_for("the question, its button focused", &open, WAIT)
        .await?;
    s.wait_for(
        "the question beside its star",
        &format!(
            "const p = document.getElementById('unstar-{id}').getBoundingClientRect();
             const b = document.querySelector('[popovertarget=\"unstar-{id}\"]').getBoundingClientRect();
             return p.left >= 0 && p.right <= innerWidth && Math.min(Math.abs(p.top - b.bottom), Math.abs(b.top - p.bottom)) < 12;"
        ),
        WAIT,
    )
    .await?;
    s.press(ESCAPE).await?;
    s.wait_for("Escape to close the question", &closed, WAIT)
        .await?;
    // By keyboard, then closed by a click on the page's heading.
    s.press(ENTER).await?;
    s.wait_for("Enter to open the question", &open, WAIT)
        .await?;
    s.pointer_click(&s.find("main h1").await?).await?;
    s.wait_for("a click elsewhere to close the question", &closed, WAIT)
        .await?;
    let after = s.run(&format!("return {STARRED_IDS};"), &[]).await?;
    ensure(after == before, || format!("{before} became {after}"))?;

    s.press(ENTER).await?;
    s.wait_for("the question again", &open, WAIT).await?;
    s.press(ENTER).await?;
    let sixth = ids
        .iter()
        .find(|id| !listed.contains(&json!(id)))
        .ok_or("no sixth document")?;
    let mut want = listed[1..].to_vec();
    want.push(json!(sixth));
    s.wait_across_pages(
        "the Overview without the document, the sixth moved up",
        &format!(
            "return location.pathname === '/admin/' && document.readyState === 'complete' && JSON.stringify({STARRED_IDS}) === JSON.stringify({}) && !document.querySelector('.ov-starred tfoot');",
            json!(want)
        ),
        WAIT,
    )
    .await?;

    // On a phone's width it is a sheet at the window's foot, and nothing
    // scrolls sideways.
    s.window_size(390, 800).await?;
    page.goto("/admin/").await?;
    let star = s.find(".ov-starred [popovertarget]").await?;
    s.click(&star).await?;
    s.wait_for(
        "the question as a sheet",
        "const pop = document.querySelector('.confirm-pop:popover-open');
         if (!pop) { return false; }
         const r = pop.getBoundingClientRect();
         return Math.abs(r.left) < 1 && Math.abs(r.right - document.documentElement.clientWidth) < 1 && Math.abs(r.bottom - innerHeight) < 1
           && document.documentElement.scrollWidth <= document.documentElement.clientWidth;",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_unstar_from_the_overview() -> TestResult<()> {
    in_browser(Browser::Chrome, "unstar", unstar_from_the_overview).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_unstar_from_the_overview() -> TestResult<()> {
    in_browser(Browser::Firefox, "unstar", unstar_from_the_overview).await
}

/// Confirms the unstar of the document in `row` of Starred, by keyboard.
async fn unstar_row(s: &Session, row: usize) -> TestResult<()> {
    s.run(
        "document.querySelectorAll('.ov-starred .star-toggle')[arguments[0]].focus({ preventScroll: true });
         document.getElementById('live-region').textContent = '';",
        &[json!(row)],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_for(
        "the question, its button focused",
        "return document.activeElement?.closest('.confirm-pop') !== null;",
        WAIT,
    )
    .await?;
    s.press(ENTER).await
}

/// An unstar changes the two panels and nothing else (JD-156
/// AMD01-REQ-06): the same page at the same scroll, both sorts kept, the
/// focus on the star now in that row and the change announced. The last
/// star takes the panel with it.
async fn unstar_in_place(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let mut ids = Vec::new();
    for n in 1..=6 {
        let title = format!("Star {n}");
        ids.push(page.server.new_document(&title, "Text\n").await?);
    }
    sign_in_as_a_user(page).await?;
    star_and_view(s, &ids, &ids[..2]).await?;
    s.window_size(1100, 500).await?;
    page.goto("/admin/").await?;
    // By title, the starred go up and the viewed go down.
    s.run(
        "document.querySelectorAll('.ov-starred .sort-button')[1].click();
         const viewed = document.querySelectorAll('.ov-viewed .sort-button')[1];
         viewed.click(); viewed.click();
         document.querySelector('.ov-pair').scrollIntoView();
         window.joedocsHere = scrollY;",
        &[],
    )
    .await?;
    let titles = |panel: &str| {
        format!(
            "[...document.querySelectorAll('.{panel} tbody:not(.ov-filler) tr')].map(r => r.cells[1].textContent.trim().slice(5)).join()"
        )
    };
    let (starred, viewed) = (titles("ov-starred"), titles("ov-viewed"));
    let start = s
        .run(
            &format!("return [{starred}, {viewed}, window.joedocsHere > 0];"),
            &[],
        )
        .await?;
    let mut shown: Vec<&str> = start[0].as_str().ok_or("no titles")?.split(',').collect();
    let mut sixth = ["1", "2", "3", "4", "5", "6"]
        .into_iter()
        .find(|n| !shown.contains(n));
    ensure(
        shown.len() == 5 && start[1] == "2,1" && start[2] == true,
        || format!("before: {start}"),
    )?;
    for row in [1, 4, 0, 0, 1] {
        // What is left moves up, with the sixth in its place by title.
        shown.remove(row);
        shown.extend(sixth.take());
        shown.sort_unstable();
        let (want, focus) = (shown.join(","), row.min(shown.len() - 1));
        unstar_row(s, row).await?;
        s.wait_for(
            &format!("{want} starred in place"),
            &format!(
                "return {starred} === '{want}' && {viewed} === '2,1'
                   && scrollY === window.joedocsHere
                   && document.querySelector('.ov-starred th[aria-sort=ascending]')?.cellIndex === 1
                   && document.querySelector('.ov-viewed th[aria-sort=descending]')?.cellIndex === 1
                   && document.activeElement === document.querySelectorAll('.ov-starred .star-toggle')[{focus}]
                   && document.getElementById('live-region').textContent === 'Star removed';"
            ),
            WAIT,
        )
        .await?;
    }
    // A sort still cycles on, and the last star takes its panel with it.
    unstar_row(s, 0).await?;
    s.wait_for(
        "the Starred panel gone, the focus on Recently viewed",
        &format!(
            "return window.joedocsHere > 0 && !document.querySelector('.ov-starred') && {viewed} === '2,1'
               && document.activeElement?.id === 'viewed-heading'
               && document.getElementById('live-region').textContent === 'Star removed';"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

/// The last star with nothing viewed leaves no panel, and a refused unstar
/// says why in the panels' place, still on the same page.
async fn unstar_the_last_or_in_vain(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let id = page.server.new_document("Lonely", "Text\n").await?;
    sign_in_as_a_user(page).await?;
    star_and_view(s, std::slice::from_ref(&id), &[]).await?;
    page.goto("/admin/").await?;
    s.run(
        "window.joedocsHere = true;
         const form = document.querySelector('.confirm-pop form');
         form.setAttribute('hx-post', form.getAttribute('hx-post').replace(/DEMO-\\d+/, 'DEMO-999'));",
        &[],
    )
    .await?;
    unstar_row(s, 0).await?;
    s.wait_for(
        "the refusal, focused and not announced as an unstar",
        "return window.joedocsHere === true && document.querySelector('.error-page [role=alert]') !== null
           && document.activeElement?.matches('.error-page')
           && document.getElementById('live-region').textContent === '';",
        WAIT,
    )
    .await?;
    page.goto("/admin/").await?;
    let still = s.run(&format!("return {STARRED_IDS};"), &[]).await?;
    ensure(still == json!([id]), || format!("starred: {still}"))?;
    s.run("window.joedocsHere = true;", &[]).await?;
    unstar_row(s, 0).await?;
    s.wait_for(
        "no panel, the focus on the page's heading",
        "const pair = document.querySelector('.ov-pair');
         return window.joedocsHere === true && pair.offsetHeight === 0 && !pair.querySelector('section')
           && document.activeElement?.matches('main h1');",
        WAIT,
    )
    .await?;
    Ok(())
}

/// An unstar on an Overview shown under another project set changes nothing
/// (JD-156 AMD02-REQ-01): the reload notice takes the panels' place, is
/// announced once and gets the focus on Reload; "Star removed" is not said.
async fn unstar_under_another_set(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let mut ids = Vec::new();
    for n in 1..=2 {
        let title = format!("Kept {n}");
        ids.push(page.server.new_document(&title, "Text\n").await?);
    }
    sign_in_as_a_user(page).await?;
    star_and_view(s, &ids, &ids[..1]).await?;
    page.goto("/admin/").await?;
    // As another tab does: a new set with no projects, made the active one.
    s.run(
        "window.joedocsSet = '';
         const csrf = document.querySelector('input[name=csrf]').value;
         const post = (path, fields) => fetch(path, { method: 'POST', redirect: 'manual', body: new URLSearchParams({ csrf, ...fields }) });
         (async () => {
           await post('/admin/account/sets', { name: 'Nothing' });
           const account = await (await fetch('/admin/account')).text();
           const set = account.match(/action=\"\\/admin\\/account\\/sets\\/(s[0-9a-f]+)\"/)[1];
           await post('/admin/account/project-set', { set, back: '/admin/' });
           window.joedocsSet = set;
         })();",
        &[],
    )
    .await?;
    s.wait_for("the other set", "return window.joedocsSet !== '';", WAIT)
        .await?;
    // Everything said from here on.
    s.run(
        "window.joedocsSaid = [];
         const region = document.getElementById('live-region');
         new MutationObserver(() => { if (region.textContent) { window.joedocsSaid.push(region.textContent); } })
           .observe(region, { childList: true, characterData: true, subtree: true });",
        &[],
    )
    .await?;
    unstar_row(s, 0).await?;
    s.wait_for(
        "the reload notice, focused and said once",
        "return document.querySelector('.ov-pair') === null
           && document.querySelector('main [data-set-changed]') !== null
           && document.activeElement?.matches('[data-reload]')
           && JSON.stringify(window.joedocsSaid) === JSON.stringify(['Your project set changed: reload to continue.']);",
        WAIT,
    )
    .await?;
    // Reload shows the set active now; under All Projects both stars are
    // still there.
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the Overview under the other set",
        "return document.readyState === 'complete' && window.joedocsSaid === undefined && document.querySelector('.ov-starred, [data-set-changed]') === null && document.querySelector('main').dataset.projectSet.startsWith('s');",
        WAIT,
    )
    .await?;
    s.run(
        "window.joedocsAll = false;
         const csrf = document.querySelector('input[name=csrf]').value;
         fetch('/admin/account/project-set', { method: 'POST', redirect: 'manual', body: new URLSearchParams({ csrf, set: 'all', back: '/admin/' }) })
           .then(() => { window.joedocsAll = true; });",
        &[],
    )
    .await?;
    s.wait_for("All Projects", "return window.joedocsAll;", WAIT)
        .await?;
    page.goto("/admin/").await?;
    let still = s.run(&format!("return {STARRED_IDS}.sort();"), &[]).await?;
    ensure(still == json!(ids), || format!("starred: {still}"))
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_unstar_under_another_set() -> TestResult<()> {
    in_browser(Browser::Chrome, "unstar-set", unstar_under_another_set).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_unstar_under_another_set() -> TestResult<()> {
    in_browser(Browser::Firefox, "unstar-set", unstar_under_another_set).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_unstar_in_place() -> TestResult<()> {
    in_browser(Browser::Chrome, "unstar-in-place", unstar_in_place).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_unstar_in_place() -> TestResult<()> {
    in_browser(Browser::Firefox, "unstar-in-place", unstar_in_place).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_unstar_the_last_or_in_vain() -> TestResult<()> {
    in_browser(Browser::Chrome, "unstar-last", unstar_the_last_or_in_vain).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_unstar_the_last_or_in_vain() -> TestResult<()> {
    in_browser(Browser::Firefox, "unstar-last", unstar_the_last_or_in_vain).await
}

// --- JD-159 STEP-04: pinned projects -------------------------------------------

/// Pinning a project adds it to the menu under Projects without a reload,
/// keeps the focus on the button and says so; a pin over the limit says
/// which are pinned; folded, the menu shows the project's key.
async fn pin_projects(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    for n in 1..=4 {
        let (name, key, title) = (format!("p{n}"), format!("PN{n}"), format!("Project {n}"));
        cli(
            dir,
            &["project", "add", &name, "--key", &key, "--title", &title],
        )?;
    }
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto("/admin/projects").await?;
    s.run("window.joedocsSamePage = true;", &[]).await?;
    let press = async |n: u8| {
        s.run(
            "const b = document.querySelector(`[data-pin=\"p${arguments[0]}\"] button`); b.focus(); b.click();",
            &[json!(n)],
        )
        .await
    };
    for (n, pins) in [
        (3, "Project 3"),
        (1, "Project 3,Project 1"),
        (2, "Project 3,Project 1,Project 2"),
    ] {
        press(n).await?;
        s.wait_for(
            &format!("{pins} in the menu"),
            &format!(
                "return window.joedocsSamePage && [...document.querySelectorAll('#main-nav .nav-pin-title')].map(e => e.textContent).join() === '{pins}'
                   && document.activeElement?.getAttribute('aria-label') === 'Unpin Project {n}'
                   && document.getElementById('live-region').textContent === 'Pinned to the menu';"
            ),
            WAIT,
        )
        .await?;
    }
    press(4).await?;
    s.wait_for(
        "the refusal beside the button",
        "const text = document.querySelector('[data-pin=p4] .pin-message')?.textContent ?? '';
         return text.startsWith('Project 3, Project 1 and Project 2 are pinned')
           && document.getElementById('live-region').textContent === text
           && document.activeElement?.getAttribute('aria-label') === 'Pin Project 4'
           && document.querySelectorAll('#main-nav .nav-pin').length === 3;",
        WAIT,
    )
    .await?;
    press(1).await?;
    s.wait_for(
        "Project 1 out of the menu",
        "return [...document.querySelectorAll('#main-nav .nav-pin-title')].map(e => e.textContent).join() === 'Project 3,Project 2'
           && document.activeElement?.getAttribute('aria-label') === 'Pin Project 1'
           && document.getElementById('live-region').textContent === 'Unpinned';",
        WAIT,
    )
    .await?;
    // Two at once: the second waits for the cookie the first one writes.
    s.run(
        "for (const name of ['p3', 'p4']) { document.querySelector(`[data-pin=${name}] button`).click(); }",
        &[],
    )
    .await?;
    s.wait_for(
        "one unpinned and one pinned",
        "return [...document.querySelectorAll('#main-nav .nav-pin-title')].map(e => e.textContent).join() === 'Project 2,Project 4';",
        WAIT,
    )
    .await?;
    page.goto("/admin/projects/p2").await?;
    s.window_size(1100, 700).await?;
    let seen = s
        .run(
            "const keys = () => [...document.querySelectorAll('#main-nav .nav-pin-key')].map(e => e.offsetWidth > 0 ? e.textContent : '').join();
             const current = [...document.querySelectorAll('#main-nav [aria-current=page]')].map(e => e.getAttribute('href')).join();
             const open = keys();
             document.querySelector('[data-menu-toggle]').click();
             return [current, open, keys()];",
            &[],
        )
        .await?;
    ensure(
        seen == json!(["/admin/projects/p2", ",", "PN2,PN4"]),
        || format!("the menu: {seen}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_pin_projects() -> TestResult<()> {
    in_browser(Browser::Chrome, "pin-projects", pin_projects).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_pin_projects() -> TestResult<()> {
    in_browser(Browser::Firefox, "pin-projects", pin_projects).await
}

/// A pin on a page shown under another project set changes nothing (JD-159
/// AMD03-REQ-08): the reload notice takes the button's place, is said once
/// and gets the focus on Reload; the menu stays as it was.
async fn pin_under_another_set(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    for n in 1..=2 {
        let (name, key, title) = (format!("p{n}"), format!("PN{n}"), format!("Project {n}"));
        cli(
            dir,
            &["project", "add", &name, "--key", &key, "--title", &title],
        )?;
    }
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    let pins =
        "[...document.querySelectorAll('#main-nav .nav-pin-title')].map(e => e.textContent).join()";
    page.goto("/admin/projects/p1").await?;
    s.click(&s.find("[data-pin=p1] button").await?).await?;
    s.wait_for(
        "the first pin",
        &format!("return {pins} === 'Project 1';"),
        WAIT,
    )
    .await?;
    for (n, path) in [(1, "/admin/projects"), (2, "/admin/projects/p2")] {
        page.goto(path).await?;
        // As another tab does: a new set, made the active one.
        s.run(
            "window.joedocsSet = '';
             const csrf = document.querySelector('input[name=csrf]').value;
             const post = (path, fields) => fetch(path, { method: 'POST', redirect: 'manual', body: new URLSearchParams({ csrf, ...fields }) });
             (async () => {
               await post('/admin/account/sets', { name: `Set ${arguments[0]}` });
               const account = await (await fetch('/admin/account')).text();
               const sets = [...account.matchAll(/action=\"\\/admin\\/account\\/sets\\/(s[0-9a-f]+)\"/g)].map((m) => m[1]);
               const now = document.querySelector('main').dataset.projectSet;
               const set = sets.find((id) => !now.startsWith(id));
               await post('/admin/account/project-set', { set, back: '/admin/' });
               window.joedocsSet = set;
             })();
             window.joedocsSaid = [];
             const region = document.getElementById('live-region');
             new MutationObserver(() => { if (region.textContent) { window.joedocsSaid.push(region.textContent); } })
               .observe(region, { childList: true, characterData: true, subtree: true });",
            &[json!(n)],
        )
        .await?;
        s.wait_for("the other set", "return window.joedocsSet !== '';", WAIT)
            .await?;
        let before = s.run(&format!("return {pins};"), &[]).await?;
        s.run(
            "const b = document.querySelector('[data-pin=p2] button'); b.focus(); b.click();",
            &[],
        )
        .await?;
        s.wait_for(
            "the reload notice, focused and said once",
            "return document.querySelector('[data-pin=p2]') === null
               && document.querySelectorAll('main [data-set-changed]').length === 1
               && document.activeElement?.matches('[data-reload]')
               && JSON.stringify(window.joedocsSaid) === JSON.stringify(['Your project set changed: reload to continue.']);",
            WAIT,
        )
        .await?;
        let after = s
            .run(
                &format!("return [{pins}, document.documentElement.scrollWidth <= innerWidth];"),
                &[],
            )
            .await?;
        ensure(after == json!([before, true]), || {
            format!("{path}: the menu before {before}, after {after}")
        })?;
        s.press(ENTER).await?;
        s.wait_across_pages(
            "the page under the other set",
            "return document.readyState === 'complete' && window.joedocsSaid === undefined && document.querySelector('[data-pin=p2]') !== null && document.querySelector('[data-set-changed]') === null;",
            WAIT,
        )
        .await?;
    }
    // The hidden heading of the Pin column stays inside the scrolling table.
    s.window_size(390, 700).await?;
    page.goto("/admin/projects").await?;
    let fits = s
        .run(
            "return document.documentElement.scrollWidth <= innerWidth;",
            &[],
        )
        .await?;
    ensure(fits == json!(true), || {
        "the Projects page scrolls sideways at 390 px".to_owned()
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_pin_under_another_set() -> TestResult<()> {
    in_browser(Browser::Chrome, "pin-other-set", pin_under_another_set).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_pin_under_another_set() -> TestResult<()> {
    in_browser(Browser::Firefox, "pin-other-set", pin_under_another_set).await
}

// --- JD-159 STEP-05: create a file ----------------------------------------------

/// New file in the Actions menu opens its page with the path focused; what
/// is typed is kept as a draft, and Create opens the file and drops it.
async fn create_a_file(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Log", "The log.\n").await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let s = &page.session;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(&s.find("#doc-actions a[href$='/files/new']").await?)
        .await?;
    s.wait_across_pages(
        "the new file page, the path focused",
        "return location.pathname.endsWith('/files/new') && document.readyState === 'complete' && document.activeElement?.id === 'file-path';",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#file-path").await?, "days/one")
        .await?;
    s.type_into(&s.find("#document-text").await?, "Day one.")
        .await?;
    let draft =
        format!("localStorage.getItem('joedocs-draft:v2:alice:/admin/documents/{id}/files')");
    s.wait_for(
        "the draft",
        &format!("return ({draft} ?? '').includes('Day one.');"),
        WAIT,
    )
    .await?;
    s.click(&s.find(".form-actions button[type=submit]").await?)
        .await?;
    s.wait_across_pages(
        "the file's page, its draft gone",
        &format!(
            "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Created days/one')
               && document.querySelector('main').textContent.includes('Day one.') && {draft} === null;"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_create_a_file() -> TestResult<()> {
    in_browser(Browser::Chrome, "create-file", create_a_file).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_create_a_file() -> TestResult<()> {
    in_browser(Browser::Firefox, "create-file", create_a_file).await
}

// --- JD-159 AMD01-03: tags as capsules ------------------------------------------

/// The capsules, what the form sends, what is typed, whether the text entry
/// has focus, and the message below when a tag is not allowed.
const TAGS: &str = "
const entry = document.getElementById('edit-tags');
const refused = document.querySelector('.tag-refused');
return [[...document.querySelectorAll('.tag > span')].map((s) => s.textContent).join('|'),
        new FormData(entry.form).get('tags'), entry.value,
        document.activeElement === entry, refused.hidden ? '' : refused.textContent];";

async fn tags_are(page: &Page, when: &str, want: Value) -> TestResult<()> {
    let got = page.session.run(TAGS, &[]).await?;
    ensure(got == want, || format!("{when}: {got}, not {want}"))
}

/// A comma, Tab or Enter makes a capsule of the typed text, on the edit,
/// New document and New file pages; the form sends the same text as ever.
async fn tags_become_capsules(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let id = server
        .new_document_with(json!({
            "title": "Tagged", "content": "Text\n", "front_matter": { "tags": ["one", "two"] }
        }))
        .await?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto(&format!("/admin/documents/{id}/edit")).await?;
    editor_ready(page).await?;
    tags_by_keys_and_buttons(page).await?;
    tags_pasted_and_composed(page).await?;
    a_tag_that_is_not_allowed(page).await?;
    // Create, with a tag still typed: the click lands though the capsule
    // appears, and the tag is sent.
    s.type_into(&s.find("#edit-tags").await?, "last").await?;
    s.pointer_click(
        &s.find(".document-edit .form-actions button[type=submit]")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "the page after saving",
        "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Saved');",
        WAIT,
    )
    .await?;
    page.goto(&format!("/admin/documents/{id}/edit")).await?;
    editor_ready(page).await?;
    let sent = "web, a/b, c-d, x, last";
    tags_are(
        page,
        "saved",
        json!([sent.replace(", ", "|"), sent, "", false, ""]),
    )
    .await?;
    for path in [
        "/admin/documents/new?project=demo".to_owned(),
        format!("/admin/documents/{id}/files/new"),
    ] {
        page.goto(&path).await?;
        editor_ready(page).await?;
        s.type_into(&s.find("#edit-tags").await?, "web, two,")
            .await?;
        tags_are(page, &path, json!(["web|two", "web, two", "", true, ""])).await?;
    }
    Ok(())
}

/// Comma, Tab and Enter add; Backspace and a capsule's button remove.
async fn tags_by_keys_and_buttons(page: &Page) -> TestResult<()> {
    let s = &page.session;
    tags_are(
        page,
        "opened",
        json!(["one|two", "one, two", "", false, ""]),
    )
    .await?;
    s.type_into(&s.find("#edit-tags").await?, "web,").await?;
    tags_are(
        page,
        "after a comma",
        json!(["one|two|web", "one, two, web", "", true, ""]),
    )
    .await?;
    let said = s
        .run(
            "return document.getElementById('live-region').textContent;",
            &[],
        )
        .await?;
    ensure(said == json!("Tag web added"), || format!("said: {said}"))?;
    s.type_into(&s.find("#edit-tags").await?, "tab").await?;
    tags_are(
        page,
        "typed only",
        json!(["one|two|web", "one, two, web, tab", "tab", true, ""]),
    )
    .await?;
    s.press(TAB).await?;
    let four = json!(["one|two|web|tab", "one, two, web, tab", "", true, ""]);
    tags_are(page, "after Tab", four.clone()).await?;
    // Already there: not added again.
    s.type_into(&s.find("#edit-tags").await?, "web").await?;
    s.press(ENTER).await?;
    tags_are(page, "a repeated tag", four).await?;
    // Backspace in the empty entry takes the last away.
    s.press(BACKSPACE).await?;
    tags_are(
        page,
        "after Backspace",
        json!(["one|two|web", "one, two, web", "", true, ""]),
    )
    .await?;
    // A capsule's button, by keyboard and by mouse.
    s.run(
        "document.querySelector('.tag button[aria-label=\"Remove tag two\"]').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    tags_are(
        page,
        "a button pressed",
        json!(["one|web", "one, web", "", true, ""]),
    )
    .await?;
    s.pointer_click(&s.find(".tag button[aria-label='Remove tag one']").await?)
        .await?;
    tags_are(
        page,
        "a button clicked",
        json!(["web", "web", "", true, ""]),
    )
    .await?;
    Ok(())
}

async fn tags_pasted_and_composed(page: &Page) -> TestResult<()> {
    let s = &page.session;
    // A paste of several is taken whole.
    s.run(
        "const e = document.getElementById('edit-tags'); e.value = 'a/b, c-d,web'; e.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));",
        &[],
    )
    .await?;
    tags_are(
        page,
        "a paste",
        json!(["web|a/b|c-d", "web, a/b, c-d", "", true, ""]),
    )
    .await?;
    // Text being composed is left alone until it is done.
    s.run(
        "const e = document.getElementById('edit-tags'); e.value = 'x,'; e.dispatchEvent(new InputEvent('input', { bubbles: true, isComposing: true }));",
        &[],
    )
    .await?;
    tags_are(
        page,
        "composing",
        json!(["web|a/b|c-d", "web, a/b, c-d, x,", "x,", true, ""]),
    )
    .await?;
    s.run(
        "document.getElementById('edit-tags').dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));",
        &[],
    )
    .await?;
    // Tab in the empty entry moves on.
    s.press(TAB).await?;
    tags_are(
        page,
        "Tab in an empty entry",
        json!(["web|a/b|c-d|x", "web, a/b, c-d, x", "", false, ""]),
    )
    .await?;
    Ok(())
}

/// The page refuses what the server does, and does not send the form.
async fn a_tag_that_is_not_allowed(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let rule = "Not allowed: 2026. A tag is letters, digits, _, - or /, and not only digits.";
    s.type_into(&s.find("#edit-tags").await?, "2026,").await?;
    tags_are(
        page,
        "not allowed",
        json!([
            "web|a/b|c-d|x|2026",
            "web, a/b, c-d, x, 2026",
            "",
            true,
            rule
        ]),
    )
    .await?;
    let stayed = s
        .run(
            "window.stayed = true; document.querySelector('form.document-edit').requestSubmit(); return document.querySelector('.tag-bad button').getAttribute('aria-label');",
            &[],
        )
        .await?;
    ensure(stayed == json!("Remove tag 2026, not allowed"), || {
        format!("the button: {stayed}")
    })?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stayed = s
        .run(
            "return [window.stayed === true, document.querySelector('form.document-edit button[aria-busy=true]') === null];",
            &[],
        )
        .await?;
    ensure(stayed == json!([true, true]), || {
        format!("the form was sent: {stayed}")
    })?;
    s.press(BACKSPACE).await?;
    // The samples `check_tag` is tested with.
    let samples: Value = serde_json::from_str(include_str!("../src/document/tag_samples.json"))?;
    let all: Vec<&str> = ["allowed", "refused"]
        .iter()
        .flat_map(|kind| samples[*kind].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let refused = s
        .run(
            "const e = document.getElementById('edit-tags'); e.value = arguments[0].join(); e.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
             const bad = [...document.querySelectorAll('.tag-bad > span')].map((x) => x.textContent);
             for (const tag of arguments[0]) { [...document.querySelectorAll('.tag')].find((x) => x.firstChild.textContent === tag).querySelector('button').click(); }
             return bad;",
            &[json!(all)],
        )
        .await?;
    ensure(refused == samples["refused"], || {
        format!(
            "the page refuses {refused}, the server {}",
            samples["refused"]
        )
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_tags_become_capsules() -> TestResult<()> {
    in_browser(Browser::Chrome, "tag-capsules", tags_become_capsules).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_tags_become_capsules() -> TestResult<()> {
    in_browser(Browser::Firefox, "tag-capsules", tags_become_capsules).await
}

// --- JD-159 STEP-06: upload a document or a file --------------------------------

/// Upload document's dialog refuses a file it cannot send, and opens the
/// create page from one it can (JD-159 AMD01-REQ-04 to 06).
async fn upload_a_document_and_a_file(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Log", "The log.\n").await?;
    let files = tempfile::tempdir()?;
    let path = |name: &str| files.path().join(name).display().to_string();
    std::fs::write(
        path("notes.md"),
        "---\ntitle: From disk\nproject: demo\ntags: [web]\nowner: me\nx_team: docs\nsources: [https://example.org/a]\n---\nIt was **é**.\n\n```mermaid\ngraph TD; A-->B\n```\n",
    )?;
    std::fs::write(path("latin.md"), b"caf\xe9")?;
    std::fs::write(path("notes.txt"), "Text.")?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    let kept = "return JSON.parse(localStorage.getItem('joedocs-draft:v2:alice:/admin/documents?project=demo') ?? 'null')?.text === 'Kept.';";
    // A draft kept for the project the file names.
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Kept.")
        .await?;
    s.wait_for("the draft kept", kept, WAIT).await?;

    a_refused_file_stays_in_the_dialog(page, files.path()).await?;
    a_document_from_a_file(page, files.path()).await?;

    a_file_from_a_file(page, files.path(), &id).await?;
    a_file_without_a_project(page, files.path()).await?;
    Ok(())
}

/// A file that names no project previews before one is chosen, on its own
/// and side by side; choosing one resolves its wiki links (JD-159
/// AMD02-REQ-01).
async fn a_file_without_a_project(page: &Page, files: &std::path::Path) -> TestResult<()> {
    // With one project alone, the page chooses it.
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    std::fs::write(files.join("loose.md"), "It is **bold**, see [[Log]].\n")?;
    let s = &page.session;
    page.goto("/admin/documents").await?;
    s.click(&s.find("[commandfor=upload][command=show-modal]").await?)
        .await?;
    s.type_into(
        &s.find("#upload-file").await?,
        &files.join("loose.md").display().to_string(),
    )
    .await?;
    s.wait_across_pages(
        "the create page, no project chosen",
        "return document.readyState === 'complete' && document.querySelector('.uploaded')?.textContent.includes('loose.md') && document.getElementById('new-project').value === '';",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    for view in ["preview", "side"] {
        choose_view(page, view).await?;
        s.wait_for(
            &format!("the text in {view}, its wiki link unresolved"),
            "const p = document.querySelector('[data-preview]'); return !p.hidden && p.getAttribute('aria-busy') === 'false' && p.querySelector('strong')?.textContent === 'bold' && p.querySelector('.wikilink.unresolved') !== null;",
            WAIT,
        )
        .await?;
    }
    s.run(
        "const p = document.getElementById('new-project'); p.value = 'demo'; p.dispatchEvent(new Event('change', { bubbles: true }));",
        &[],
    )
    .await?;
    s.wait_for(
        "the wiki link resolved in the project chosen",
        "const p = document.querySelector('[data-preview]'); return p.querySelector('a.wikilink, a[href^=\"/admin/documents/\"]')?.textContent.includes('Log') && !p.querySelector('.unresolved');",
        WAIT,
    )
    .await?;
    Ok(())
}

async fn a_refused_file_stays_in_the_dialog(
    page: &Page,
    files: &std::path::Path,
) -> TestResult<()> {
    let s = &page.session;
    let path = |name: &str| files.join(name).display().to_string();
    // The dialog refuses a file it cannot send, and stays.
    page.goto("/admin/documents").await?;
    let open = s.find("[commandfor=upload][command=show-modal]").await?;
    s.click(&open).await?;
    for (file, why) in [
        ("latin.md", "not text in UTF-8"),
        ("notes.txt", "is not a Markdown file"),
    ] {
        s.type_into(&s.find("#upload-file").await?, &path(file))
            .await?;
        s.wait_for(
            why,
            &format!("const p = document.querySelector('[data-upload-refused]'); return !p.hidden && p.textContent.includes('{why}') && document.querySelector('#upload:modal') !== null;"),
            WAIT,
        )
        .await?;
    }
    // Escape cancels, and forgets the refusal.
    s.press("\u{e00c}").await?;
    s.wait_for(
        "the dialog shut, its button focused",
        "return !document.getElementById('upload').open && document.querySelector('[data-upload-refused]').hidden && document.activeElement.matches('[commandfor=upload]');",
        WAIT,
    )
    .await?;
    Ok(())
}

async fn a_document_from_a_file(page: &Page, files: &std::path::Path) -> TestResult<()> {
    let s = &page.session;
    let path = |name: &str| files.join(name).display().to_string();
    let kept = "return JSON.parse(localStorage.getItem('joedocs-draft:v2:alice:/admin/documents?project=demo') ?? 'null')?.text === 'Kept.';";
    // A good one opens the create page, filled in. Its text never replaces
    // the draft by itself.
    let upload = async || -> TestResult<()> {
        page.goto("/admin/documents").await?;
        s.click(&s.find("[commandfor=upload][command=show-modal]").await?)
            .await?;
        s.type_into(&s.find("#upload-file").await?, &path("notes.md"))
            .await?;
        s.wait_across_pages(
            "the create page, filled in, asking about the draft",
            "return document.readyState === 'complete' && document.querySelector('.uploaded')?.textContent.includes('notes.md')
               && document.getElementById('new-title').value === 'From disk'
               && document.getElementById('new-project').value === 'demo'
               && document.querySelector('.tag')?.textContent.includes('web')
               && document.getElementById('document-text').value.startsWith('It was **é**.')
               && !document.querySelector('[data-draft-choice]').hidden
               && document.querySelector('[data-draft-choice-project]').textContent === 'demo';",
            WAIT,
        )
        .await?;
        editor_ready(page).await?;
        s.wait_for(
            "the page starting on the notice",
            "return document.activeElement.matches('.uploaded') && scrollY === 0;",
            WAIT,
        )
        .await?;
        s.wait_for("the draft still kept", kept, WAIT).await?;
        Ok(())
    };
    upload().await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    s.wait_for(
        "the draft restored",
        "return document.getElementById('document-text').value === 'Kept.';",
        WAIT,
    )
    .await?;
    upload().await?;
    // Create waits for the choice.
    s.click(&s.find(".form-actions button[type=submit]").await?)
        .await?;
    s.wait_for(
        "the choice asked for",
        "return !document.querySelector('[data-draft-choice-ask]').hidden;",
        WAIT,
    )
    .await?;
    s.click(&s.find("[data-draft-keep-text]").await?).await?;
    s.wait_for(
        "the file's text kept as the draft",
        "return Object.keys(localStorage).some(k => k.endsWith('?project=demo') && JSON.parse(localStorage[k]).text?.startsWith('It was **é**.'));",
        WAIT,
    )
    .await?;
    // The notice's link shows them below the top bar.
    s.run("scrollTo(0, 0);", &[]).await?;
    s.click(&s.find(".uploaded a[href='#kept-keys']").await?)
        .await?;
    s.wait_for(
        "the kept keys in view, clear of the top bar",
        "const r = document.getElementById('kept-keys').getBoundingClientRect(); return scrollY > 0 && r.top >= document.querySelector('.topbar').getBoundingClientRect().bottom && r.top < innerHeight;",
        WAIT,
    )
    .await?;
    // The keys it keeps: one box cleared.
    let boxes = s
        .run(
            "return [...document.querySelectorAll('[name=keep]')].map((b) => [b.value, b.checked]);",
            &[],
        )
        .await?;
    ensure(
        boxes == json!([["x_team", true], ["sources", true]]),
        || format!("the kept keys: {boxes}"),
    )?;
    s.click(&s.find("[name=keep][value=sources]").await?)
        .await?;
    s.run("document.getElementById('new-title').value = '';", &[])
        .await?;
    s.type_into(&s.find("#new-title").await?, "My own title")
        .await?;
    s.click(&s.find(".form-actions button[type=submit]").await?)
        .await?;
    s.wait_across_pages(
        "the new document, its draft gone",
        "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Created') && document.querySelector('h1')?.textContent.includes('My own title')
           && !Object.keys(localStorage).some(k => k.endsWith('?project=demo'));",
        WAIT,
    )
    .await?;
    let properties = s
        .run("return document.querySelector('main').textContent;", &[])
        .await?;
    let shows = |text: &str| properties.as_str().is_some_and(|p| p.contains(text));
    ensure(shows("x_team") && !shows("https://example.org/a"), || {
        format!("the stored keys: {properties}")
    })?;
    Ok(())
}

/// Upload file, the same way: also after a live update of the page the
/// dialog is on, and with a draft kept for another new file.
async fn a_file_from_a_file(page: &Page, files: &std::path::Path, id: &str) -> TestResult<()> {
    let s = &page.session;
    page.goto(&format!("/admin/documents/{id}/files/new"))
        .await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Kept file.")
        .await?;
    let kept = format!(
        "return JSON.parse(localStorage.getItem('joedocs-draft:v2:alice:/admin/documents/{id}/files') ?? 'null')?.text === 'Kept file.';"
    );
    s.wait_for("the draft kept", &kept, WAIT).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(
        &s.find("#doc-actions [commandfor=upload][command=show-modal]")
            .await?,
    )
    .await?;
    s.type_into(
        &s.find("#upload-file").await?,
        &files.join("notes.md").display().to_string(),
    )
    .await?;
    s.wait_across_pages(
        "the new file page, filled in, asking about the draft",
        "return document.readyState === 'complete' && document.getElementById('file-path')?.value === 'notes'
           && document.getElementById('document-text').value.startsWith('# From disk\\n\\nIt was')
           && document.querySelector('.tag')?.textContent.includes('web')
           && document.querySelector('.left-out').textContent.includes('project')
           && !document.querySelector('[data-draft-choice]').hidden;",
        WAIT,
    )
    .await?;
    s.wait_for("the draft still kept", &kept, WAIT).await?;
    s.click(&s.find("[data-draft-keep-text]").await?).await?;
    s.click(&s.find(".form-actions button[type=submit]").await?)
        .await?;
    s.wait_across_pages(
        "the new file, its draft gone",
        "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Created notes;') && document.querySelector('main .markdown').textContent.includes('From disk')
           && !Object.keys(localStorage).some(k => k.startsWith('joedocs-draft:'));",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_upload_a_document_and_a_file() -> TestResult<()> {
    in_browser(Browser::Chrome, "upload", upload_a_document_and_a_file).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_upload_a_document_and_a_file() -> TestResult<()> {
    in_browser(Browser::Firefox, "upload", upload_a_document_and_a_file).await
}

/// The most a document may hold in `the_dialog_measures_as_the_server`.
const SMALL_LIMIT: usize = 2000;

/// `size` bytes of Markdown, each line break counted as one, with accented
/// letters and `eol` ending its lines.
fn text_of(size: usize, eol: &str) -> String {
    let mut text = "Café au lait.\n".repeat(40);
    text.push_str(&"a".repeat(size - text.len()));
    text.replace('\n', eol)
}

/// The upload dialog takes a file at the limit and refuses one a byte over
/// it, as the server measures them: a line break is one byte however the
/// file writes it, and a byte order mark none (JD-159 AMD04-REQ-01).
async fn the_dialog_measures_as_the_server(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Log", "The log.\n").await?;
    let files = tempfile::tempdir()?;
    let over = SMALL_LIMIT + 1;
    let huge = 2 * SMALL_LIMIT + 4;
    for (name, text) in [
        ("lf.md", text_of(SMALL_LIMIT, "\n")),
        ("crlf.md", text_of(SMALL_LIMIT, "\r\n")),
        ("bom.md", format!("\u{feff}{}", text_of(SMALL_LIMIT, "\n"))),
        ("lf-over.md", text_of(over, "\n")),
        ("crlf-over.md", text_of(over, "\r\n")),
        ("huge.md", text_of(huge, "\n")),
    ] {
        std::fs::write(files.path().join(name), text)?;
    }
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    let choose = async |name: &str| -> TestResult<()> {
        s.type_into(
            &s.find("#upload-file").await?,
            &files.path().join(name).display().to_string(),
        )
        .await
    };
    let of_a_document = format!("/admin/documents/{id}");
    for start in ["/admin/documents", of_a_document.as_str()] {
        let open = async || -> TestResult<()> {
            page.goto(start).await?;
            s.run("document.getElementById('upload').showModal();", &[])
                .await?;
            Ok(())
        };
        open().await?;
        for (name, size) in [
            ("lf-over.md", over),
            ("crlf-over.md", over),
            ("huge.md", huge),
        ] {
            choose(name).await?;
            s.wait_for(
                &format!("{name} refused on {start}"),
                &format!("const p = document.querySelector('[data-upload-refused]'); return !p.hidden && p.textContent === '\"{name}\" is {size} bytes, over the limit of {SMALL_LIMIT}.' && document.querySelector('#upload:modal') !== null;"),
                WAIT,
            )
            .await?;
        }
        for name in ["lf.md", "crlf.md", "bom.md"] {
            open().await?;
            choose(name).await?;
            s.wait_across_pages(
                &format!("the page opened with {name} from {start}"),
                &format!("return document.readyState === 'complete' && document.querySelector('.uploaded')?.textContent.includes('{name}') && document.getElementById('document-text').value.startsWith('Café au lait.');"),
                WAIT,
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_dialog_measures_as_the_server() -> TestResult<()> {
    let limit = [("JOEDOCS__SERVER__MAX_DOCUMENT_BYTES", "2000")];
    in_browser_with(
        Browser::Chrome,
        "upload-size",
        &limit,
        the_dialog_measures_as_the_server,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_dialog_measures_as_the_server() -> TestResult<()> {
    let limit = [("JOEDOCS__SERVER__MAX_DOCUMENT_BYTES", "2000")];
    in_browser_with(
        Browser::Firefox,
        "upload-size",
        &limit,
        the_dialog_measures_as_the_server,
    )
    .await
}

// --- JD-156 STEP-03: Needs attention sorts by when -----------------------------

/// The Updated column orders by time: as text, "1 h" and "20 min" would
/// come before "2 d".
async fn needs_attention_sorts_by_time(page: &Page) -> TestResult<()> {
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let db = server_db(page)?;
    let mut ids = Vec::new();
    for (title, before) in [
        ("Hour", 3_700),
        ("Days", 2 * 86_400 + 100),
        ("Minutes", 1_230),
    ] {
        let id = page
            .server
            .new_document_with(json!({
                "title": title, "content": "Text\n", "front_matter": { "attention": "Decide" }
            }))
            .await?;
        let at = joedocs::clock::format_timestamp(jiff::Timestamp::from_second(now - before)?);
        db.execute(
            "UPDATE documents SET updated_at = ?1 WHERE id = ?2",
            [&at, &id],
        )?;
        ids.push(id);
    }
    drop(db);
    page.goto("/admin/").await?;
    let rows = "return [...document.querySelectorAll('.ov-attention tbody tr')].map(r => r.cells[5].textContent.trim()).join();";
    let sort = page
        .session
        .find(".ov-attention th:last-child .sort-button")
        .await?;
    for (order, want) in [
        ("ascending", "2 d,1 h,20 min"),
        ("descending", "20 min,1 h,2 d"),
    ] {
        page.session.click(&sort).await?;
        let got = page.session.run(rows, &[]).await?;
        ensure(got == json!(want), || {
            format!("Updated, {order}: {got}, not {want}")
        })?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_needs_attention_sorts_by_time() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "attention-sort",
        needs_attention_sorts_by_time,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_needs_attention_sorts_by_time() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "attention-sort",
        needs_attention_sorts_by_time,
    )
    .await
}

// --- JD-164 STEP-06: quick links to headings ---------------------------------

/// A quick link to a heading opens the document or the file with that
/// heading under the top bar, for each way of naming one; one that names
/// no heading opens the document at its top, and says so (D-18).
async fn a_quick_link_opens_its_heading(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let mut content = String::from("# The plan\n\n");
    for n in 1..=40 {
        writeln!(content, "## STEP-{n:02} - Part {n}\n\nText of part {n}.\n")?;
        if n % 20 == 10 {
            writeln!(content, "## Notes\n\nNotes on {n}.\n")?;
        }
    }
    let target = server.new_document("Long plan", &content).await?;
    server
        .mcp(
            "new_document_file",
            json!({ "document_id": target, "file": "amendments/01-more", "content": content, "expected_revision": 1 }),
        )
        .await?;
    let cases = [
        (
            "#step-30 - part 30",
            "#h-step-30-part-30",
            "STEP-30 - Part 30",
        ),
        ("#STEP-25", "#h-step-25-part-25", "STEP-25 - Part 25"),
        ("#notes-2", "#h-notes-2", "Notes"),
        (
            "/amendments/01-more#STEP-28",
            "#h-step-28-part-28",
            "STEP-28 - Part 28",
        ),
        (
            "r1#STEP-22 - Part 22",
            "#h-step-22-part-22",
            "STEP-22 - Part 22",
        ),
        ("#Nowhere", "", "The plan"),
    ];
    let mut links = String::new();
    for (written, _, _) in &cases {
        writeln!(links, "(({target}{written}))\n")?;
    }
    let id = server.new_document("Links", &links).await?;
    let s = &page.session;
    s.window_size(1280, 800).await?;
    for (n, (written, hash, heading)) in cases.iter().enumerate() {
        page.goto(&format!("/admin/documents/{id}")).await?;
        let link = s
            .find(&format!(".markdown p:nth-of-type({}) a.quicklink", n + 1))
            .await?;
        s.click(&link).await?;
        s.wait_for(
            &format!("{written} to open at its heading"),
            &format!(
                "const bar = document.querySelector('.topbar').getBoundingClientRect().bottom;
                 const seen = [...document.querySelectorAll('.markdown :is(h2, h3)')]
                   .find((h) => h.getBoundingClientRect().top >= bar);
                 return location.pathname === '/admin/documents/{target}' && location.hash === '{hash}'
                   && seen?.textContent.trim() === '{heading}'
                   && ({} ? scrollY === 0 : seen.getBoundingClientRect().top < innerHeight / 2);",
                hash.is_empty()
            ),
            WAIT,
        )
        .await?;
    }
    // The address a link outside the reader's project set has, which names
    // only what was written, opens there too (D-21).
    page.goto(&format!("/admin/documents/{target}?open=%23STEP-25"))
        .await?;
    s.wait_for(
        "the heading, from the written link",
        &format!(
            "const bar = document.querySelector('.topbar').getBoundingClientRect().bottom;
             const top = document.getElementById('h-step-25-part-25').getBoundingClientRect().top;
             return location.search === '' && location.hash === '#h-step-25-part-25'
               && location.pathname === '/admin/documents/{target}' && top >= bar && top < innerHeight / 2;"
        ),
        WAIT,
    )
    .await?;
    // The one with no such heading looks unlike the others, and says why.
    page.goto(&format!("/admin/documents/{id}")).await?;
    let marked = s
        .run(
            "const [good, bad] = [1, 6].map((n) => document.querySelector(`.markdown p:nth-of-type(${n}) a.quicklink`));
             return { title: bad.title, differs: getComputedStyle(good).color !== getComputedStyle(bad).color };",
            &[],
        )
        .await?;
    ensure(
        marked == json!({ "title": format!("{target} has no heading Nowhere"), "differs": true }),
        || format!("the link to no heading: {marked}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_quick_link_opens_its_heading() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "quick-link-heading",
        a_quick_link_opens_its_heading,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_quick_link_opens_its_heading() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "quick-link-heading",
        a_quick_link_opens_its_heading,
    )
    .await
}

// --- JD-164 STEP-09: quick links in the search box ----------------------------

/// A quick link typed in the top bar opens the file it names with Enter,
/// its first suggestion; the last suggestion lists what links to it, and so
/// does typing it on the Search page.
async fn a_quick_link_typed_in_search_opens_and_lists(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let plan = server
        .mcp(
            "new_document",
            json!({ "project": "demo", "type": "plans", "title": "Search plan", "content": "The plan.\n",
                    "front_matter": { "planner_model": "unknown" } }),
        )
        .await?;
    let target = plan["document_id"].as_str().ok_or("no id")?.to_owned();
    server
        .mcp(
            "new_document_file",
            json!({ "document_id": target, "file": "amendments/01-fixes", "content": "# The fixes\n",
                    "front_matter": { "planner_model": "unknown" }, "expected_revision": 1 }),
        )
        .await?;
    let link = format!("(({target}/AMD01))");
    let source = server
        .new_document("Links", &format!("See {link}.\n"))
        .await?;
    let s = &page.session;
    let suggested = format!(
        "const l = document.getElementById('suggest-list'); const rows = [...l.querySelectorAll('[role=option]')];
         return !l.hidden && l.getAttribute('aria-busy') !== 'true' && rows.length === 2
           && rows[0].dataset.id === '{target}' && rows[1].textContent === 'What links to ‘{link}’';"
    );
    page.goto("/admin/").await?;
    s.type_into(&s.find("#global-search").await?, &link).await?;
    s.wait_for("the file the link names, suggested", &suggested, WAIT)
        .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "Enter to open the file",
        &format!(
            "return location.pathname === '/admin/documents/{target}' && new URLSearchParams(location.search).get('file') === 'amendments/01-fixes'
               && document.readyState === 'complete' && document.querySelector('.markdown')?.textContent.trim() === 'The fixes';"
        ),
        WAIT,
    )
    .await?;
    let listed = format!(
        "const links = [...document.querySelectorAll('#results .id-match-link, #results .hit-link')].map((a) => a.getAttribute('href'));
         return location.pathname === '/admin/search' && links.length === 2
           && links[0] === '/admin/documents/{target}?file=amendments%2F01-fixes' && links[1] === '/admin/documents/{source}';"
    );
    // The last suggestion, from the keyboard.
    page.goto("/admin/").await?;
    s.type_into(&s.find("#global-search").await?, &link).await?;
    s.wait_for("the suggestions again", &suggested, WAIT)
        .await?;
    s.press(ARROW_DOWN).await?;
    s.press(ARROW_DOWN).await?;
    s.press(ENTER).await?;
    s.wait_across_pages("the list of what links to it", &listed, WAIT)
        .await?;
    // Typed on the Search page.
    page.goto("/admin/search").await?;
    s.type_into(&s.find("#s-q").await?, &link).await?;
    s.wait_for("the results as typed", &listed, WAIT).await?;
    // Reloaded, the page still lists; it does not open the file.
    s.wait_for(
        "the address of the results",
        &format!("return new URLSearchParams(location.search).get('q') === '{link}';"),
        WAIT,
    )
    .await?;
    s.run("window.beforeReload = true; location.reload();", &[])
        .await?;
    s.wait_across_pages(
        "the results after a reload",
        &format!(
            "if (window.beforeReload || document.readyState !== 'complete') return false; {listed}"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_quick_link_typed_in_search_opens_and_lists() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "quick-link-search",
        a_quick_link_typed_in_search_opens_and_lists,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_quick_link_typed_in_search_opens_and_lists() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "quick-link-search",
        a_quick_link_typed_in_search_opens_and_lists,
    )
    .await
}

// --- JD-156 STEP-04: the right panel scrolls on its own -------------------------

/// A long document's right panel, taller than the window: over 1000 px it
/// stays under the top bar at the end of the text, holds its own scroll,
/// and passes none on to the page; at 1000 px it follows the text.
async fn the_right_panel_scrolls_on_its_own(page: &Page) -> TestResult<()> {
    let mut content = String::new();
    for n in 1..=60 {
        writeln!(content, "## Part {n}\n\nText of part {n}.\n")?;
    }
    content.push_str("The last line.\n");
    let id = page.server.new_document("Long", &content).await?;
    let s = &page.session;
    s.window_size(1280, 800).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let to_the_end = "[...document.querySelectorAll('.markdown p')].at(-1).scrollIntoView({ block: 'end', behavior: 'instant' });";
    s.run(to_the_end, &[]).await?;
    s.wait_for(
        "the panel under the top bar at the end of the text",
        "const side = document.querySelector('.doc-side').getBoundingClientRect();
         const bar = document.querySelector('.topbar').getBoundingClientRect();
         return scrollY > 1000 && side.top >= bar.bottom && side.top - bar.bottom < 24 && side.bottom <= innerHeight;",
        WAIT,
    )
    .await?;
    s.wait_for(
        "a panel that scrolls",
        "const side = document.querySelector('.doc-side');
         return side.scrollHeight > side.clientHeight && side.scrollTop === 0 && side.scrollWidth <= side.clientWidth;",
        WAIT,
    )
    .await?;

    // The wheel over the panel moves the panel: past its end too, the page
    // stays where it was.
    let centre = s
        .run(
            "const r = document.querySelector('.doc-side').getBoundingClientRect();
             return [Math.round(r.left + r.width / 2), Math.round(r.top + r.height / 2)];",
            &[],
        )
        .await?;
    let (Some(x), Some(y)) = (centre[0].as_i64(), centre[1].as_i64()) else {
        return Err(format!("the panel's centre: {centre}").into());
    };
    s.run(
        "scrollBy({ top: -500, behavior: 'instant' }); window.joedocsAt = scrollY;",
        &[],
    )
    .await?;
    s.wheel(x, y, 200).await?;
    s.wait_for(
        "the wheel to move the panel",
        "return document.querySelector('.doc-side').scrollTop > 0;",
        WAIT,
    )
    .await?;
    for _ in 0..3 {
        s.wheel(x, y, 5000).await?;
    }
    s.wait_for(
        "the panel's last line, the page not moved",
        "const side = document.querySelector('.doc-side');
         return side.scrollTop + side.clientHeight >= side.scrollHeight - 1 && scrollY === window.joedocsAt;",
        WAIT,
    )
    .await?;

    // The folds still work in it.
    s.run("document.querySelector('.doc-side').scrollTop = 0;", &[])
        .await?;
    for (button, open) in [("close", "0"), ("open", "all")] {
        s.pointer_click(
            &s.find(&format!(".doc-side [data-folds=\"{button}\"]"))
                .await?,
        )
        .await?;
        s.wait_for(
            "the folds to follow their button",
            &format!("const all = document.querySelectorAll('.doc-side details[data-fold]').length;
                 return all > 0 && document.querySelectorAll('.doc-side details[data-fold][open]').length === {open};"),
            WAIT,
        )
        .await?;
    }

    the_right_panel_keeps_its_place(page, &id, &content).await?;

    // At 1000 px and below it sits under the text, whole.
    s.window_size(1000, 800).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let narrow = page.number("return innerWidth;").await?;
    ensure(narrow <= 1000.0, || {
        format!("the window is {narrow} px wide")
    })?;
    s.wait_for(
        "the panel under the text, without its own scroll",
        "const side = document.querySelector('.doc-side');
         return side.getBoundingClientRect().top >= document.querySelector('.doc-body').getBoundingClientRect().bottom && side.scrollHeight <= side.clientHeight + 1 && getComputedStyle(side).position === 'static';",
        WAIT,
    )
    .await?;
    Ok(())
}

/// A live update leaves the panel where the reader had it (JD-156 AMD01-01):
/// its scroll position, as far as a shorter panel goes, and a focused link
/// of it, in sight; a link scrolled out of sight does not pull it back.
/// `content` is revision 1 of document `id`, with parts 1 to 60.
async fn the_right_panel_keeps_its_place(page: &Page, id: &str, content: &str) -> TestResult<()> {
    let s = &page.session;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let links = s
        .run(
            "return document.querySelectorAll('.doc-side a[href=\"#h-part-58\"]').length;",
            &[],
        )
        .await?;
    ensure(links == json!(1), || format!("links to part 58: {links}"))?;
    // How the panel stands: the page's revision, whether a link of the panel
    // has the focus, its address, whether it is in sight, and the positions.
    let state = "const side = document.querySelector('.doc-side');
         const at = document.activeElement;
         const link = at.getBoundingClientRect();
         const box = side.getBoundingClientRect();
         return { revision: document.querySelector('[data-doc-page]').dataset.revision,
                  href: side.contains(at) ? at.getAttribute('href') : null,
                  seen: link.top >= box.top && link.bottom <= box.bottom,
                  top: Math.round(side.scrollTop), most: Math.round(side.scrollHeight - side.clientHeight), y: scrollY };";
    let place = |href: &str| {
        format!(
            "const side = document.querySelector('.doc-side');
             scrollTo({{ top: 700, behavior: 'instant' }});
             side.querySelector('a[href=\"{href}\"]').focus({{ preventScroll: true }});
             side.scrollTop = side.scrollHeight;"
        )
    };
    let shorter = content
        .split_inclusive("Text of part 45.\n\n")
        .next()
        .unwrap_or_default();
    // The link that has the focus, the next text, and whether the link shows
    // with the panel at its end.
    let cases = [
        (
            "#h-part-58",
            content.replace("Text of part 1.", "New text."),
            true,
        ),
        (
            "#h-part-2",
            content.replace("Text of part 1.", "Newer text."),
            false,
        ),
        ("#h-part-44", shorter.to_owned(), true),
    ];
    for (n, (href, next, seen)) in cases.into_iter().enumerate() {
        let revision = u64::try_from(n)? + 1;
        s.run(&place(href), &[]).await?;
        let before = s.run(state, &[]).await?;
        ensure(
            before["href"] == json!(href) && before["top"].as_i64() > Some(300),
            || format!("before the update: {before}"),
        )?;
        page.server.update_document(id, revision, &next).await?;
        s.wait_for(
            "the new revision",
            &format!(
                "return document.querySelector('[data-doc-page]').dataset.revision === '{}';",
                revision + 1
            ),
            WAIT,
        )
        .await?;
        let after = s.run(state, &[]).await?;
        let expected = before["top"].as_i64().min(after["most"].as_i64());
        ensure(
            after["top"].as_i64() == expected
                && after["href"] == before["href"]
                && after["seen"] == json!(seen)
                && after["y"] == before["y"],
            || format!("the panel at {before} before the update and {after} after"),
        )?;
    }
    the_revisions_list_keeps_its_place(page, id, shorter).await
}

/// The Revisions list, which scrolls inside the panel, keeps its place over
/// a live update too. `text` is revision 4 of document `id`.
async fn the_revisions_list_keeps_its_place(page: &Page, id: &str, text: &str) -> TestResult<()> {
    let s = &page.session;
    for revision in 4..=14 {
        let next = format!("{text}Change {revision}.\n");
        page.server.update_document(id, revision, &next).await?;
    }
    page.goto(&format!("/admin/documents/{id}")).await?;
    s.run(
        "const list = document.querySelector('.doc-side .revisions');
         [...list.querySelectorAll('a')].at(-1).focus();
         list.scrollTop = list.scrollHeight;
         window.joedocsList = [list.scrollTop, document.activeElement.getAttribute('href')];",
        &[],
    )
    .await?;
    page.server
        .update_document(id, 15, &format!("{text}The last change.\n"))
        .await?;
    s.wait_for(
        "the focused revision in sight after an update",
        "const list = document.querySelector('.doc-side .revisions');
         const at = document.activeElement;
         const link = at.getBoundingClientRect();
         return document.querySelector('[data-doc-page]').dataset.revision === '16'
           && window.joedocsList[0] > 0 && list.scrollTop >= window.joedocsList[0]
           && at.getAttribute('href') === window.joedocsList[1]
           && [list, document.querySelector('.doc-side')].map((box) => box.getBoundingClientRect())
             .every((box) => link.top >= box.top - 1 && link.bottom <= box.bottom + 1);",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_right_panel_scrolls_on_its_own() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "right-panel",
        the_right_panel_scrolls_on_its_own,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_right_panel_scrolls_on_its_own() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "right-panel",
        the_right_panel_scrolls_on_its_own,
    )
    .await
}

// --- JD-128 STEP-08: the built mark on the Board --------------------------------

/// A script giving the mark on card `id` as `<accessible name>|<text>`,
/// or `null` without one.
fn built_mark(id: &str) -> String {
    format!(
        "const card = document.getElementById('card-{id}'); const mark = card && card.querySelector('.bcard-build'); return mark ? mark.getAttribute('aria-label') + '|' + mark.textContent.trim() : null;"
    )
}

/// A script that is true once the mark on card `id` reads `want`.
fn built_mark_is(id: &str, want: &str) -> String {
    format!(
        "return (() => {{ {} }})() === {};",
        built_mark(id),
        json!(want)
    )
}

/// The Board's live refresh adds the built mark when a plan moves to
/// `review` with a finished build, and names its amendment.
async fn the_built_mark_comes_with_the_live_refresh(page: &Page) -> TestResult<()> {
    let created = page
        .server
        .mcp(
            "new_document",
            json!({ "project": "demo", "type": "plans", "title": "Rollout plan",
                    "content": "# Rollout\n", "status": "approved",
                    "front_matter": {"planner_model": "unknown"} }),
        )
        .await?;
    let id = created["document_id"]
        .as_str()
        .ok_or("no document id")?
        .to_owned();
    page.goto("/admin/board").await?;
    let before = page.session.run(&built_mark(&id), &[]).await?;
    ensure(before == Value::Null, || {
        format!("an approved plan with no build has a mark: {before}")
    })?;
    page.server
        .mcp(
            "change_document_front_matter",
            json!({ "document_id": id, "expected_revision": 1,
                    "set": { "status": "review", "implementation_status": "completed",
                             "amendment": 1 } }),
        )
        .await?;
    let want = "Built, after amendment 01|\u{1f3d7}\u{fe0f} built (01)";
    let shown = page
        .session
        .wait_for(
            "the built mark after the live refresh",
            &built_mark_is(&id, want),
            WAIT,
        )
        .await;
    let mark = page.session.run(&built_mark(&id), &[]).await?;
    shown.map_err(|e| format!("{e}; the card's mark: {mark}"))?;
    Ok(())
}

/// A script giving card `id`'s 💬 mark as `label|text`, or `null`.
fn comments_mark(id: &str) -> String {
    format!(
        "const card = document.getElementById('card-{id}'); const mark = card && card.querySelector('.comments-mark'); return mark ? mark.getAttribute('aria-label') + '|' + mark.textContent.trim() : null;"
    )
}

/// JD-138 STEP-05: a comment added to a document on an open Board brings
/// 💬 with the live refresh, and removing it takes the mark away, though
/// neither changes the document's revision.
async fn the_comments_mark_comes_and_goes_with_the_live_refresh(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Commented", "A note.\n").await?;
    page.goto("/admin/board").await?;
    let before = page.session.run(&comments_mark(&id), &[]).await?;
    ensure(before == Value::Null, || {
        format!("a document with no comments has a mark: {before}")
    })?;
    page.server
        .mcp(
            "add_comment",
            json!({ "document_id": id, "content": "A first comment." }),
        )
        .await?;
    let want = json!("1 comment|\u{1f4ac}");
    let script = format!("return (() => {{ {} }})() === {want};", comments_mark(&id));
    page.session
        .wait_for("the comments mark after the live refresh", &script, WAIT)
        .await?;
    cli(
        page.server.dir.path(),
        &[
            "comment",
            "remove",
            &format!("{id}-1"),
            "--reason",
            "off topic",
        ],
    )?;
    let gone = format!("return (() => {{ {} }})() === null;", comments_mark(&id));
    page.session
        .wait_for("the comments mark gone after the removal", &gone, WAIT)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_comments_mark_comes_and_goes_with_the_live_refresh() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "comments-mark",
        the_comments_mark_comes_and_goes_with_the_live_refresh,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_comments_mark_comes_and_goes_with_the_live_refresh() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "comments-mark",
        the_comments_mark_comes_and_goes_with_the_live_refresh,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_built_mark_comes_with_the_live_refresh() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "built-mark",
        the_built_mark_comes_with_the_live_refresh,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_built_mark_comes_with_the_live_refresh() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "built-mark",
        the_built_mark_comes_with_the_live_refresh,
    )
    .await
}

// --- JD-128 STEP-12: Fix front matter keys on the project page ------------------

/// A script that is true once the Fix front matter keys dialog is open as
/// a modal dialog.
const FIX_DIALOG_MODAL: &str = "const d = document.getElementById('project-fix-keys'); return !!d && d.open && d.matches(':modal');";

/// Opens the Fix front matter keys dialog from the project's Actions menu.
async fn open_fix_dialog(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.click(&s.find("#project-actions-button").await?).await?;
    s.click(&s.find("#project-actions a[href$=\"?fix=keys\"]").await?)
        .await?;
    s.wait_across_pages(
        "the Fix front matter keys dialog to open",
        FIX_DIALOG_MODAL,
        WAIT,
    )
    .await?;
    Ok(())
}

/// The project page's Fix front matter keys dialog opens modal with the
/// dry run from the Actions menu; Escape cancels it; Enter fixes the keys
/// and the page names the revision.
async fn fix_front_matter_keys_from_the_project_page(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document_with(json!({ "title": "Old keys", "content": "Old.\n",
                                    "front_matter": { "legacy": "kept" } }))
        .await?;
    page.goto("/admin/projects/demo").await?;
    open_fix_dialog(page).await?;
    let rows = page
        .session
        .run(
            "return [...document.querySelectorAll('#project-fix-keys tbody tr')].map(r => [...r.cells].map(c => c.textContent.trim()).join('|'));",
            &[],
        )
        .await?;
    let first = rows[0].as_str().unwrap_or_default().to_owned();
    ensure(
        rows.as_array().map_or(0, Vec::len) == 1
            && first.starts_with(&format!("{id}|legacy|"))
            && first.ends_with("|Rename to x_legacy"),
        || format!("the dry run listed {rows}"),
    )?;
    page.session.press(ESCAPE).await?;
    page.session
        .wait_for(
            "Escape to close the dialog",
            "return !document.getElementById('project-fix-keys').open;",
            WAIT,
        )
        .await?;
    open_fix_dialog(page).await?;
    page.session.press(ENTER).await?;
    page.session
        .wait_across_pages(
            "the page after the fix",
            "return location.search.startsWith('?keys_fixed=') && !!document.querySelector('.notice.ok');",
            WAIT,
        )
        .await?;
    let notice = page
        .session
        .run(
            "return document.querySelector('.notice.ok').textContent.trim();",
            &[],
        )
        .await?;
    ensure(
        notice == json!(format!("Fixed front matter keys: {id} revision 2.")),
        || format!("the notice read {notice}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_fix_front_matter_keys_from_the_project_page() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "fix-keys",
        &[("JOEDOCS__DOCUMENTS__FRONT_MATTER_KEYS", "off")],
        fix_front_matter_keys_from_the_project_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_fix_front_matter_keys_from_the_project_page() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "fix-keys",
        &[("JOEDOCS__DOCUMENTS__FRONT_MATTER_KEYS", "off")],
        fix_front_matter_keys_from_the_project_page,
    )
    .await
}

// --- JD-128 AMD05-01: A dialog the server opens keeps the scroll ------------------

/// The page's vertical scroll, in CSS pixels.
const SCROLL_Y: &str = "return window.scrollY;";

/// A dialog the server sends open (here Fix front matter keys, from
/// `?fix=keys`) leaves the page at its top in a window short enough to
/// scroll, while it is modal and after Escape closes it; the Actions
/// button under the sticky top bar still takes a click.
async fn a_dialog_the_server_opens_keeps_the_scroll(page: &Page) -> TestResult<()> {
    page.server
        .new_document_with(json!({ "title": "Old keys", "content": "Old.\n",
                                    "front_matter": { "legacy": "kept" } }))
        .await?;
    let s = &page.session;
    s.window_size(1280, 480).await?;
    page.goto("/admin/projects/demo").await?;
    let room = page
        .number("return document.documentElement.scrollHeight - window.innerHeight;")
        .await?;
    ensure(room > 0.0, || {
        format!("the project page must scroll in this window, but has {room}px to scroll")
    })?;
    page.goto("/admin/projects/demo?fix=keys").await?;
    s.wait_for(
        "the server-opened Fix front matter keys dialog to be modal, with focus in it",
        "const d = document.getElementById('project-fix-keys'); return !!d && d.matches(':modal') && d.contains(document.activeElement);",
        WAIT,
    )
    .await?;
    let open = page.number(SCROLL_Y).await?;
    ensure(open == 0.0, || {
        format!("the open dialog scrolled the page to {open}px")
    })?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "Escape to close the dialog",
        "return !document.getElementById('project-fix-keys').open;",
        WAIT,
    )
    .await?;
    let closed = page.number(SCROLL_Y).await?;
    ensure(closed == 0.0, || {
        format!("after Escape the page was scrolled to {closed}px")
    })?;
    s.click(&s.find("#project-actions-button").await?).await?;
    s.wait_for(
        "the Actions menu to open",
        "return document.getElementById('project-actions').matches(':popover-open');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_dialog_the_server_opens_keeps_the_scroll() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "server-dialog-scroll",
        &[("JOEDOCS__DOCUMENTS__FRONT_MATTER_KEYS", "off")],
        a_dialog_the_server_opens_keeps_the_scroll,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_dialog_the_server_opens_keeps_the_scroll() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "server-dialog-scroll",
        &[("JOEDOCS__DOCUMENTS__FRONT_MATTER_KEYS", "off")],
        a_dialog_the_server_opens_keeps_the_scroll,
    )
    .await
}

// --- JD-134 STEP-03: the caption hook (`JoeDocs.caption`) ----------------------

/// The caption's box, its text and its attributes, or `null` without one:
/// `{ left, top, right, bottom, width, height, text, bold, role, live,
/// count, vw, vh }`, the window's size as the hook measures it.
const CAPTION: &str = r"
const all = document.querySelectorAll('.caption');
const c = all[0];
if (!c) { return null; }
const r = c.getBoundingClientRect();
return { left: r.left, top: r.top, right: r.right, bottom: r.bottom,
         width: r.width, height: r.height, text: c.textContent,
         bold: c.querySelector('b') !== null, role: c.getAttribute('role'),
         live: c.getAttribute('aria-live'), count: all.length,
         vw: document.documentElement.clientWidth,
         vh: document.documentElement.clientHeight };
";

/// A number field of a [`CAPTION`] or rectangle result.
fn field(value: &Value, key: &str) -> TestResult<f64> {
    value[key]
        .as_f64()
        .ok_or_else(|| format!("no number {key} in {value}").into())
}

/// Fails unless `got` is within `within` of `want`.
fn near(what: &str, got: f64, want: f64, within: f64) -> TestResult<()> {
    ensure((got - want).abs() <= within, || {
        format!("{what} is {got}, not {want} (within {within})")
    })
}

/// Fails unless the caption in `c` is inside the window, 8 px from its
/// edges (half a pixel for rounding).
fn inside(c: &Value) -> TestResult<()> {
    let (vw, vh) = (field(c, "vw")?, field(c, "vh")?);
    ensure(
        field(c, "left")? >= 7.5
            && field(c, "top")? >= 7.5
            && field(c, "right")? <= vw - 7.5
            && field(c, "bottom")? <= vh - 7.5,
        || format!("the caption is not 8 px inside the {vw} x {vh} window: {c}"),
    )
}

/// Puts a button of 200 x 100 px at (500, 400) on the page, counting its
/// clicks in `window.targetClicks`, and gives it focus.
const TARGET: &str = r"
const t = document.createElement('button');
t.type = 'button'; t.id = 'caption-target'; t.textContent = 'Target';
Object.assign(t.style, { position: 'fixed', left: '500px', top: '400px',
  width: '200px', height: '100px', margin: '0' });
window.targetClicks = 0;
t.addEventListener('click', () => { window.targetClicks += 1; });
document.body.append(t);
t.focus();
const r = t.getBoundingClientRect();
return { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
";

/// `JoeDocs.caption.show(arguments[0], arguments[1])`, then, once its
/// promise resolves, [`CAPTION`]: a caption shown replaces the one before
/// it only after that one has faded out (JD-136 amendment 02).
fn show_then_caption() -> String {
    format!(
        "return (async () => {{ await JoeDocs.caption.show(arguments[0], arguments[1]); \
         return (() => {{ {CAPTION} }})(); }})();"
    )
}

/// `show` with `at` and each `placement` puts the caption on that side of
/// its element, 8 px away and centred on it, inside the window; the text
/// is plain text; it is one `role="status"` polite element; it takes no
/// focus, and a click on it reaches the element under it.
async fn the_caption_sits_beside_its_element(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let s = &page.session;
    let t = s.run(TARGET, &[]).await?;
    let (left, top, right, bottom) = (
        field(&t, "left")?,
        field(&t, "top")?,
        field(&t, "right")?,
        field(&t, "bottom")?,
    );
    let (cx, cy) = (f64::midpoint(left, right), f64::midpoint(top, bottom));
    let text = "Beside it: <b>x</b> & more";
    for placement in ["below", "above", "left", "right"] {
        let c = s
            .run(
                &show_then_caption(),
                &[
                    json!(text),
                    json!({ "at": "#caption-target", "placement": placement }),
                ],
            )
            .await?;
        let mid_x = f64::midpoint(field(&c, "left")?, field(&c, "right")?);
        let mid_y = f64::midpoint(field(&c, "top")?, field(&c, "bottom")?);
        match placement {
            "below" => {
                near(
                    "below: the caption's top",
                    field(&c, "top")?,
                    bottom + 8.0,
                    1.0,
                )?;
                near("below: the caption's centre", mid_x, cx, 1.0)?;
            }
            "above" => {
                near(
                    "above: the caption's bottom",
                    field(&c, "bottom")?,
                    top - 8.0,
                    1.0,
                )?;
                near("above: the caption's centre", mid_x, cx, 1.0)?;
            }
            "left" => {
                near(
                    "left: the caption's right",
                    field(&c, "right")?,
                    left - 8.0,
                    1.0,
                )?;
                near("left: the caption's middle", mid_y, cy, 1.0)?;
            }
            _ => {
                near(
                    "right: the caption's left",
                    field(&c, "left")?,
                    right + 8.0,
                    1.0,
                )?;
                near("right: the caption's middle", mid_y, cy, 1.0)?;
            }
        }
        inside(&c)?;
        ensure(
            c["text"] == json!(text) && c["bold"] == json!(false),
            || format!("the caption's text is not the plain text given: {c}"),
        )?;
        ensure(
            c["role"] == json!("status") && c["live"] == json!("polite") && c["count"] == json!(1),
            || format!("not one role=status, aria-live=polite caption: {c}"),
        )?;
    }
    let focus = s
        .run(
            "return document.activeElement && document.activeElement.id;",
            &[],
        )
        .await?;
    ensure(focus == json!("caption-target"), || {
        format!("showing the caption moved focus to {focus}")
    })?;
    // Over the button's middle, a click on the caption is the button's.
    let vw = page
        .number("return document.documentElement.clientWidth;")
        .await?;
    let vh = page
        .number("return document.documentElement.clientHeight;")
        .await?;
    s.run(
        &show_then_caption(),
        &[json!("Over"), json!({ "x": cx / vw, "y": cy / vh })],
    )
    .await?;
    s.pointer_click(&s.find(".caption").await?).await?;
    let clicks = s.run("return window.targetClicks;", &[]).await?;
    ensure(clicks == json!(1), || {
        format!("a click on the caption over the button gave the button {clicks} clicks, not 1")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_caption_sits_beside_its_element() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-beside",
        the_caption_sits_beside_its_element,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_caption_sits_beside_its_element() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-beside",
        the_caption_sits_beside_its_element,
    )
    .await
}

/// `x` and `y` put the caption's centre at those fractions of the
/// window, kept 8 px inside it; with no place, or an `at` that matches
/// nothing, it sits at the bottom centre, 24 px above the bottom.
async fn the_caption_sits_at_a_place_in_the_window(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let s = &page.session;
    let c = s
        .run(
            &show_then_caption(),
            &[json!("A quarter in"), json!({ "x": 0.25, "y": 0.3 })],
        )
        .await?;
    let (vw, vh) = (field(&c, "vw")?, field(&c, "vh")?);
    near(
        "the caption's centre x",
        f64::midpoint(field(&c, "left")?, field(&c, "right")?),
        vw * 0.25,
        2.0,
    )?;
    near(
        "the caption's centre y",
        f64::midpoint(field(&c, "top")?, field(&c, "bottom")?),
        vh * 0.3,
        2.0,
    )?;
    let c = s
        .run(
            &show_then_caption(),
            &[json!("Top left"), json!({ "x": 0, "y": 0 })],
        )
        .await?;
    near("x 0: the caption's left", field(&c, "left")?, 8.0, 0.5)?;
    near("y 0: the caption's top", field(&c, "top")?, 8.0, 0.5)?;
    let c = s
        .run(
            &show_then_caption(),
            &[json!("Bottom right"), json!({ "x": 1, "y": 1 })],
        )
        .await?;
    near(
        "x 1: the caption's right",
        field(&c, "right")?,
        vw - 8.0,
        0.5,
    )?;
    near(
        "y 1: the caption's bottom",
        field(&c, "bottom")?,
        vh - 8.0,
        0.5,
    )?;
    for options in [json!(null), json!({}), json!({ "at": "#no-such-element" })] {
        let c = s
            .run(
                &show_then_caption(),
                &[json!("At the bottom"), options.clone()],
            )
            .await?;
        near(
            &format!("{options}: the caption's centre x"),
            f64::midpoint(field(&c, "left")?, field(&c, "right")?),
            vw / 2.0,
            2.0,
        )?;
        near(
            &format!("{options}: the caption's bottom"),
            field(&c, "bottom")?,
            vh - 24.0,
            1.0,
        )?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_caption_sits_at_a_place_in_the_window() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-place",
        the_caption_sits_at_a_place_in_the_window,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_caption_sits_at_a_place_in_the_window() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-place",
        the_caption_sits_at_a_place_in_the_window,
    )
    .await
}

/// `show(arguments[0], arguments[1])`, returning the error's name, or
/// `"none"` when it throws nothing.
const SHOW_ERROR: &str = r"
try { JoeDocs.caption.show(arguments[0], arguments[1]); return 'none'; }
catch (e) { return e.name; }
";

/// A bad option throws a `TypeError` and leaves the caption shown as it
/// was; `hide` removes it, and a second `hide` does nothing.
async fn the_caption_refuses_bad_options_and_hides(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let s = &page.session;
    let kept = s
        .run(
            &show_then_caption(),
            &[json!("Kept"), json!({ "x": 0.5, "y": 0.5 })],
        )
        .await?;
    for options in [
        json!({ "placement": "middle" }),
        json!({ "x": 1.5 }),
        json!({ "y": -0.1 }),
        json!({ "x": "0.5" }),
        json!({ "at": "#(" }),
        json!({ "at": 7 }),
        json!("below"),
        json!({ "type": 0 }),
        json!({ "type": 1001 }),
        json!({ "type": 1.5 }),
        json!({ "type": "30" }),
    ] {
        let error = s
            .run(SHOW_ERROR, &[json!("Changed"), options.clone()])
            .await?;
        ensure(error == json!("TypeError"), || {
            format!("show with {options} threw {error}, not a TypeError")
        })?;
        let now = s.run(CAPTION, &[]).await?;
        ensure(now == kept, || {
            format!("show with {options} changed the caption from {kept} to {now}")
        })?;
    }
    let error = s.run(SHOW_ERROR, &[json!(42), json!({})]).await?;
    ensure(error == json!("TypeError"), || {
        format!("show with a number for its text threw {error}, not a TypeError")
    })?;
    s.run("JoeDocs.caption.hide();", &[]).await?;
    s.wait_for(
        "hide to remove the caption",
        "return document.querySelector('.caption') === null;",
        WAIT,
    )
    .await?;
    let again = s
        .run(
            "try { JoeDocs.caption.hide(); return document.querySelectorAll('.caption').length; } catch (e) { return e.name; }",
            &[],
        )
        .await?;
    ensure(again == json!(0), || format!("a second hide gave {again}"))
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_caption_refuses_bad_options_and_hides() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-options",
        the_caption_refuses_bad_options_and_hides,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_caption_refuses_bad_options_and_hides() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-options",
        the_caption_refuses_bad_options_and_hides,
    )
    .await
}

/// A script that is true once the caption sits 8 px below card
/// `arguments[0]`, centred on it, and gives both boxes.
const CAPTION_UNDER_CARD: &str = r"
const card = document.getElementById('card-' + arguments[0]);
const c = document.querySelector('.caption');
if (!card || !c) { return false; }
const r = card.getBoundingClientRect();
const b = c.getBoundingClientRect();
const ok = Math.abs(b.top - (r.bottom + 8)) <= 1
  && Math.abs((b.left + b.right) / 2 - (r.left + r.right) / 2) <= 1;
return ok && { card: r.left, status: card.dataset.status };
";

/// On the Board, a caption anchored to a card follows it when a live
/// update moves the card to another column.
async fn the_caption_follows_its_card_across_a_live_update(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Moving card", "# Moving\n")
        .await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    s.wait_for(
        "the card on the Board",
        &format!("return document.getElementById('card-{id}') !== null;"),
        WAIT,
    )
    .await?;
    s.run(
        "JoeDocs.caption.show('Here', { at: '#card-' + arguments[0], placement: 'below' });",
        &[json!(id)],
    )
    .await?;
    let before = s.run(CAPTION_UNDER_CARD, &[json!(id)]).await?;
    ensure(before["status"] == json!("draft"), || {
        format!("the caption is not under the draft card: {before}")
    })?;
    page.server
        .mcp(
            "change_document_front_matter",
            json!({ "document_id": id, "set": { "status": "review" } }),
        )
        .await?;
    let script = format!(
        "const at = (() => {{ {CAPTION_UNDER_CARD} }})(); return at && at.status === 'review' && at;"
    );
    let started = Instant::now();
    let after = loop {
        let value = s.run(&script, &[json!(id)]).await?;
        if value.is_object() {
            break value;
        }
        if started.elapsed() > WAIT {
            let card = s.run(CAPTION, &[]).await?;
            return Err(
                format!("the caption did not follow the card to review; caption {card}").into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    ensure(
        field(&after, "card")? > field(&before, "card")? + 50.0,
        || format!("the card did not move to another column: {before} then {after}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_caption_follows_its_card_across_a_live_update() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-live",
        the_caption_follows_its_card_across_a_live_update,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_caption_follows_its_card_across_a_live_update() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-live",
        the_caption_follows_its_card_across_a_live_update,
    )
    .await
}

/// The contrast of the caption's text on its background, in the theme
/// `arguments[0]` (`light` or `dark`).
const CAPTION_CONTRAST: &str = r"
document.documentElement.dataset.theme = arguments[0];
const c = document.querySelector('.caption');
const style = getComputedStyle(c);
const rgb = (text) => {
  const n = text.match(/[\d.]+/g).map(Number);
  return text.startsWith('color(') ? n.slice(0, 3).map((v) => v * 255) : n.slice(0, 3);
};
const lum = (text) => {
  const [r, g, b] = rgb(text).map((v) => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const [a, b] = [lum(style.color), lum(style.backgroundColor)];
return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
";

/// In a 390 px window (Firefox: its narrowest headless window, 500 px) a
/// long caption wraps and stays inside it, and its text has at least
/// 4.5:1 contrast in the light and dark themes.
async fn the_caption_fits_a_narrow_window_in_both_themes(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.window_size(390, 800).await?;
    page.goto("/admin/").await?;
    let text = "Another agent, on another machine, plans it. You approve the plan, and a third agent drafts a plan in another project meanwhile.";
    let c = s
        .run(&show_then_caption(), &[json!(text), json!(null)])
        .await?;
    // Headless Firefox keeps its window at least 500 px wide, so there the
    // narrowest window it gives is checked; Chrome gets 390 px.
    let firefox = s
        .run("return navigator.userAgent.includes('Firefox');", &[])
        .await?
        == json!(true);
    let narrowest = if firefox { 500.0 } else { 390.0 };
    ensure(field(&c, "vw")? <= narrowest, || {
        format!("the window is not {narrowest} px or narrower: {c}")
    })?;
    inside(&c)?;
    let line = page
        .number(
            "return parseFloat(getComputedStyle(document.querySelector('.caption')).lineHeight);",
        )
        .await?;
    ensure(field(&c, "height")? > 2.0 * line, || {
        format!("the long caption did not wrap over several lines ({line} px each): {c}")
    })?;
    for theme in ["light", "dark"] {
        let ratio = s
            .run(CAPTION_CONTRAST, &[json!(theme)])
            .await?
            .as_f64()
            .ok_or_else(|| format!("no contrast ratio in the {theme} theme"))?;
        ensure(ratio >= 4.5, || {
            format!("the caption's contrast in the {theme} theme is {ratio:.2}:1, under 4.5:1")
        })?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_caption_fits_a_narrow_window_in_both_themes() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-narrow",
        the_caption_fits_a_narrow_window_in_both_themes,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_caption_fits_a_narrow_window_in_both_themes() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-narrow",
        the_caption_fits_a_narrow_window_in_both_themes,
    )
    .await
}

// --- JD-136 STEP-03: typed captions and the lighter border --------------------

/// Helpers for the typed-caption scripts, put before each: `shown()`, the
/// caption's text a sighted reader sees (its visible text nodes); `spoken()`,
/// what a screen reader is given (its text outside `aria-hidden`); `box()`,
/// its place and size; `sleep(ms)`.
const TYPED_HELPERS: &str = r"
const caption = () => document.querySelector('.caption');
const texts = (keep) => {
  const c = caption();
  if (!c) { return null; }
  let out = '';
  const walk = document.createTreeWalker(c, NodeFilter.SHOW_TEXT);
  while (walk.nextNode()) {
    if (keep(walk.currentNode.parentElement)) { out += walk.currentNode.data; }
  }
  return out;
};
const shown = () => texts((el) => getComputedStyle(el).visibility === 'visible'
  && !el.closest('.visually-hidden') && !el.closest('[hidden]'));
const spoken = () => texts((el) => !el.closest('[aria-hidden=true]'));
const box = () => { const r = caption().getBoundingClientRect();
  return [r.left, r.top, r.width, r.height]; };
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
// Holds the page for `ms`, `after` ms from now, as a busy machine does.
const stall = (after, ms) => { if (ms) { setTimeout(() => {
  const end = performance.now() + ms;
  while (performance.now() < end) { /* held */ }
}, after); } };
";

/// Shows `arguments[0]` typed at `arguments[1]` ms a character, and
/// samples it every frame until `show`'s promise resolves:
/// `{ text, samples: [[ms, shown, box]], changes: [[ms, shown]],
/// spokenAtStart, resolved, shownAtResolve }`, times from the call.
/// `changes` are taken by a `MutationObserver`, so each is the caption the
/// moment its text changed, however late a frame shows it. With
/// `arguments[2]`, the page is held for that many ms while it types.
const TYPED_SAMPLES: &str = r"
return (async () => {
  const [text, ms, held] = arguments;
  const t0 = performance.now();
  let resolved = null;
  const typing = JoeDocs.caption.show(text, { type: ms });
  const spokenAtStart = spoken();
  const samples = [[0, shown(), box()]];
  stall(200, held);
  const changes = [];
  const watch = new MutationObserver(() => changes.push([performance.now() - t0, shown()]));
  watch.observe(caption(), { childList: true, subtree: true, characterData: true });
  typing.then(() => { resolved = [performance.now() - t0, shown()]; });
  while (resolved === null && performance.now() - t0 < 10000) {
    await new Promise((done) => requestAnimationFrame(done));
    samples.push([performance.now() - t0, shown(), box()]);
  }
  watch.disconnect();
  return { text, samples, changes, spokenAtStart, resolved: resolved && resolved[0],
           shownAtResolve: resolved && resolved[1] };
})();
";

/// Checks `changes` (`[[ms, shown]]`) of a text typed at `ms` a character:
/// a letter never comes before its time, and a change adds no more letters
/// than the time since the last one allows, plus one for a timer's
/// rounding. The script types by the clock, so letters a busy machine held
/// back come together, and that is no fault. `late` is the longest time
/// the run went without a frame.
fn grew_by_the_clock(changes: &Value, ms: f64, late: f64) -> TestResult<()> {
    #[expect(clippy::cast_precision_loss, reason = "a short text's length")]
    let letters = |n: usize| n as f64;
    let (mut last_at, mut last_len) = (0.0, 1);
    let mut steps = 0;
    for change in changes.as_array().into_iter().flatten() {
        let at = change[0].as_f64().unwrap_or(0.0);
        let len = change[1].as_str().unwrap_or_default().len();
        if len <= last_len {
            continue;
        }
        steps += 1;
        // Firefox rounds its clock to 1 ms.
        ensure(letters(len - 1) <= (at + 1.0) / ms, || {
            format!("{len} letters after only {at:.0} ms: {changes}")
        })?;
        ensure(
            letters(len - last_len) <= (at - last_at).max(late) / ms + 1.0,
            || {
                format!(
                    "the text did not grow a character at a time: {last_len} to {len} letters, {last_at:.0} to {at:.0} ms: {changes}"
                )
            },
        )?;
        (last_at, last_len) = (at, len);
    }
    ensure(steps > 1, || format!("the text was not typed: {changes}"))
}

/// `show` with `type` types the text a character at a time at that speed:
/// each frame shows a longer start of it, it is whole after about
/// `type` x its length, the box keeps its size and place throughout, the
/// screen reader is given the whole text from the start, and the promise
/// resolves once the text is whole.
async fn a_typed_caption_appears_a_character_at_a_time(page: &Page) -> TestResult<()> {
    for held in [0, 700] {
        typed_a_character_at_a_time(page, held)
            .await
            .map_err(|e| format!("held for {held} ms: {e}"))?;
    }
    Ok(())
}

async fn typed_a_character_at_a_time(page: &Page, held: u32) -> TestResult<()> {
    page.goto("/admin/").await?;
    let text = "An agent drafts an idea and puts it to you.";
    let ms = 30.0;
    let out = page
        .session
        .run(
            &format!("{TYPED_HELPERS}{TYPED_SAMPLES}"),
            &[json!(text), json!(30), json!(held)],
        )
        .await?;
    ensure(out["spokenAtStart"] == json!(text), || {
        format!("a screen reader is not given the whole text at the start: {out}")
    })?;
    let samples = out["samples"]
        .as_array()
        .ok_or_else(|| format!("no samples in {out}"))?;
    let first_box = &samples[0][2];
    let mut last_len = 0;
    let mut whole_at = None;
    // The longest time without a frame: how late this run may have seen a
    // thing (JD-159 AMD01-REQ-01).
    let mut last_at = 0.0;
    let mut late = 0.0_f64;
    for sample in samples {
        let shown = sample[1].as_str().unwrap_or_default();
        ensure(text.starts_with(shown), || {
            format!("{shown:?} is not the start of the text")
        })?;
        ensure(shown.len() >= last_len, || {
            format!("the shown text got shorter: {shown:?}")
        })?;
        last_len = shown.len();
        let at = sample[0].as_f64().unwrap_or(0.0);
        late = late.max(at - last_at);
        last_at = at;
        for (i, (got, want)) in sample[2]
            .as_array()
            .into_iter()
            .flatten()
            .zip(first_box.as_array().into_iter().flatten())
            .enumerate()
        {
            let (got, want) = (got.as_f64().unwrap_or(-1.0), want.as_f64().unwrap_or(-2.0));
            ensure((got - want).abs() <= 0.5, || {
                format!(
                    "the caption's box moved or grew while typing (field {i}: {want} then {got}): {sample}"
                )
            })?;
        }
        if shown == text && whole_at.is_none() {
            whole_at = sample[0].as_f64();
        }
    }
    ensure(samples[0][1].as_str().is_some_and(|s| s.len() <= 1), || {
        format!(
            "the caption did not start with at most one character: {}",
            samples[0]
        )
    })?;
    grew_by_the_clock(&out["changes"], ms, late)?;
    let whole_at = whole_at.ok_or_else(|| format!("the text was never whole: {out}"))?;
    #[expect(clippy::cast_precision_loss, reason = "a short text's length")]
    let typing = ms * text.len() as f64;
    ensure(
        whole_at >= 0.8 * typing && whole_at <= typing + 400.0 + late,
        || format!("the text was whole after {whole_at:.0} ms, not about {typing:.0} ms"),
    )?;
    let resolved = field(&out, "resolved")?;
    ensure(out["shownAtResolve"] == json!(text), || {
        format!("the promise resolved before the text was whole: {out}")
    })?;
    // No lower limit: `whole_at` is the first frame that showed the whole
    // text, and on a busy machine that frame can come long after the text
    // became whole, so a resolve "before" it is no fault (JD-158).
    // `shownAtResolve` above proves the promise did not resolve early.
    ensure(resolved <= whole_at + 200.0 + late, || {
        format!("the promise resolved at {resolved:.0} ms, the text whole at {whole_at:.0} ms")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_typed_caption_appears_a_character_at_a_time() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-typed",
        a_typed_caption_appears_a_character_at_a_time,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_typed_caption_appears_a_character_at_a_time() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-typed",
        a_typed_caption_appears_a_character_at_a_time,
    )
    .await
}

/// Without `type`, `show` returns a promise that resolves at once, with
/// the whole text shown from the call.
const UNTYPED: &str = r"
return (async () => {
  const t0 = performance.now();
  const shownNow = JoeDocs.caption.show('Whole at once', {});
  const whole = shown() === 'Whole at once';
  // By its then: in Firefox the script's Promise is not the page's.
  const promise = typeof shownNow?.then === 'function';
  await shownNow;
  return { whole, promise, after: performance.now() - t0 };
})();
";

/// `show` without `type` shows the whole text at once, and its promise
/// resolves at once.
async fn an_untyped_caption_resolves_at_once(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let out = page
        .session
        .run(&format!("{TYPED_HELPERS}{UNTYPED}"), &[])
        .await?;
    ensure(
        out["whole"] == json!(true) && out["promise"] == json!(true),
        || format!("show without type did not show the whole text and return a promise: {out}"),
    )?;
    ensure(field(&out, "after")? < 100.0, || {
        format!("show's promise without type did not resolve at once: {out}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_untyped_caption_resolves_at_once() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-untyped",
        an_untyped_caption_resolves_at_once,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_untyped_caption_resolves_at_once() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-untyped",
        an_untyped_caption_resolves_at_once,
    )
    .await
}

/// A `show` while a caption types replaces it, and a `hide` while it types
/// removes it, and neither leaves the typing running.
const INTERRUPTED: &str = r"
return (async () => {
  const first = 'The first caption, typed slowly enough to be cut off.';
  const typing = JoeDocs.caption.show(first, { type: 30 });
  await sleep(300);
  const partial = shown();
  JoeDocs.caption.show('Second', {});
  const right = shown();
  await sleep(600);
  const later = [shown(), spoken()];
  const settled = await Promise.race([typing.then(() => true), sleep(100).then(() => false)]);
  JoeDocs.caption.show(first, { type: 30 });
  await sleep(300);
  JoeDocs.caption.hide();
  await sleep(400);
  const gone = caption() === null;
  await sleep(1200);
  const stillGone = caption() === null;
  return { first, partial, right, later, settled, gone, stillGone };
})();
";

/// A second `show` during typing replaces the caption with no letters of
/// the first left, and `hide` during typing removes it for good; the
/// first's promise settles.
async fn a_typed_caption_stops_on_show_or_hide(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let out = page
        .session
        .run(&format!("{TYPED_HELPERS}{INTERRUPTED}"), &[])
        .await?;
    let first = out["first"].as_str().unwrap_or_default();
    let partial = out["partial"].as_str().unwrap_or_default();
    ensure(
        !partial.is_empty() && partial.len() < first.len() && first.starts_with(partial),
        || format!("the first caption was not part-typed after 300 ms: {out}"),
    )?;
    // The typing stops at once, and the part typed fades out before the
    // second caption shows (JD-136 amendment 02).
    ensure(out["right"] == json!(partial), || {
        format!(
            "the second show did not stop the typing, or showed before the first faded out: {out}"
        )
    })?;
    ensure(out["later"] == json!(["Second", "Second"]), || {
        format!("the second show did not replace the typing for good: {out}")
    })?;
    ensure(out["settled"] == json!(true), || {
        format!("the replaced caption's promise did not settle: {out}")
    })?;
    ensure(
        out["gone"] == json!(true) && out["stillGone"] == json!(true),
        || format!("hide during typing did not remove the caption for good: {out}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_typed_caption_stops_on_show_or_hide() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-interrupted",
        a_typed_caption_stops_on_show_or_hide,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_typed_caption_stops_on_show_or_hide() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-interrupted",
        a_typed_caption_stops_on_show_or_hide,
    )
    .await
}

/// Under `prefers-reduced-motion: reduce`, a typed caption shows its whole
/// text at once, and its promise resolves at once.
const REDUCED: &str = r"
return (async () => {
  const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const t0 = performance.now();
  const typing = JoeDocs.caption.show('No typing here', { type: 50 });
  const whole = shown() === 'No typing here';
  const promise = typeof typing?.then === 'function';
  await typing;
  return { reduce, whole, promise, after: performance.now() - t0 };
})();
";

async fn a_typed_caption_is_whole_under_reduced_motion(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let out = page
        .session
        .run(&format!("{TYPED_HELPERS}{REDUCED}"), &[])
        .await?;
    ensure(out["reduce"] == json!(true), || {
        format!("the browser does not prefer reduced motion: {out}")
    })?;
    ensure(
        out["whole"] == json!(true) && out["promise"] == json!(true),
        || format!("under reduced motion the caption was typed, or show gave no promise: {out}"),
    )?;
    ensure(field(&out, "after")? < 100.0, || {
        format!("under reduced motion the promise did not resolve at once: {out}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_typed_caption_is_whole_under_reduced_motion() -> TestResult<()> {
    in_browser_motion(
        Browser::Chrome,
        "caption-reduced",
        &[],
        true,
        a_typed_caption_is_whole_under_reduced_motion,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_typed_caption_is_whole_under_reduced_motion() -> TestResult<()> {
    in_browser_motion(
        Browser::Firefox,
        "caption-reduced",
        &[],
        true,
        a_typed_caption_is_whole_under_reduced_motion,
    )
    .await
}

/// In the theme `arguments[0]`: the caption's border width, the relative
/// luminance of its border and of the accent, and its box shadow's layers
/// as `[r, g, b, alpha, blur, spread]` (colours 0 to 255), with the
/// accent's colour.
const CAPTION_BORDER: &str = r"
document.documentElement.dataset.theme = arguments[0];
JoeDocs.caption.show('Border', {});
const c = document.querySelector('.caption');
const style = getComputedStyle(c);
const probe = document.createElement('span');
probe.style.color = 'var(--accent)';
document.body.append(probe);
const accent = getComputedStyle(probe).color;
probe.remove();
const parse = (text) => {
  const n = text.match(/-?[\d.]+/g).map(Number);
  const srgb = text.startsWith('color(');
  const rgb = srgb ? n.slice(0, 3).map((v) => v * 255) : n.slice(0, 3);
  return [...rgb, n.length > 3 ? n[3] : 1];
};
const lum = (text) => {
  const [r, g, b] = parse(text).slice(0, 3).map((v) => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
// Top-level commas split the layers; a layer is its colour, then lengths.
const layers = [];
let depth = 0, start = 0;
const shadow = style.boxShadow;
for (let i = 0; i <= shadow.length; i += 1) {
  const ch = shadow[i];
  if (ch === '(') { depth += 1; } else if (ch === ')') { depth -= 1; }
  if ((ch === ',' && depth === 0) || i === shadow.length) {
    const layer = shadow.slice(start, i).trim();
    const colour = layer.match(/^(rgba?\([^)]*\)|color\([^)]*\))/);
    const lengths = layer.slice(colour ? colour[0].length : 0).match(/-?[\d.]+px/g) || [];
    const px = lengths.map((l) => parseFloat(l));
    layers.push([...(colour ? parse(colour[0]) : [0, 0, 0, 0]), px[2] || 0, px[3] || 0]);
    start = i + 1;
  }
}
JoeDocs.caption.hide();
return { width: style.borderTopWidth, border: lum(style.borderTopColor), accent: lum(accent),
         accentRgb: parse(accent).slice(0, 3), layers, shadow };
";

/// The caption's border is a lighter tint of the accent, 2 px, with a soft
/// glow of the accent outside it, in the light and dark themes.
async fn the_caption_has_a_lighter_border_and_a_glow(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    for theme in ["light", "dark"] {
        let out = page.session.run(CAPTION_BORDER, &[json!(theme)]).await?;
        ensure(out["width"] == json!("2px"), || {
            format!("{theme}: the border is not 2 px: {out}")
        })?;
        ensure(field(&out, "border")? > field(&out, "accent")?, || {
            format!("{theme}: the border is not lighter than the accent: {out}")
        })?;
        let accent: Vec<f64> = out["accentRgb"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .collect();
        let glow = out["layers"].as_array().into_iter().flatten().any(|layer| {
            let l: Vec<f64> = layer
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .collect();
            l.len() == 6
                && accent.len() == 3
                && (0..3).all(|i| (l[i] - accent[i]).abs() <= 3.0)
                && (0.2..=0.5).contains(&l[3])
                && (l[4] > 0.0 || l[5] > 0.0)
        });
        ensure(glow, || {
            format!("{theme}: no glow of the accent at about 35% outside the border: {out}")
        })?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_caption_has_a_lighter_border_and_a_glow() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-border",
        the_caption_has_a_lighter_border_and_a_glow,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_caption_has_a_lighter_border_and_a_glow() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-border",
        the_caption_has_a_lighter_border_and_a_glow,
    )
    .await
}

// --- JD-136 amendment 02: a clean change from one caption to the next ---------

/// Shows `arguments[0]` whole, waits for it to fade in, then shows
/// `arguments[1]` typed at 30 ms a character, and samples every frame until
/// that `show`'s promise resolves: `{ samples: [[ms, shown, opacity,
/// count]], changes: [[ms, shown, opacity]], resolved, shownAtResolve }`.
/// `changes` are taken by a `MutationObserver` on the caption, so each is
/// the caption the moment its text changed.
const REPLACED: &str = r"
return (async () => {
  const [a, b, held] = arguments;
  const opacity = () => { const c = caption(); return c ? Number(getComputedStyle(c).opacity) : null; };
  const count = () => document.querySelectorAll('.caption').length;
  JoeDocs.caption.show(a, {});
  await sleep(400);
  const t0 = performance.now();
  const changes = [];
  const watch = new MutationObserver(() => changes.push([performance.now() - t0, shown(), opacity()]));
  watch.observe(caption(), { childList: true, subtree: true, characterData: true });
  let resolved = null;
  const typing = JoeDocs.caption.show(b, { type: 30 });
  typing.then(() => { resolved = [performance.now() - t0, shown()]; });
  const samples = [[0, shown(), opacity(), count()]];
  // A fade that makes no progress, as in a browser starved of frames.
  if (held) { caption().getAnimations().forEach((fade) => fade.pause()); }
  while (resolved === null && performance.now() - t0 < 10000) {
    await new Promise((done) => requestAnimationFrame(done));
    samples.push([performance.now() - t0, shown(), opacity(), count()]);
  }
  watch.disconnect();
  return { samples, changes, resolved: resolved && resolved[0],
           shownAtResolve: resolved && resolved[1] };
})();
";

/// A `show` while a caption is shown fades the old one out first: until
/// its opacity reaches 0 no letter of the new text shows, the old and new
/// texts are never seen together, and the new one's promise resolves once
/// it is whole.
async fn a_new_caption_waits_for_the_old_to_fade_out(page: &Page) -> TestResult<()> {
    for held in [false, true] {
        replaced_after_the_fade(page, held)
            .await
            .map_err(|e| format!("the fade held, {held}: {e}"))?;
    }
    Ok(())
}

async fn replaced_after_the_fade(page: &Page, held: bool) -> TestResult<()> {
    page.goto("/admin/").await?;
    let (a, b) = ("Old words, going away", "New caption, typed in");
    let out = page
        .session
        .run(
            &format!("{TYPED_HELPERS}{REPLACED}"),
            &[json!(a), json!(b), json!(held)],
        )
        .await?;
    let samples = out["samples"]
        .as_array()
        .ok_or_else(|| format!("no samples in {out}"))?;
    let mut old_opacity = f64::INFINITY;
    let mut first_new = None;
    for sample in samples {
        let shown = sample[1].as_str().unwrap_or_default();
        ensure(sample[3].as_u64().is_some_and(|n| n <= 1), || {
            format!("more than one caption at once: {sample}")
        })?;
        if first_new.is_none() && shown == a {
            let opacity = sample[2].as_f64().unwrap_or(-1.0);
            ensure(opacity <= old_opacity + 0.02, || {
                format!("the old caption did not fade out steadily: {sample} in {out}")
            })?;
            old_opacity = opacity;
            continue;
        }
        ensure(!shown.is_empty() && b.starts_with(shown), || {
            format!("{shown:?} is neither the old text nor the start of the new: {out}")
        })?;
        first_new.get_or_insert(sample[0].as_f64().unwrap_or(0.0));
    }
    let first_new = first_new.ok_or_else(|| format!("the new caption never showed: {out}"))?;
    ensure(first_new >= 100.0, || {
        format!(
            "the new caption showed {first_new:.0} ms after its show, before the old faded out: {out}"
        )
    })?;
    let change = out["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|change| change[1].as_str() != Some(a))
        .ok_or_else(|| format!("the caption's text never changed: {out}"))?;
    // The script waits 300 ms at most for the fade (`fadeOut` in app.js),
    // so only then may the old caption still be seen: a browser starved of
    // frames had not drawn it fading (JD-159 AMD01-REQ-01). Firefox rounds
    // its clock to 1 ms.
    let gave_up = change[0].as_f64().is_some_and(|at| at >= 299.0);
    ensure(gave_up || !held, || {
        format!("the new text did not wait for the held fade: {out}")
    })?;
    ensure(
        gave_up || change[2].as_f64().is_some_and(|o| o <= 0.02),
        || {
            format!(
                "the new text went in while the old caption was still seen (opacity {}): {out}",
                change[2]
            )
        },
    )?;
    ensure(out["shownAtResolve"] == json!(b), || {
        format!("the new caption's promise resolved before it was whole: {out}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_new_caption_waits_for_the_old_to_fade_out() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-fade-first",
        a_new_caption_waits_for_the_old_to_fade_out,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_new_caption_waits_for_the_old_to_fade_out() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-fade-first",
        a_new_caption_waits_for_the_old_to_fade_out,
    )
    .await
}

/// Quick `show` calls while a caption fades out: only the last appears;
/// a `hide` during the fade-out leaves nothing. Every text the caption
/// showed, each frame and on each change, is in `seen`; the promises of
/// the `show` calls given up settle.
const QUICK: &str = r"
return (async () => {
  const seen = new Set();
  const look = () => { const s = shown(); if (s) { seen.add(s); } };
  JoeDocs.caption.show('First caption', {});
  await sleep(400);
  const watch = new MutationObserver(look);
  watch.observe(document.body, { childList: true, subtree: true, characterData: true });
  let frames = true;
  (async () => { while (frames) { look(); await new Promise((done) => requestAnimationFrame(done)); } })();
  const second = JoeDocs.caption.show('Second caption', {});
  await sleep(30);
  const third = JoeDocs.caption.show('Third caption', {});
  const secondSettled = await Promise.race([second.then(() => true), sleep(1000).then(() => false)]);
  await third;
  await sleep(300);
  const last = shown();
  const fourth = JoeDocs.caption.show('Fourth caption', {});
  await sleep(30);
  JoeDocs.caption.hide();
  const fourthSettled = await Promise.race([fourth.then(() => true), sleep(1000).then(() => false)]);
  await sleep(400);
  frames = false;
  watch.disconnect();
  return { seen: [...seen], last, secondSettled, fourthSettled, gone: caption() === null };
})();
";

/// `show`, `show`, `show` in quick succession shows only the last, and a
/// `hide` during the fade-out leaves nothing.
async fn only_the_last_of_quick_captions_appears(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let out = page
        .session
        .run(&format!("{TYPED_HELPERS}{QUICK}"), &[])
        .await?;
    let seen: Vec<&str> = out["seen"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    ensure(
        seen.iter()
            .all(|s| ["First caption", "Third caption"].contains(s)),
        || format!("a caption given up showed: {out}"),
    )?;
    ensure(out["last"] == json!("Third caption"), || {
        format!("the last of the quick captions is not the one shown: {out}")
    })?;
    ensure(
        out["secondSettled"] == json!(true) && out["fourthSettled"] == json!(true),
        || format!("the promise of a caption given up did not settle: {out}"),
    )?;
    ensure(out["gone"] == json!(true), || {
        format!("hide during the fade-out left a caption: {out}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_only_the_last_of_quick_captions_appears() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-quick",
        only_the_last_of_quick_captions_appears,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_only_the_last_of_quick_captions_appears() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-quick",
        only_the_last_of_quick_captions_appears,
    )
    .await
}

/// Under reduced motion, a `show` while a caption is shown swaps it at once.
const SWAPPED: &str = r"
return (async () => {
  const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
  JoeDocs.caption.show('Old one', {});
  await sleep(50);
  JoeDocs.caption.show('New one', { type: 50 });
  return { reduce, now: shown(), count: document.querySelectorAll('.caption').length };
})();
";

async fn a_caption_swaps_at_once_under_reduced_motion(page: &Page) -> TestResult<()> {
    page.goto("/admin/").await?;
    let out = page
        .session
        .run(&format!("{TYPED_HELPERS}{SWAPPED}"), &[])
        .await?;
    ensure(out["reduce"] == json!(true), || {
        format!("the browser does not prefer reduced motion: {out}")
    })?;
    ensure(
        out["now"] == json!("New one") && out["count"] == json!(1),
        || format!("under reduced motion the caption was not swapped at once: {out}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_caption_swaps_at_once_under_reduced_motion() -> TestResult<()> {
    in_browser_motion(
        Browser::Chrome,
        "caption-swap-reduced",
        &[],
        true,
        a_caption_swaps_at_once_under_reduced_motion,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_caption_swaps_at_once_under_reduced_motion() -> TestResult<()> {
    in_browser_motion(
        Browser::Firefox,
        "caption-swap-reduced",
        &[],
        true,
        a_caption_swaps_at_once_under_reduced_motion,
    )
    .await
}

/// Wraps `document.startViewTransition` so that, once a transition is
/// ready, `window.captionTransition` holds the caption's pseudo-elements'
/// animations (`[pseudo-element, [animated properties]]`) and the old
/// picture's computed opacity (`null` where the browser does not give
/// one). False where the browser has no view transitions.
const WATCH_TRANSITION: &str = r"
if (typeof document.startViewTransition !== 'function') { return false; }
window.captionTransition = null;
const real = document.startViewTransition.bind(document);
document.startViewTransition = (update) => {
  const transition = real(update);
  transition.ready.then(() => {
    const animations = document.documentElement.getAnimations({ subtree: true })
      .filter((a) => (a.effect?.pseudoElement || '').includes('joedocs-caption'))
      .map((a) => [a.effect.pseudoElement, [...new Set(a.effect.getKeyframes()
        .flatMap((k) => Object.keys(k))
        .filter((k) => !['offset', 'computedOffset', 'easing', 'composite'].includes(k)))]]);
    let old = null;
    try {
      old = getComputedStyle(document.documentElement, '::view-transition-old(joedocs-caption)').opacity;
    } catch { old = null; }
    window.captionTransition = { animations, old };
  }, () => { window.captionTransition = { skipped: true }; });
  return transition;
};
return true;
";

/// On the Board, a live update's view transition moves a shown caption
/// (its group is animated) but shows no cross-faded picture of it: the old
/// picture is hidden, and neither picture fades.
async fn a_live_update_shows_no_old_caption_picture(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Moving card", "# Moving\n")
        .await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    s.wait_for(
        "the card on the Board",
        &format!("return document.getElementById('card-{id}') !== null;"),
        WAIT,
    )
    .await?;
    s.run(
        "JoeDocs.caption.show('Here', { at: '#card-' + arguments[0], placement: 'below' });",
        &[json!(id)],
    )
    .await?;
    if s.run(WATCH_TRANSITION, &[]).await? != json!(true) {
        // No view transitions in this browser: nothing is cross-faded.
        return Ok(());
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    page.server
        .mcp(
            "change_document_front_matter",
            json!({ "document_id": id, "set": { "status": "review" } }),
        )
        .await?;
    let seen = s
        .wait_for(
            "the Board's view transition",
            "return window.captionTransition;",
            WAIT,
        )
        .await?;
    ensure(seen["skipped"].is_null(), || {
        format!("the Board's view transition was skipped: {seen}")
    })?;
    let animations: Vec<(&str, Vec<&str>)> = seen["animations"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            (
                a[0].as_str().unwrap_or_default(),
                a[1].as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect(),
            )
        })
        .collect();
    ensure(
        animations
            .iter()
            .any(|(pseudo, _)| *pseudo == "::view-transition-group(joedocs-caption)"),
        || format!("the caption did not move in the view transition: {seen}"),
    )?;
    ensure(
        !animations.iter().any(|(pseudo, props)| {
            (pseudo.starts_with("::view-transition-old")
                || pseudo.starts_with("::view-transition-new"))
                && props.contains(&"opacity")
        }),
        || format!("a picture of the caption fades in the view transition: {seen}"),
    )?;
    ensure(seen["old"].is_null() || seen["old"] == json!("0"), || {
        format!("the caption's old picture shows in the view transition: {seen}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_live_update_shows_no_old_caption_picture() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "caption-no-ghost",
        a_live_update_shows_no_old_caption_picture,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_live_update_shows_no_old_caption_picture() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "caption-no-ghost",
        a_live_update_shows_no_old_caption_picture,
    )
    .await
}

// --- JD-137 STEP-11: comments in the web interface ---------------------------

/// The Tab key, as the driver sends it.
const TAB: &str = "\u{e004}";
/// The Backspace key.
const BACKSPACE: &str = "\u{e003}";

/// Adds a comment to document `id` over MCP, as the test's key, and
/// returns its ID.
async fn add_comment(server: &Server, id: &str, content: &str) -> TestResult<String> {
    let added = server
        .mcp(
            "add_comment",
            json!({ "document_id": id, "content": content }),
        )
        .await?;
    Ok(added["comment_id"]
        .as_str()
        .ok_or_else(|| format!("no comment_id in {added}"))?
        .to_owned())
}

/// On the comment page (focus in its text, as it opens), types `text`,
/// moves to Post comment with Tab and posts with Enter, then waits for the
/// tab to show comment `number` and announce it.
async fn post_by_keyboard(page: &Page, text: &str, comment: &str, number: u64) -> TestResult<()> {
    let s = &page.session;
    s.wait_for(
        "focus in the comment's text",
        "return document.activeElement?.id === 'comment-text';",
        WAIT,
    )
    .await?;
    s.type_into(&s.find("#comment-text").await?, text).await?;
    // Tab indents in the text; Escape first lets it leave (amendment 01
    // D-05).
    s.press(ESCAPE).await?;
    s.press(TAB).await?;
    s.wait_for(
        "Escape, then Tab, to reach Post comment",
        "return document.activeElement?.matches('.comment-form button[type=submit]') ?? false;",
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the Comments tab at the new comment",
        &format!(
            "return location.hash === '#c{number}' && !!document.getElementById('c{number}') && document.querySelector('.notice.ok')?.textContent.trim() === 'Comment {comment} added.';"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

/// JD-159 REQ-09: a flagged document's notice and Actions menu both open the
/// page that resolves the flag; Cancel leaves the flag, and sending a
/// comment removes it and shows the comment, marked.
async fn resolve_attention_with_a_comment(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    page.server
        .mcp(
            "change_document_front_matter",
            json!({ "document_id": id, "set": { "attention": "Which <option>?" } }),
        )
        .await?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    let on_page = "return location.pathname.endsWith('/resolve-attention') && document.activeElement?.id === 'comment-text';";
    let flagged = format!(
        "return location.pathname === '/admin/documents/{id}' && document.querySelector('.attention-notice')?.textContent.includes('Which <option>?');"
    );
    // From the notice, and back by Cancel.
    page.goto(&format!("/admin/documents/{id}")).await?;
    s.click(&s.find(".attention-notice a").await?).await?;
    s.wait_across_pages("the page, from the notice", on_page, WAIT)
        .await?;
    s.click(&s.find(".form-actions a").await?).await?;
    s.wait_across_pages("the document, still flagged", &flagged, WAIT)
        .await?;
    // From the Actions menu.
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(
        &s.find("#doc-actions a[role=\"menuitem\"][href$=\"/resolve-attention\"]")
            .await?,
    )
    .await?;
    s.wait_across_pages("the page, from the menu", on_page, WAIT)
        .await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#comment-text").await?, "Take **one**")
        .await?;
    choose_view(page, "preview").await?;
    s.wait_for(
        "the comment's preview",
        "return document.querySelector('[data-preview] strong')?.textContent === 'one';",
        WAIT,
    )
    .await?;
    s.click(
        &s.find(".comment-form .form-actions button[type=submit]")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "the Comments tab at the comment, marked",
        "return location.hash === '#c1' && document.querySelector('#c1 .comment-resolved')?.textContent.trim() === 'Resolved: Which <option>?' && document.querySelector('#c1 .comment-body strong')?.textContent === 'one';",
        WAIT,
    )
    .await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let notice = s
        .run(
            "return document.querySelectorAll('.attention-notice, [href$=\"/resolve-attention\"]').length;",
            &[],
        )
        .await?;
    ensure(notice == json!(0), || {
        format!("{notice} signs of the flag are left")
    })?;
    // The draft went with the comment.
    let drafts = s
        .run(
            "return Object.keys(localStorage).filter(k => k.includes('resolve-attention')).length;",
            &[],
        )
        .await?;
    ensure(drafts == json!(0), || format!("{drafts} drafts are left"))
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_resolve_attention_with_a_comment() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "resolve_attention_with_a_comment",
        resolve_attention_with_a_comment,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_resolve_attention_with_a_comment() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "resolve_attention_with_a_comment",
        resolve_attention_with_a_comment,
    )
    .await
}

/// A signed-in user opens the comment page from the Actions menu, posts by
/// keyboard, then replies: Reply carries `reply_to`.
async fn add_and_reply_from_the_document_page(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let s = &page.session;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(
        &s.find("#doc-actions a[role=\"menuitem\"][href$=\"/comments/new\"]")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "the comment page",
        "return location.pathname.endsWith('/comments/new') && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    post_by_keyboard(page, "First comment", &format!("{id}-1"), 1).await?;
    s.click(
        &s.find("#c1 .comment-actions a[href*=\"reply_to=\"]")
            .await?,
    )
    .await?;
    let reply_to = s
        .wait_across_pages(
            "the reply page",
            "return location.pathname.endsWith('/comments/new') && document.querySelector('input[name=reply_to]')?.value;",
            WAIT,
        )
        .await?;
    ensure(reply_to == json!(format!("{id}-1")), || {
        format!("the reply page sends reply_to {reply_to}")
    })?;
    post_by_keyboard(page, "A reply", &format!("{id}-2"), 2).await?;
    let says = s
        .run(
            "return document.querySelector('#c2 .comment-reply').textContent.trim();",
            &[],
        )
        .await?;
    ensure(says == json!(format!("Reply to {id}-1")), || {
        format!("the reply reads {says}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_add_and_reply_from_the_document_page() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "comment-add",
        add_and_reply_from_the_document_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_add_and_reply_from_the_document_page() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "comment-add",
        add_and_reply_from_the_document_page,
    )
    .await
}

/// Opens dialog `dialog` with its button, waits for it to be open with
/// focus on `focus` (a selector), then cancels it with Escape and checks
/// that focus is back on the button.
async fn open_then_escape(page: &Page, dialog: &str, focus: &str) -> TestResult<()> {
    let s = &page.session;
    let button = format!("[commandfor=\"{dialog}\"][command=\"show-modal\"]");
    s.click(&s.find(&button).await?).await?;
    s.wait_for(
        &format!("{dialog} to open with focus on {focus}"),
        &format!(
            "const d = document.getElementById('{dialog}'); return d.open && d.matches(':modal') && document.activeElement.matches('{focus}');"
        ),
        WAIT,
    )
    .await?;
    s.press(ESCAPE).await?;
    s.wait_for(
        &format!("Escape to close {dialog} and give focus back to its button"),
        &format!(
            "return !document.getElementById('{dialog}').open && document.activeElement.matches('{}');",
            button.replace('"', "\\\"")
        ),
        WAIT,
    )
    .await?;
    s.click(&s.find(&button).await?).await?;
    s.wait_for(
        &format!("{dialog} to open again"),
        &format!("return document.getElementById('{dialog}').open;"),
        WAIT,
    )
    .await?;
    Ok(())
}

/// Remove and Restore are dialogs: Escape cancels and gives focus back to
/// the button, Enter accepts (in the reason field, and on Restore, whose
/// action has focus), and Restore shows the removed text.
async fn remove_and_restore_a_comment(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    let comment = add_comment(&page.server, &id, "Worth keeping").await?;
    page.goto(&format!("/admin/documents/{id}/comments"))
        .await?;
    open_then_escape(page, "remove-c1", "#remove-c1-reason").await?;
    let s = &page.session;
    s.type_into(&s.find("#remove-c1-reason").await?, "Off topic")
        .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the removed comment's placeholder",
        &format!(
            "return !!document.querySelector('#c1.comment-removed') && document.querySelector('.notice.ok')?.textContent.trim() === 'Comment {comment} removed.';"
        ),
        WAIT,
    )
    .await?;
    open_then_escape(page, "restore-c1", "#restore-c1 button[type=submit]").await?;
    let shown = s
        .run(
            "return document.querySelector('#restore-c1 .comment-removed-text').textContent.trim();",
            &[],
        )
        .await?;
    ensure(shown == json!("Worth keeping"), || {
        format!("the Restore dialog shows {shown}")
    })?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the restored comment",
        &format!(
            "return !!document.querySelector('#c1.comment:not(.comment-removed)') && document.querySelector('.notice.ok')?.textContent.trim() === 'Comment {comment} restored.';"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_remove_and_restore_a_comment() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "comment-remove",
        remove_and_restore_a_comment,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_remove_and_restore_a_comment() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "comment-remove",
        remove_and_restore_a_comment,
    )
    .await
}

/// The Comments tab and the document page with its four tabs, in a
/// 390 px window (Firefox: 500 px, its narrowest headless window), have no
/// sideways scroll, with a long word, a table and a reply.
async fn the_comments_tab_fits_a_narrow_window(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    let first = add_comment(
        &page.server,
        &id,
        &format!(
            "A long word: {}\n\n| Column one | Column two | Column three |\n|---|---|---|\n| a | b | c |\n",
            "x".repeat(120)
        ),
    )
    .await?;
    page.server
        .mcp(
            "add_comment",
            json!({ "document_id": id, "content": "A reply", "reply_to": first }),
        )
        .await?;
    let s = &page.session;
    s.window_size(390, 900).await?;
    for path in [
        format!("/admin/documents/{id}/comments"),
        format!("/admin/documents/{id}"),
    ] {
        fits_narrow(page, &path).await?;
    }
    Ok(())
}

/// Page `path` in the narrow window has no sideways scroll.
async fn fits_narrow(page: &Page, path: &str) -> TestResult<()> {
    let s = &page.session;
    page.goto(path).await?;
    let sizes = s
        .run(
            "const e = document.documentElement; return { scroll: e.scrollWidth, client: e.clientWidth, vw: window.innerWidth };",
            &[],
        )
        .await?;
    let firefox = s
        .run("return navigator.userAgent.includes('Firefox');", &[])
        .await?
        == json!(true);
    let narrowest = if firefox { 500 } else { 390 };
    ensure(
        sizes["vw"].as_u64().is_some_and(|vw| vw <= narrowest),
        || format!("the window is not {narrowest} px or narrower: {sizes}"),
    )?;
    ensure(sizes["scroll"].as_u64() <= sizes["client"].as_u64(), || {
        format!("{path} scrolls sideways: {sizes}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_comments_tab_fits_a_narrow_window() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "comments-narrow",
        the_comments_tab_fits_a_narrow_window,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_comments_tab_fits_a_narrow_window() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "comments-narrow",
        the_comments_tab_fits_a_narrow_window,
    )
    .await
}

// --- JD-137 AMD01-03: the comment page checks the request size --------------

/// `text`'s size in a form body, as `application/x-www-form-urlencoded`
/// sends it: line breaks as CRLF, a space as `+`, letters, digits and
/// `*-._` as they are, every other byte of its UTF-8 as `%XX`.
fn form_size(text: &str) -> usize {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"*-._ ".contains(&b) {
                1
            } else {
                3
            }
        })
        .sum()
}

/// What a test draft is made of.
#[derive(Debug, Clone, Copy)]
enum Draft {
    /// Plain letters.
    Plain,
    /// Lines of `é€` (each line 21 bytes encoded, 3 characters).
    Accented,
    /// Lines of an emoji (a 4-byte character), `*-._`, which are sent as
    /// they are, and `!?,`, which are escaped (each line 31 bytes encoded,
    /// 10 characters; JD-137 AMD02-02).
    Emoji,
}

/// A draft of `kind` whose text takes `bytes` in the form body, padded
/// with letters.
fn draft(bytes: usize, kind: Draft) -> TestResult<String> {
    let line = |text: &str, size: usize| {
        format!("{}{}", text.repeat(bytes / size), "a".repeat(bytes % size))
    };
    let text = match kind {
        Draft::Plain => "a".repeat(bytes),
        Draft::Accented => line("é€\n", 21),
        Draft::Emoji => line("😀*-._!?,\n", 31),
    };
    ensure(form_size(&text) == bytes, || {
        format!("the draft takes {} bytes, not {bytes}", form_size(&text))
    })?;
    Ok(text)
}

/// The comment page's limit, and what its form sends besides the text
/// (`csrf=...&shown=...&draft_sent=...&content=`), which the test reads
/// from the page; `draft_sent` is the send's ID, 32 hex digits the editor
/// sets at the send (JD-141 AMD03-D-04).
async fn form_room(page: &Page) -> TestResult<(usize, usize)> {
    let room = page
        .session
        .run(
            "const f = document.querySelector('.comment-form'); \
             const hidden = [...f.querySelectorAll('input[type=hidden]')]; \
             if (!hidden.every((i) => /^[A-Za-z0-9_.-]*$/.test(i.name + i.value))) { return null; } \
             return { limit: Number(f.dataset.maxBytes), \
                      other: hidden.map((i) => `${i.name}=${i.name === 'draft_sent' ? '0'.repeat(32) : i.value}&`).join('').length + 'content='.length };",
            &[],
        )
        .await?;
    let limit = room["limit"]
        .as_u64()
        .ok_or_else(|| format!("no limit: {room}"))?;
    let other = room["other"]
        .as_u64()
        .ok_or_else(|| format!("no fields: {room}"))?;
    Ok((usize::try_from(limit)?, usize::try_from(other)?))
}

/// Puts `text` in the comment page's text area and clicks its submit
/// button.
async fn submit_draft(page: &Page, text: &str) -> TestResult<()> {
    let s = &page.session;
    s.run(
        "window.joedocsStayed = true; document.getElementById('comment-text').value = arguments[0];",
        &[json!(text)],
    )
    .await?;
    s.click(&s.find(".comment-form button[type=submit]").await?)
        .await
}

/// How the comment page's alert describes the encoding (JD-137
/// AMD02-REQ-02): per byte of UTF-8, true for every character.
const ENCODING_SAYS: &str = "Spaces, ASCII letters and digits, and * - . _ take 1 byte each, a line \
     break 6, and every other character 3 bytes for each byte of its UTF-8: é takes 6, € 9 and \
     an emoji 12.";

/// A draft over the limit is not sent: the page stays, says why in its
/// alert (the form's encoded size, `size`, and how the text is counted),
/// keeps the draft and the focus in the text area, and its button is not
/// busy.
async fn refused_in_the_page(page: &Page, text: &str, size: usize, what: &str) -> TestResult<()> {
    submit_draft(page, text).await?;
    page.session
        .wait_for(
            &format!("the page to refuse {what}"),
            "return document.querySelector('[data-too-long]')?.hidden === false;",
            WAIT,
        )
        .await?;
    let state = page
        .session
        .run(
            "const alert = document.querySelector('[data-too-long]'); \
             const button = document.querySelector('.comment-form button[type=submit]'); \
             const area = document.getElementById('comment-text'); \
             return { stayed: window.joedocsStayed === true, shown: !alert.hidden, \
                      says: alert.textContent, same: area.value === arguments[0], \
                      focus: document.activeElement === area, \
                      idle: !button.disabled && button.getAttribute('aria-busy') !== 'true' };",
            &[json!(text)],
        )
        .await?;
    ensure(
        state["stayed"] == json!(true)
            && state["shown"] == json!(true)
            && state["says"].as_str().is_some_and(|s| {
                s.starts_with(&format!(
                    "This is too long to send: {size} bytes once encoded, "
                )) && s.contains(ENCODING_SAYS)
                    && !s.contains("up to 9 bytes")
            })
            && state["same"] == json!(true)
            && state["focus"] == json!(true)
            && state["idle"] == json!(true),
        || format!("{what} was not refused in the page: {state}"),
    )
}

/// The add page and the edit page refuse, in the page, a plain, an
/// accented and an emoji draft one byte over the server's limit once
/// encoded, and send one that fills it exactly.
async fn the_comment_page_checks_the_request_size(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto(&format!("/admin/documents/{id}/comments/new"))
        .await?;
    let (limit, other) = form_room(page).await?;
    let room = limit - other;
    for kind in [Draft::Plain, Draft::Accented, Draft::Emoji] {
        let what = format!("a {kind:?} draft");
        refused_in_the_page(page, &draft(room + 1, kind)?, limit + 1, &what).await?;
    }
    submit_draft(page, &draft(room, Draft::Accented)?).await?;
    s.wait_across_pages(
        "the full non-ASCII comment to be saved",
        &format!(
            "return location.hash === '#c1' && document.querySelector('.notice.ok')?.textContent.trim() === 'Comment {id}-1 added.';"
        ),
        WAIT,
    )
    .await?;
    page.goto(&format!("/admin/documents/{id}/comments/1/edit"))
        .await?;
    let (limit, other) = form_room(page).await?;
    let room = limit - other;
    for kind in [Draft::Plain, Draft::Accented, Draft::Emoji] {
        let what = format!("a {kind:?} edit");
        refused_in_the_page(page, &draft(room + 1, kind)?, limit + 1, &what).await?;
    }
    submit_draft(page, &draft(room, Draft::Plain)?).await?;
    s.wait_across_pages(
        "the full plain edit to be saved",
        &format!(
            "return location.hash === '#c1' && document.querySelector('.notice.ok')?.textContent.trim() === 'Comment {id}-1 edited.';"
        ),
        WAIT,
    )
    .await?;
    // A draft of emoji and punctuation that fills the room exactly is sent:
    // the count is exact for 4-byte characters and for `*-._`.
    page.goto(&format!("/admin/documents/{id}/comments/new"))
        .await?;
    let (limit, other) = form_room(page).await?;
    submit_draft(page, &draft(limit - other, Draft::Emoji)?).await?;
    s.wait_across_pages(
        "the full emoji comment to be saved",
        &format!(
            "return location.hash === '#c2' && document.querySelector('.notice.ok')?.textContent.trim() === 'Comment {id}-2 added.';"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_comment_page_checks_the_request_size() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "comment-size",
        the_comment_page_checks_the_request_size,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_comment_page_checks_the_request_size() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "comment-size",
        the_comment_page_checks_the_request_size,
    )
    .await
}

// --- JD-141 STEP-03: the key-file forms check the request size --------------

/// The limit of the form in dialog `dialog`, and what it sends besides its
/// text area's text, which the test reads from the page.
async fn dialog_form_room(page: &Page, dialog: &str) -> TestResult<(usize, usize)> {
    let room = page
        .session
        .run(
            "const f = document.getElementById(arguments[0]).querySelector('form'); \
             const area = f.querySelector('textarea'); const kept = area.value; area.value = ''; \
             const pairs = new URLSearchParams(); \
             for (const [n, v] of new FormData(f)) { if (typeof v === 'string') { pairs.append(n, v); } } \
             area.value = kept; \
             return { limit: Number(f.dataset.maxBytes), other: pairs.toString().length };",
            &[json!(dialog)],
        )
        .await?;
    let limit = room["limit"]
        .as_u64()
        .ok_or_else(|| format!("no limit: {room}"))?;
    let other = room["other"]
        .as_u64()
        .ok_or_else(|| format!("no fields: {room}"))?;
    Ok((usize::try_from(limit)?, usize::try_from(other)?))
}

/// A key file whose text takes `bytes` in the form body: `version = 1`
/// and a comment of letters.
fn key_file_draft(bytes: usize) -> TestResult<String> {
    let head = "version = 1\n#";
    let text = format!("{head}{}", "a".repeat(bytes - form_size(head)));
    ensure(form_size(&text) == bytes, || {
        format!("the key file takes {} bytes, not {bytes}", form_size(&text))
    })?;
    Ok(text)
}

/// Opens dialog `dialog`, puts `text` in its text area and clicks Save.
async fn submit_key_file(page: &Page, dialog: &str, text: &str) -> TestResult<()> {
    let s = &page.session;
    s.run(
        "window.joedocsStayed = true; const d = document.getElementById(arguments[0]); \
         if (!d.open) { d.showModal(); } d.querySelector('textarea').value = arguments[1];",
        &[json!(dialog), json!(text)],
    )
    .await?;
    s.click(&s.find(&format!("#{dialog} button[type=submit]")).await?)
        .await
}

/// Each key-file form refuses, in the page, a key file one byte over its
/// limit once encoded, keeping the text and the focus, and sends one that
/// fills it exactly.
async fn the_key_file_forms_check_the_request_size(page: &Page) -> TestResult<()> {
    page.server.new_document("Rollout", "# Rollout\n").await?;
    let s = &page.session;
    for (path, dialog, written) in [
        (
            "/admin/front-matter",
            "server-keys",
            "location.search.includes('written')",
        ),
        (
            "/admin/projects/demo",
            "project-keys",
            "location.search.includes('keys=')",
        ),
    ] {
        page.goto(path).await?;
        let (limit, other) = dialog_form_room(page, dialog).await?;
        let over = key_file_draft(limit - other + 1)?;
        submit_key_file(page, dialog, &over).await?;
        s.wait_for(
            &format!("{path} to refuse the key file"),
            &format!(
                "return document.querySelector('#{dialog} [data-too-long]')?.hidden === false;"
            ),
            WAIT,
        )
        .await?;
        let state = s
            .run(
                "const d = document.getElementById(arguments[0]); \
                 const area = d.querySelector('textarea'); \
                 return { stayed: window.joedocsStayed === true, \
                          says: d.querySelector('[data-too-long]').textContent, \
                          same: area.value === arguments[1], focus: document.activeElement === area };",
                &[json!(dialog), json!(over)],
            )
            .await?;
        ensure(
            state["stayed"] == json!(true)
                && state["says"].as_str().is_some_and(|t| {
                    t.starts_with(&format!(
                        "This is too long to send: {} bytes once encoded, ",
                        limit + 1
                    ))
                })
                && state["same"] == json!(true)
                && state["focus"] == json!(true),
            || format!("{path} did not refuse the key file in the page: {state}"),
        )?;
        submit_key_file(page, dialog, &key_file_draft(limit - other)?).await?;
        s.wait_across_pages(
            &format!("{path} to save the full key file"),
            &format!("return document.readyState === 'complete' && {written};"),
            WAIT,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_key_file_forms_check_the_request_size() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "key-file-size",
        the_key_file_forms_check_the_request_size,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_key_file_forms_check_the_request_size() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "key-file-size",
        the_key_file_forms_check_the_request_size,
    )
    .await
}

// --- JD-141 STEP-05: the Markdown editor, on the comment page ----------------

/// The comment page's text area.
const AREA: &str = "document.getElementById('comment-text')";

/// A new document, alice signed in, and its comment page open with the
/// editor set up; returns the document's ID.
async fn open_the_editor(page: &Page) -> TestResult<String> {
    let id = page
        .server
        .new_document("Rollout", "# Rollout\n\nThe plan.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}/comments/new"))
        .await?;
    editor_ready(page).await?;
    Ok(id)
}

/// Waits for the editor's script to have set the page up.
async fn editor_ready(page: &Page) -> TestResult<()> {
    page.session
        .wait_across_pages(
            "the editor to be set up",
            "return document.readyState === 'complete' && document.querySelector('[data-editor-status]')?.textContent !== '';",
            WAIT,
        )
        .await?;
    Ok(())
}

/// Empties the text area, with focus and the cursor in it.
async fn clear_the_text(page: &Page) -> TestResult<()> {
    page.session
        .run(
            &format!(
                "const a = {AREA}; a.value = ''; a.focus(); a.setSelectionRange(0, 0); a.dispatchEvent(new Event('input', {{ bubbles: true }}));"
            ),
            &[],
        )
        .await?;
    Ok(())
}

/// Puts `text` in the text area with the selection from `from` to `to`
/// (UTF-16 offsets), focused.
async fn put_text(page: &Page, text: &str, from: usize, to: usize) -> TestResult<()> {
    let text = serde_json::to_string(text)?;
    page.session
        .run(
            &format!(
                "const a = {AREA}; a.value = {text}; a.focus(); a.setSelectionRange({from}, {to}); a.dispatchEvent(new Event('input', {{ bubbles: true }}));"
            ),
            &[],
        )
        .await?;
    Ok(())
}

/// Waits for the text area to hold `want`.
async fn text_is(page: &Page, what: &str, want: &str) -> TestResult<()> {
    let want = serde_json::to_string(want)?;
    page.session
        .wait_for(what, &format!("return {AREA}.value === {want};"), WAIT)
        .await?;
    Ok(())
}

/// Ctrl+B wraps and Ctrl+Z undoes it; Enter continues and ends lists; the
/// toolbar is one Tab stop with the arrow keys between its buttons.
async fn the_editor_formats_and_continues_lists(page: &Page) -> TestResult<()> {
    open_the_editor(page).await?;
    let s = &page.session;
    let area = s.find("#comment-text").await?;
    s.type_into(&area, "hello").await?;
    s.run(&format!("{AREA}.setSelectionRange(0, 5);"), &[])
        .await?;
    s.press_with(CONTROL, "b").await?;
    text_is(page, "Ctrl+B to wrap the selection", "**hello**").await?;
    s.press_with(CONTROL, "z").await?;
    text_is(page, "Ctrl+Z to undo the bold", "hello").await?;
    for (typed, then) in [
        ("- a", "- a\n- "),
        ("1. a", "1. a\n2. "),
        ("- [ ] a", "- [ ] a\n- [ ] "),
    ] {
        clear_the_text(page).await?;
        s.type_into(&area, typed).await?;
        s.press(ENTER).await?;
        text_is(page, &format!("Enter after {typed:?}"), then).await?;
    }
    s.press(ENTER).await?;
    text_is(page, "Enter on an empty item to end the list", "- [ ] a\n").await?;
    // One Tab stop: Escape, then Shift+Tab, from the text reaches Bold;
    // the arrows move.
    s.press(ESCAPE).await?;
    s.press_with(SHIFT, TAB).await?;
    let on =
        |selector: &str| format!("return document.activeElement?.matches('{selector}') ?? false;");
    s.wait_for(
        "Shift+Tab to reach Bold",
        &on("[data-toolbar] [data-md=bold]"),
        WAIT,
    )
    .await?;
    s.press(ARROW_RIGHT).await?;
    s.wait_for(
        "ArrowRight to reach Italic",
        &on("[data-toolbar] [data-md=italic]"),
        WAIT,
    )
    .await?;
    s.press(ARROW_LEFT).await?;
    s.press(ARROW_LEFT).await?;
    s.wait_for(
        "ArrowLeft from Bold to wrap to Markdown help, the last button",
        &on("[data-toolbar] > [data-help-button]"),
        WAIT,
    )
    .await?;
    let stops = s
        .run(
            "return [...document.querySelectorAll('[data-toolbar] > button')].filter((b) => b.tabIndex === 0).length;",
            &[],
        )
        .await?;
    ensure(stops == json!(1), || {
        format!("the toolbar has {stops} Tab stops")
    })?;
    s.press(TAB).await?;
    s.wait_for(
        "Tab from the toolbar to the text",
        &on("#comment-text"),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_editor_formats_and_continues_lists() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-format",
        the_editor_formats_and_continues_lists,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_editor_formats_and_continues_lists() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-format",
        the_editor_formats_and_continues_lists,
    )
    .await
}

/// Chooses `view` in the views menu.
async fn choose_view(page: &Page, view: &str) -> TestResult<()> {
    let s = &page.session;
    s.click(&s.find("[data-views-button]").await?).await?;
    s.wait_for(
        "the views menu to open",
        "const b = document.querySelector('[data-views-button]'); return document.getElementById(b.getAttribute('popovertarget')).matches(':popover-open');",
        WAIT,
    )
    .await?;
    s.click(&s.find(&format!("[data-view-choice={view}]")).await?)
        .await?;
    s.wait_for(
        &format!("the {view} view"),
        &format!(
            "return document.querySelector('[data-editor]').dataset.view === '{view}' && document.querySelector('[data-view-choice={view}]').getAttribute('aria-checked') === 'true';"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

/// Whether the help dialog is open as a modal, and what has the focus.
const HELP_STATE: &str = "const d = document.getElementById('comment-text-help'); return { open: d.open && d.matches(':modal'), on: document.activeElement?.outerHTML.slice(0, 80) ?? '', close: d.contains(document.activeElement) && document.activeElement.textContent === 'Close' };";

/// Waits for the help dialog to be closed with the focus on `selector`.
async fn help_closed_on(page: &Page, what: &str, selector: &str) -> TestResult<()> {
    page.session
        .wait_for(
            what,
            &format!(
                "return !document.getElementById('comment-text-help').open && (document.activeElement?.matches('{selector}') ?? false);"
            ),
            WAIT,
        )
        .await?;
    Ok(())
}

/// The Markdown help opens from its button by keyboard, as a modal with
/// the focus on Close; Escape or Close shuts it with the focus back on the
/// button; on a narrow window More opens it, it fits with no sideways
/// scroll, and the focus goes back to More (JD-141 amendment 01 D-08).
async fn the_markdown_help_opens_and_closes(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let s = &page.session;
    let opened = format!("const z = (() => {{ {HELP_STATE} }})(); return z.open && z.close;");
    for (closer, what) in [(ESCAPE, "Escape"), (ENTER, "Close")] {
        s.run(
            "document.querySelector('[data-toolbar] > [data-help-button]').focus();",
            &[],
        )
        .await?;
        s.press(ENTER).await?;
        s.wait_for("the help open, Close focused", &opened, WAIT)
            .await?;
        s.press(closer).await?;
        help_closed_on(
            page,
            &format!("{what} to close the help, the focus on its button"),
            "[data-toolbar] > [data-help-button]",
        )
        .await?;
    }
    s.window_size(390, 900).await?;
    fits_narrow(page, &format!("/admin/documents/{id}/comments/new")).await?;
    editor_ready(page).await?;
    s.click(&s.find("[data-toolbar] .editor-more-button").await?)
        .await?;
    s.click(&s.find("#comment-text-more [data-help-button]").await?)
        .await?;
    s.wait_for("More's item to open the help", &opened, WAIT)
        .await?;
    let sizes = s
        .run(
            "const d = document.getElementById('comment-text-help'); const r = d.getBoundingClientRect(); return { page: document.documentElement.scrollWidth <= document.documentElement.clientWidth, inside: d.scrollWidth <= d.clientWidth, left: r.left, right: r.right, vw: innerWidth };",
            &[],
        )
        .await?;
    ensure(
        sizes["page"] == json!(true)
            && sizes["inside"] == json!(true)
            && sizes["left"].as_f64().is_some_and(|l| l >= 0.0)
            && sizes["right"].as_f64() <= sizes["vw"].as_f64(),
        || format!("the help fits a narrow window: {sizes}"),
    )?;
    s.press(ESCAPE).await?;
    help_closed_on(
        page,
        "Escape to close the help, the focus on More",
        "[data-toolbar] .editor-more-button",
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_markdown_help_opens_and_closes() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-help",
        the_markdown_help_opens_and_closes,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_markdown_help_opens_and_closes() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-help",
        the_markdown_help_opens_and_closes,
    )
    .await
}

/// The sizes Side by side is checked by: the text area's and the
/// preview's heights, the panes' height, the toolbar's top, and how far
/// each pane is scrolled (0 to 1).
const SIDE_SIZES: &str = "const a = document.getElementById('comment-text'); const p = document.querySelector('[data-preview]'); const ratio = (e) => e.scrollHeight > e.clientHeight ? e.scrollTop / (e.scrollHeight - e.clientHeight) : 0; return { area: a.offsetHeight, preview: p.offsetHeight, panes: document.querySelector('.editor-panes').getBoundingClientRect().height, toolbar: document.querySelector('[data-toolbar]').getBoundingClientRect().top, inner: innerHeight, areaAt: ratio(a), previewAt: ratio(p), longer: p.scrollHeight > p.clientHeight };";

/// In Side by side the preview is as high as the text area and scrolls
/// with it, a long text does not stretch the editor, and the preview
/// follows a drag of the text area's grip (JD-141 amendment 01 D-07).
async fn side_by_side_keeps_the_text_areas_height(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.window_size(1280, 800).await?;
    open_the_editor(page).await?;
    let text = (1..=400)
        .map(|n| format!("Line {n} of the text."))
        .collect::<Vec<_>>()
        .join("\n\n");
    put_text(page, &text, 0, 0).await?;
    choose_view(page, "side").await?;
    s.wait_for(
        "the preview of all 400 lines",
        "const p = document.querySelector('[data-preview]'); return p.getAttribute('aria-busy') === 'false' && p.textContent.includes('Line 400 of');",
        WAIT,
    )
    .await?;
    let sizes = s.run(SIDE_SIZES, &[]).await?;
    let height = |key: &str| sizes[key].as_f64().unwrap_or(-1.0);
    ensure(
        (height("area") - height("preview")).abs() <= 1.0
            && (height("panes") - height("area")).abs() <= 1.0
            && sizes["longer"] == json!(true),
        || format!("the preview is as high as the text area, and scrolls: {sizes}"),
    )?;
    s.press_with(CONTROL, END).await?;
    s.wait_for(
        "the text at its end, the toolbar in the window, the preview at its end",
        &format!(
            "const z = (() => {{ {SIDE_SIZES} }})(); return z.areaAt > 0.99 && z.toolbar >= 0 && z.toolbar < z.inner && z.previewAt > 0.99;"
        ),
        WAIT,
    )
    .await?;
    s.run(
        "document.getElementById('comment-text').scrollTop = 0;",
        &[],
    )
    .await?;
    s.wait_for(
        "the preview back at its start",
        &format!("const z = (() => {{ {SIDE_SIZES} }})(); return z.previewAt < 0.01;"),
        WAIT,
    )
    .await?;
    let before = height("area");
    // The comment page is too short to scroll the grip up: a taller window
    // leaves room for the drag.
    s.window_size(1280, 1000).await?;
    let area = s.find("#comment-text").await?;
    let grip = s
        .run(
            "const a = document.getElementById('comment-text'); a.scrollIntoView({ block: 'start' }); const r = a.getBoundingClientRect(); return [Math.floor(r.width / 2) - 4, Math.floor(r.height / 2) - 4, Math.round(r.bottom), innerHeight];",
            &[],
        )
        .await?;
    let at = |i: usize| grip[i].as_i64().unwrap_or(0);
    ensure(at(2) + 200 < at(3), || {
        format!("the grip can be dragged 200 px down in the window: {grip}")
    })?;
    s.drag_down(&area, at(0), at(1), 200).await?;
    s.wait_for(
        "the text area 200 px taller, the preview with it",
        &format!(
            "const z = (() => {{ {SIDE_SIZES} }})(); return Math.abs(z.area - {before} - 200) <= 2 && Math.abs(z.preview - z.area) <= 1;"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_side_by_side_keeps_the_text_areas_height() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-side",
        side_by_side_keeps_the_text_areas_height,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_side_by_side_keeps_the_text_areas_height() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-side",
        side_by_side_keeps_the_text_areas_height,
    )
    .await
}

/// Preview and Side by side show the server's rendering; Escape leaves
/// full screen.
async fn the_editor_previews_and_goes_full_screen(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let s = &page.session;
    let area = s.find("#comment-text").await?;
    s.type_into(&area, &format!("Some **bold** and (({id}))."))
        .await?;
    choose_view(page, "preview").await?;
    s.wait_for(
        "the preview to show the server's rendering",
        &format!(
            "const p = document.querySelector('[data-preview]'); return !p.hidden && p.getAttribute('aria-busy') === 'false' && p.querySelector('strong')?.textContent === 'bold' && !!p.querySelector('a.quicklink[href=\"/admin/documents/{id}\"]') && {AREA}.getClientRects().length === 0;"
        ),
        WAIT,
    )
    .await?;
    choose_view(page, "side").await?;
    s.type_into(&area, " More *words*").await?;
    s.wait_for(
        "Side by side to show both, the preview following the text",
        &format!(
            "const p = document.querySelector('[data-preview]'); return !p.hidden && {AREA}.getClientRects().length > 0 && p.querySelector('em')?.textContent === 'words';"
        ),
        WAIT,
    )
    .await?;
    choose_view(page, "write").await?;
    s.click(&s.find("[data-fullscreen-button]").await?).await?;
    s.wait_for(
        "full screen",
        "return document.querySelector('[data-editor]').hasAttribute('data-fullscreen') && document.querySelector('[data-fullscreen-button]').getAttribute('aria-pressed') === 'true';",
        WAIT,
    )
    .await?;
    s.run(&format!("{AREA}.focus();"), &[]).await?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "Escape to leave full screen",
        "return !document.querySelector('[data-editor]').hasAttribute('data-fullscreen') && !document.documentElement.classList.contains('editor-fullscreen');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_editor_previews_and_goes_full_screen() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-preview",
        the_editor_previews_and_goes_full_screen,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_editor_previews_and_goes_full_screen() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-preview",
        the_editor_previews_and_goes_full_screen,
    )
    .await
}

/// The quick-link picker lists documents for a query; Enter inserts
/// `((ID))` and gives focus back to the text.
async fn the_picker_inserts_a_quick_link(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let s = &page.session;
    let area = s.find("#comment-text").await?;
    s.type_into(&area, "See ").await?;
    s.click(&s.find("[data-toolbar] [data-md=quick]").await?)
        .await?;
    s.wait_for(
        "the picker to open with focus in its box",
        "const d = document.getElementById('comment-text-picker'); return d.open && d.matches(':modal') && document.activeElement?.matches('[data-picker-query]');",
        WAIT,
    )
    .await?;
    s.type_into(&s.find("[data-picker-query]").await?, "Rollout")
        .await?;
    s.wait_for(
        "the picker to list the document",
        &format!(
            "return document.querySelector('[data-picker-list] [role=option][aria-selected=true]')?.dataset.id === '{id}';"
        ),
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    text_is(
        page,
        "Enter to insert the quick link",
        &format!("See (({id}))"),
    )
    .await?;
    s.wait_for(
        "the picker closed, focus back in the text",
        "return !document.getElementById('comment-text-picker').open && document.activeElement?.id === 'comment-text';",
        WAIT,
    )
    .await?;
    // Escape cancels, focus back in the text, nothing inserted.
    s.click(&s.find("[data-toolbar] [data-md=quick]").await?)
        .await?;
    s.wait_for(
        "the picker to open again",
        "return document.getElementById('comment-text-picker').open;",
        WAIT,
    )
    .await?;
    // With text in its box: Escape cancels the dialog, not only the text.
    s.type_into(&s.find("[data-picker-query]").await?, "Roll")
        .await?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "Escape to close the picker, focus back in the text",
        "return !document.getElementById('comment-text-picker').open && document.activeElement?.id === 'comment-text';",
        WAIT,
    )
    .await?;
    text_is(page, "nothing more inserted", &format!("See (({id}))")).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_picker_inserts_a_quick_link() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-picker",
        the_picker_inserts_a_quick_link,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_picker_inserts_a_quick_link() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-picker",
        the_picker_inserts_a_quick_link,
    )
    .await
}

/// The browser's `joedocs-draft:` keys.
const DRAFT_KEYS: &str =
    "return Object.keys(localStorage).filter((k) => k.startsWith('joedocs-draft:')).sort();";

/// Nothing but a v2 draft of the signed-in user is restored on `path`,
/// whose draft is kept under `key` (JD-141 amendment 01 D-01): raw text
/// and the throwaway demo's JSON under the key, and an older key, are
/// removed unseen; another user's draft is not this page's.
async fn only_v2_drafts_come_back(page: &Page, path: &str, key: &str) -> TestResult<()> {
    let s = &page.session;
    s.run(
        "const key = arguments[0]; localStorage.setItem(key, 'raw text'); localStorage.setItem(key.replace('v2:alice:', ''), 'old format'); localStorage.setItem(key.replace(':alice:', ':bob:'), JSON.stringify({ v: 2, text: 'Bob', base: '', at: 1 }));",
        &[json!(key)],
    )
    .await?;
    page.goto(path).await?;
    editor_ready(page).await?;
    let left = s.run(DRAFT_KEYS, &[]).await?;
    let shown = s.run(&format!("return {AREA}.value;"), &[]).await?;
    ensure(
        shown == json!("") && left == json!([key.replace(":alice:", ":bob:")]),
        || format!("no draft shown ({shown}), the bad ones removed: {left}"),
    )?;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ text: '{\"text\":\"x\"}', at: 1, base: '' }));",
        &[json!(key)],
    )
    .await?;
    page.goto(path).await?;
    editor_ready(page).await?;
    s.wait_for(
        "the demo's JSON to be dropped unseen",
        &format!(
            "return {AREA}.value === '' && localStorage.getItem('{key}') === null && document.querySelector('[data-draft-notice]').getClientRects().length === 0;"
        ),
        WAIT,
    )
    .await?;
    s.run(
        "localStorage.removeItem(arguments[0].replace(':alice:', ':bob:'));",
        &[json!(key)],
    )
    .await?;
    Ok(())
}

/// A draft survives a reload with its notice; Discard removes it; a
/// refused save keeps it; posting removes it on the page it lands on;
/// signing out removes every draft. Only a v2 draft of the signed-in user
/// is ever restored (JD-141 amendment 01 D-01, D-02).
async fn the_editor_keeps_drafts(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let path = format!("/admin/documents/{id}/comments/new");
    let key = format!("joedocs-draft:v2:alice:/admin/documents/{id}/comments");
    let s = &page.session;
    only_v2_drafts_come_back(page, &path, &key).await?;
    s.type_into(&s.find("#comment-text").await?, "Half a thought")
        .await?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    s.wait_for(
        "the draft to come back with its notice",
        &format!(
            "return {AREA}.value === 'Half a thought' && document.querySelector('[data-draft-notice]').getClientRects().length > 0;"
        ),
        WAIT,
    )
    .await?;
    s.click(&s.find("[data-draft-discard]").await?).await?;
    s.wait_for(
        "Discard to empty the text and drop the draft",
        &format!(
            "return {AREA}.value === '' && document.querySelector('[data-draft-notice]').getClientRects().length === 0 && !Object.keys(localStorage).some((k) => k.startsWith('joedocs-draft:'));"
        ),
        WAIT,
    )
    .await?;
    s.type_into(&s.find("#comment-text").await?, "Sent at last")
        .await?;
    let kept = s
        .run(
            "const d = JSON.parse(localStorage.getItem(arguments[0])); return [d.v, d.text, d.base, typeof d.at];",
            &[json!(key)],
        )
        .await?;
    ensure(kept == json!([2, "Sent at last", "", "number"]), || {
        format!("the draft is kept as {kept}")
    })?;
    // A refused save keeps the text as the draft: blank text is refused
    // by the server, and comes back on the next visit.
    s.run(
        &format!(
            "const a = {AREA}; a.value = '   '; a.dispatchEvent(new Event('input', {{ bubbles: true }})); localStorage.removeItem(arguments[0]); a.form.requestSubmit();"
        ),
        &[json!(key)],
    )
    .await?;
    s.wait_across_pages(
        "the refused page, its text kept as the draft",
        &format!(
            "return location.pathname.endsWith('/comments') && document.readyState === 'complete' && document.querySelector('.notice.error') !== null && JSON.parse(localStorage.getItem('{key}') ?? 'null')?.text === '   ';"
        ),
        WAIT,
    )
    .await?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    s.wait_for(
        "the refused text to come back",
        &format!(
            "return {AREA}.value === '   ' && document.querySelector('[data-draft-notice]').getClientRects().length > 0;"
        ),
        WAIT,
    )
    .await?;
    s.run(
        &format!(
            "const a = {AREA}; a.value = 'Sent at last'; a.dispatchEvent(new Event('input', {{ bubbles: true }}));"
        ),
        &[],
    )
    .await?;
    s.click(&s.find(".comment-form button[type=submit]").await?)
        .await?;
    s.wait_across_pages(
        "the Comments tab after posting, with no draft left",
        "return location.pathname.endsWith('/comments') && document.readyState === 'complete' && !Object.keys(localStorage).some((k) => k.startsWith('joedocs-draft:'));",
        WAIT,
    )
    .await?;
    s.run(
        "localStorage.setItem('joedocs-draft:/a', 'x'); localStorage.setItem('joedocs-draft:/b?reply_to=JD-1-1', 'y'); localStorage.setItem('joedocs-theme', 'dark');",
        &[],
    )
    .await?;
    s.run(
        "document.querySelector('form[action=\"/admin/logout\"]').requestSubmit();",
        &[],
    )
    .await?;
    s.wait_across_pages(
        "the sign-in page, with no draft left and other settings kept",
        "return location.pathname === '/admin/login' && document.readyState === 'complete' && !Object.keys(localStorage).some((k) => k.startsWith('joedocs-draft:')) && localStorage.getItem('joedocs-theme') === 'dark';",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_editor_keeps_drafts() -> TestResult<()> {
    in_browser(Browser::Chrome, "editor-drafts", the_editor_keeps_drafts).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_editor_keeps_drafts() -> TestResult<()> {
    in_browser(Browser::Firefox, "editor-drafts", the_editor_keeps_drafts).await
}

/// Tab nests a list item by its parent's marker and Shift+Tab takes it
/// back; selected list lines move together; elsewhere Tab is a tab
/// character; Ctrl+Z undoes each; Escape, then Tab or Shift+Tab, leaves
/// the text, once (JD-141 amendment 01 D-05).
async fn the_editor_indents_with_tab(page: &Page) -> TestResult<()> {
    open_the_editor(page).await?;
    let s = &page.session;
    let described = s
        .run(
            &format!("const a = {AREA}; return document.getElementById(a.getAttribute('aria-describedby'))?.textContent ?? '';"),
            &[],
        )
        .await?;
    ensure(
        described
            .as_str()
            .is_some_and(|t| t.contains("Escape, then Tab")),
        || format!("the text names the way out: {described}"),
    )?;
    put_text(page, "- b\n- a", 7, 7).await?;
    s.press(TAB).await?;
    text_is(page, "Tab nests a bullet by 2", "- b\n  - a").await?;
    s.press_with(CONTROL, "z").await?;
    text_is(page, "Ctrl+Z undoes the nesting", "- b\n- a").await?;
    s.press(TAB).await?;
    s.press_with(SHIFT, TAB).await?;
    text_is(page, "Shift+Tab takes it back", "- b\n- a").await?;
    s.press_with(CONTROL, "z").await?;
    text_is(page, "Ctrl+Z undoes Shift+Tab", "- b\n  - a").await?;
    put_text(page, "1. b\n2. a", 9, 9).await?;
    s.press(TAB).await?;
    text_is(page, "Tab nests a number by 3, as 1.", "1. b\n   1. a").await?;
    put_text(page, "- x\n- a\n- [ ] b\n- c", 4, 19).await?;
    s.press(TAB).await?;
    text_is(
        page,
        "three selected list lines move together",
        "- x\n  - a\n  - [ ] b\n  - c",
    )
    .await?;
    s.press_with(SHIFT, TAB).await?;
    text_is(page, "and back", "- x\n- a\n- [ ] b\n- c").await?;
    put_text(page, "plain", 2, 2).await?;
    s.press(TAB).await?;
    text_is(page, "Tab on a plain line is a tab", "pl\tain").await?;
    s.press_with(CONTROL, "z").await?;
    text_is(page, "Ctrl+Z undoes the tab", "plain").await?;
    put_text(page, "    four\n\tone", 0, 13).await?;
    s.press_with(SHIFT, TAB).await?;
    text_is(page, "Shift+Tab removes four spaces or a tab", "four\none").await?;
    let on =
        |selector: &str| format!("return document.activeElement?.matches('{selector}') ?? false;");
    // Escape, then a letter, disarms: Tab indents again.
    put_text(page, "", 0, 0).await?;
    s.press(ESCAPE).await?;
    s.type_into(&s.find("#comment-text").await?, "x").await?;
    s.press(TAB).await?;
    text_is(page, "a key after Escape disarms it", "x\t").await?;
    s.press(ESCAPE).await?;
    s.press(TAB).await?;
    s.wait_for(
        "Escape, then Tab, to Post comment",
        &on(".comment-form button[type=submit]"),
        WAIT,
    )
    .await?;
    s.press_with(SHIFT, TAB).await?;
    s.wait_for("Shift+Tab back to the text", &on("#comment-text"), WAIT)
        .await?;
    s.press(TAB).await?;
    text_is(page, "once back, Tab indents", "x\t\t").await?;
    s.press(ESCAPE).await?;
    s.press_with(SHIFT, TAB).await?;
    s.wait_for(
        "Escape, then Shift+Tab, to the toolbar",
        &on("[data-toolbar] > button"),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_editor_indents_with_tab() -> TestResult<()> {
    in_browser(Browser::Chrome, "editor-tab", the_editor_indents_with_tab).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_editor_indents_with_tab() -> TestResult<()> {
    in_browser(Browser::Firefox, "editor-tab", the_editor_indents_with_tab).await
}

/// Opens the editor's `menu` (heading or callout) by keyboard from its
/// toolbar button, moves `down` items with the arrow key, and presses
/// Enter.
async fn choose_from(page: &Page, menu: &str, down: usize) -> TestResult<()> {
    let s = &page.session;
    s.run(
        &format!("document.querySelector('[data-toolbar] [data-md-menu={menu}]').focus();"),
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_for(
        &format!("the {menu} menu to open, its first item focused"),
        &format!(
            "const m = document.getElementById('comment-text-{menu}'); return m.matches(':popover-open') && m.contains(document.activeElement);"
        ),
        WAIT,
    )
    .await?;
    for _ in 0..down {
        s.press(ARROW_DOWN).await?;
    }
    s.press(ENTER).await?;
    Ok(())
}

/// The heading button's menu sets level 1, 2 or 3, replacing a heading's
/// own; the callout button's inserts the kind chosen; Ctrl+Z undoes each;
/// Escape closes a menu with focus back on its button (JD-141 amendment 01
/// D-06).
async fn the_editor_offers_heading_levels_and_callout_kinds(page: &Page) -> TestResult<()> {
    open_the_editor(page).await?;
    let s = &page.session;
    s.type_into(&s.find("#comment-text").await?, "Title")
        .await?;
    choose_from(page, "heading", 2).await?;
    text_is(page, "Heading 3", "### Title").await?;
    choose_from(page, "heading", 0).await?;
    text_is(page, "Heading 1 over Heading 3", "# Title").await?;
    s.press_with(CONTROL, "z").await?;
    text_is(page, "Ctrl+Z back to Heading 3", "### Title").await?;
    s.run(
        "document.querySelector('[data-toolbar] [data-md-menu=heading]').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "Escape to close the menu, focus back on its button",
        "return !document.getElementById('comment-text-heading').matches(':popover-open') && document.activeElement?.matches('[data-md-menu=heading]');",
        WAIT,
    )
    .await?;
    clear_the_text(page).await?;
    choose_from(page, "callout", 2).await?;
    text_is(page, "a Warning callout", "> [!warning] Title\n> Text").await?;
    let selected = s
        .run(
            &format!("const a = {AREA}; return a.value.slice(a.selectionStart, a.selectionEnd);"),
            &[],
        )
        .await?;
    ensure(selected == json!("Title"), || {
        format!("the callout's title is selected: {selected}")
    })?;
    s.press_with(CONTROL, "z").await?;
    text_is(page, "Ctrl+Z to undo the callout", "").await?;
    for (down, kind) in [(0, "note"), (1, "tip"), (3, "danger"), (4, "abstract")] {
        clear_the_text(page).await?;
        choose_from(page, "callout", down).await?;
        text_is(page, kind, &format!("> [!{kind}] Title\n> Text")).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_editor_offers_heading_levels_and_callout_kinds() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-menus",
        the_editor_offers_heading_levels_and_callout_kinds,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_editor_offers_heading_levels_and_callout_kinds() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-menus",
        the_editor_offers_heading_levels_and_callout_kinds,
    )
    .await
}

/// At 390 px (500 px in headless Firefox) nothing scrolls sideways, the
/// less-used buttons are under More, which works, and Side by side is
/// gone.
async fn the_editor_fits_a_narrow_window(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let s = &page.session;
    s.window_size(390, 900).await?;
    let path = format!("/admin/documents/{id}/comments/new");
    fits_narrow(page, &path).await?;
    editor_ready(page).await?;
    let shown = s
        .run(
            "const seen = (q) => document.querySelector(q).getClientRects().length > 0; return { notice: seen('[data-draft-notice]'), preview: seen('[data-preview]'), bold: seen('[data-toolbar] [data-md=bold]'), heading: seen('[data-toolbar] [data-md-menu=heading]'), more: seen('[data-toolbar] .editor-more-button'), rows: Math.round(document.querySelector('[data-toolbar]').getBoundingClientRect().height / document.querySelector('[data-toolbar] [data-md=bold]').getBoundingClientRect().height) };",
            &[],
        )
        .await?;
    ensure(
        shown["notice"] == json!(false)
            && shown["preview"] == json!(false)
            && shown["bold"] == json!(true)
            && shown["heading"] == json!(false)
            && shown["more"] == json!(true)
            && shown["rows"].as_u64() == Some(1),
        || format!("the narrow toolbar shows {shown}"),
    )?;
    // The View menu, open, has no Side by side.
    s.click(&s.find("[data-views-button]").await?).await?;
    s.wait_for(
        "the View menu to open without Side by side",
        "return document.getElementById('comment-text-views').matches(':popover-open') && document.querySelector('[data-view-choice=preview]').getClientRects().length > 0 && document.querySelector('[data-view-choice=side]').getClientRects().length === 0;",
        WAIT,
    )
    .await?;
    s.press(ESCAPE).await?;
    s.click(&s.find("[data-toolbar] .editor-more-button").await?)
        .await?;
    s.wait_for(
        "the More menu to open",
        "return document.getElementById('comment-text-more').matches(':popover-open');",
        WAIT,
    )
    .await?;
    // The same choices as the wide toolbar's menus, in labelled groups.
    let offered = s
        .run(
            "const m = document.getElementById('comment-text-more'); const all = (g) => [...m.querySelectorAll(`[role=group][aria-label=${g}] [role=menuitem]`)].map((b) => b.dataset.level ?? b.dataset.kind); return [all('Heading'), all('Callout')];",
            &[],
        )
        .await?;
    ensure(
        offered
            == json!([
                ["1", "2", "3"],
                ["note", "tip", "warning", "danger", "abstract"]
            ]),
        || format!("More offers the heading levels and callout kinds: {offered}"),
    )?;
    s.click(
        &s.find("#comment-text-more [data-md=heading][data-level=\"2\"]")
            .await?,
    )
    .await?;
    text_is(page, "More's Heading to start the line", "## ").await?;
    s.wait_for(
        "the More menu closed",
        "return !document.getElementById('comment-text-more').matches(':popover-open') && document.activeElement?.id === 'comment-text';",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_editor_fits_a_narrow_window() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "editor-narrow",
        the_editor_fits_a_narrow_window,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_editor_fits_a_narrow_window() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "editor-narrow",
        the_editor_fits_a_narrow_window,
    )
    .await
}

// --- The Cancel link (JD-141 REQ-14) -----------------------------------------

/// The comment page's Cancel link has no background of its own, in both
/// themes: it sat on a box of the surface colour, tight around its text
/// (seen first in Firefox's light theme), because `.button.secondary` gave
/// it a background without a button's padding and border. It keeps the
/// Post button's height and line.
async fn the_cancel_link_has_no_box(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let s = &page.session;
    for theme in ["light", "dark"] {
        s.run(
            &format!("localStorage.setItem('joedocs-theme', '{theme}');"),
            &[],
        )
        .await?;
        page.goto(&format!("/admin/documents/{id}/comments/new"))
            .await?;
        editor_ready(page).await?;
        let seen = s
            .run(
                "const cancel = document.querySelector('.comment-form .form-actions a.button.secondary'); const post = document.querySelector('.comment-form .form-actions button[type=submit]'); const c = getComputedStyle(cancel); const a = cancel.getBoundingClientRect(); const b = post.getBoundingClientRect(); return { theme: document.documentElement.dataset.theme, background: c.backgroundColor, border: c.borderTopColor, height: Math.round(a.height) === Math.round(b.height), line: Math.abs((a.top + a.height / 2) - (b.top + b.height / 2)) < 1 };",
                &[],
            )
            .await?;
        ensure(
            seen["theme"] == theme
                && seen["background"] == "rgba(0, 0, 0, 0)"
                && seen["border"] == "rgba(0, 0, 0, 0)"
                && seen["height"] == true
                && seen["line"] == true,
            || {
                format!(
                    "{theme}: the Cancel link has a box of its own, or is off the button's line: {seen}"
                )
            },
        )?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_cancel_link_has_no_box() -> TestResult<()> {
    in_browser(Browser::Chrome, "cancel-link", the_cancel_link_has_no_box).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_cancel_link_has_no_box() -> TestResult<()> {
    in_browser(Browser::Firefox, "cancel-link", the_cancel_link_has_no_box).await
}

// --- The edit page (JD-141 REQ-08) ---------------------------------------------

const EDIT_AREA: &str = "document.getElementById('document-text')";

/// Opens document `id`'s page, then its edit page from the Actions menu
/// by keyboard: Enter on the button, the arrow keys to Edit, Enter.
async fn open_edit_by_keyboard(page: &Page, id: &str) -> TestResult<()> {
    page.goto(&format!("/admin/documents/{id}")).await?;
    let s = &page.session;
    s.run(
        "document.getElementById('doc-actions-button').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_for(
        "the Actions menu to open with focus on its first item",
        "return document.getElementById('doc-actions').matches(':popover-open') && document.activeElement?.closest('#doc-actions') !== null;",
        WAIT,
    )
    .await?;
    for _ in 0..8 {
        let on_edit = s
            .run(
                "return document.activeElement?.textContent === 'Edit';",
                &[],
            )
            .await?;
        if on_edit == true {
            break;
        }
        s.press(ARROW_DOWN).await?;
    }
    s.wait_for(
        "focus on Edit",
        "return document.activeElement?.textContent === 'Edit';",
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the edit page",
        "return location.pathname.endsWith('/edit') && document.readyState === 'complete' && document.activeElement?.id === 'document-text';",
        WAIT,
    )
    .await?;
    Ok(())
}

/// A signed-in user reaches the edit page from the Actions menu by
/// keyboard, saves by keyboard, and, with the page open again, sees the
/// warning a write by an agent brings, with a link to the diff; the text
/// typed stays.
async fn edit_from_the_document_page(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    open_edit_by_keyboard(page, &id).await?;
    let s = &page.session;
    editor_ready(page).await?;
    // Type at the end, then save from the summary field with Enter.
    s.run(
        &format!(
            "const a = {EDIT_AREA}; a.focus(); a.setSelectionRange(a.value.length, a.value.length);"
        ),
        &[],
    )
    .await?;
    s.type_into(&s.find("#document-text").await?, "Second.\n")
        .await?;
    s.click(&s.find("#edit-summary").await?).await?;
    s.type_into(&s.find("#edit-summary").await?, "Add a line")
        .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the document page with its notice",
        "return !location.pathname.endsWith('/edit') && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Saved');",
        WAIT,
    )
    .await?;
    let body = s
        .run(
            "return document.querySelector('.markdown')?.textContent ?? '';",
            &[],
        )
        .await?;
    ensure(body.as_str().is_some_and(|t| t.contains("Second.")), || {
        format!("the saved text is shown: {body}")
    })?;
    // Open again, then an agent writes: the warning shows, the text stays.
    page.goto(&format!("/admin/documents/{id}/edit")).await?;
    editor_ready(page).await?;
    s.run(
        &format!("const a = {EDIT_AREA}; a.value += 'Mine.'; a.dispatchEvent(new Event('input', {{ bubbles: true }}));"),
        &[],
    )
    .await?;
    // The page holds revision 2; the stream needs a moment to open.
    s.wait_for(
        "the page to follow the document's stream",
        "return document.querySelector('form[data-edit-stream]')?.hasAttribute('data-following');",
        WAIT,
    )
    .await?;
    page.server
        .update_document(&id, 2, "# Field notes\n\nAn agent's text.\n")
        .await?;
    let warning = s
        .wait_for(
            "the change warning",
            "const n = document.querySelector('[data-edit-changed]'); return n && !n.hidden && n.querySelector('a')?.getAttribute('href');",
            WAIT,
        )
        .await?;
    ensure(
        warning.as_str() == Some(&*format!("/admin/documents/{id}/diff?from=2&to=3")),
        || format!("the warning links to the diff: {warning}"),
    )?;
    let kept = s
        .run(&format!("return {EDIT_AREA}.value.endsWith('Mine.');"), &[])
        .await?;
    ensure(kept == true, || "the text typed is kept".to_owned())?;
    Ok(())
}

// --- JD-141 amendment 01 D-03: stale drafts ---------------------------------

/// Appends `text` to the edit page's text area as typing would.
async fn append_text(page: &Page, area: &str, text: &str) -> TestResult<()> {
    page.session
        .run(
            &format!(
                "const a = {area}; a.value += arguments[0]; a.dispatchEvent(new Event('input', {{ bubbles: true }}));"
            ),
            &[json!(text)],
        )
        .await?;
    Ok(())
}

/// Opens `path` and waits for the stale draft's notice, which names both
/// revisions; the form then saves against `from`.
async fn reopen_stale(page: &Page, path: &str, from: u64, now: u64) -> TestResult<()> {
    page.goto(path).await?;
    editor_ready(page).await?;
    page.session
        .wait_for(
            "the stale draft's notice",
            &format!(
                "const n = document.querySelector('[data-draft-stale]'); return n && !n.hidden && n.textContent.includes('revision {from}') && n.textContent.includes('revision {now}') && n.querySelector('a[target=_blank]') !== null && document.querySelector('input[name=revision]').value === '{from}';"
            ),
            WAIT,
        )
        .await?;
    // The live warning comes with the page's stream, and moves what is under
    // it: before it shows, a click may miss.
    page.session
        .wait_for(
            "the live warning above the stale draft",
            "return !document.querySelector('form[data-edit-stream]') || document.querySelector('[data-edit-changed]')?.hidden === false;",
            WAIT,
        )
        .await?;
    Ok(())
}

/// Sends the edit form, and waits for the page it lands on to say `what`
/// (a `.notice.ok` or `.notice.error` text start).
async fn save_and_see(page: &Page, notice: &str, what: &str) -> TestResult<()> {
    let s = &page.session;
    s.run(
        "document.querySelector('form.document-edit').requestSubmit();",
        &[],
    )
    .await?;
    s.wait_across_pages(
        &format!("the page after saving to say {what}"),
        &format!(
            "return document.readyState === 'complete' && (document.querySelector('{notice}')?.textContent ?? '').includes('{what}');"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

/// A draft kept at revision 2 of a document whose file then changed is
/// saved against revision 2, so it is refused with the text kept, even
/// after the diff is opened in the same tab; Use revision 3 then saves it.
/// A change to another file only does not stop the save.
async fn a_stale_draft_saves_against_its_revision(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let id = server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    server
        .mcp(
            "new_document_file",
            json!({ "document_id": id, "file": "log", "content": "Log.\n", "expected_revision": 1 }),
        )
        .await?;
    sign_in_as_a_user(page).await?;
    let path = format!("/admin/documents/{id}/edit");
    page.goto(&path).await?;
    editor_ready(page).await?;
    append_text(page, EDIT_AREA, "Mine.\n").await?;
    server
        .update_document(&id, 2, "# Field notes\n\nAn agent's text.\n")
        .await?;
    reopen_stale(page, &path, 2, 3).await?;
    save_and_see(
        page,
        ".notice.error",
        "changed since you opened this page at revision 2",
    )
    .await?;
    // Leaving for the diff in this tab, then coming back, keeps the text.
    page.goto(&format!("/admin/documents/{id}/diff?from=2"))
        .await?;
    reopen_stale(page, &path, 2, 3).await?;
    let s = &page.session;
    s.click(&s.find("[data-draft-stale] [data-use-revision]").await?)
        .await?;
    save_and_see(page, ".notice.ok", "Saved").await?;
    let text = server
        .mcp("get_document", json!({ "document_id": id }))
        .await?;
    ensure(
        text["markdown"]
            .as_str()
            .is_some_and(|m| m.contains("Mine.")),
        || format!("the draft was saved over revision 3: {text}"),
    )?;
    // Revision 4 now; a draft kept there survives a change to the log.
    page.goto(&path).await?;
    editor_ready(page).await?;
    append_text(page, EDIT_AREA, "Again.\n").await?;
    server
        .mcp(
            "update_document",
            json!({ "document_id": id, "file": "log", "content": "Log, later.\n", "expected_revision": 4 }),
        )
        .await?;
    reopen_stale(page, &path, 4, 5).await?;
    save_and_see(page, ".notice.ok", "Saved").await?;
    Ok(())
}

// --- JD-147 MED-06, MED-03 and LOW-02 (JD-141 amendment 01) -----------------

/// A save the size check stops in the page keeps following the document:
/// an agent's write after it still shows the warning and its diff link.
async fn a_stopped_save_keeps_the_live_warning(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}/edit")).await?;
    editor_ready(page).await?;
    let s = &page.session;
    let following =
        "return document.querySelector('form[data-edit-stream]')?.hasAttribute('data-following');";
    s.wait_for("the page to follow the document's stream", following, WAIT)
        .await?;
    s.run(
        "const f = document.querySelector('form.document-edit'); f.dataset.maxBytes = '10'; f.requestSubmit();",
        &[],
    )
    .await?;
    s.wait_for(
        "the size check to stop the save",
        "const n = document.querySelector('[data-too-long]'); return !!n && !n.hidden;",
        WAIT,
    )
    .await?;
    s.wait_for("the stream to stay open", following, WAIT)
        .await?;
    page.server
        .update_document(&id, 1, "# Field notes\n\nAn agent's text.\n")
        .await?;
    let warning = s
        .wait_for(
            "the change warning after the stopped save",
            "const n = document.querySelector('[data-edit-changed]'); return n && !n.hidden && n.querySelector('a[target=_blank]')?.getAttribute('href');",
            WAIT,
        )
        .await?;
    ensure(
        warning.as_str() == Some(&*format!("/admin/documents/{id}/diff?from=1&to=2")),
        || format!("the warning links to the diff: {warning}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_stopped_save_keeps_the_live_warning() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "stopped-save",
        a_stopped_save_keeps_the_live_warning,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_stopped_save_keeps_the_live_warning() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "stopped-save",
        a_stopped_save_keeps_the_live_warning,
    )
    .await
}

/// In the quick-link picker, while the reply for a new query is held
/// back, Enter, the down arrow then Enter, and a click insert nothing from
/// the old query's rows.
async fn the_picker_never_inserts_an_old_row(page: &Page) -> TestResult<()> {
    let id = open_the_editor(page).await?;
    let s = &page.session;
    s.click(&s.find("[data-toolbar] [data-md=quick]").await?)
        .await?;
    s.type_into(&s.find("[data-picker-query]").await?, "Rollout")
        .await?;
    let row = format!("[data-picker-list] [role=option][data-id=\"{id}\"]");
    s.wait_for(
        "the picker to list the document",
        &format!("return !!document.querySelector('{row}');"),
        WAIT,
    )
    .await?;
    s.run(HOLD_SUGGESTIONS, &[]).await?;
    s.type_into(&s.find("[data-picker-query]").await?, " zzz")
        .await?;
    s.wait_for(
        "the request for the new query, the old rows gone",
        &format!(
            "return window.joedocsHeld > 0 && !document.querySelector('{row}') && document.querySelectorAll('[data-picker-list] [role=option]').length === 0;"
        ),
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.press(ARROW_DOWN).await?;
    s.press(ENTER).await?;
    s.run("document.querySelector('[data-picker-list]').click();", &[])
        .await?;
    let state = s
        .run(
            &format!(
                "return {{ open: document.getElementById('comment-text-picker').open, text: {AREA}.value }};"
            ),
            &[],
        )
        .await?;
    s.run("window.joedocsRelease();", &[]).await?;
    ensure(state == json!({ "open": true, "text": "" }), || {
        format!("nothing old was inserted: {state}")
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_picker_never_inserts_an_old_row() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "picker-old-rows",
        the_picker_never_inserts_an_old_row,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_picker_never_inserts_an_old_row() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "picker-old-rows",
        the_picker_never_inserts_an_old_row,
    )
    .await
}

/// On the create page in Preview, choosing another project renders the
/// preview again for it: a preview request names the new project.
async fn the_preview_follows_the_project(page: &Page) -> TestResult<()> {
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    sign_in_as_a_user(page).await?;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    let s = &page.session;
    // Every preview request's project, in order.
    s.run(
        "const real = window.fetch; window.joedocsPreviews = []; window.fetch = (...args) => { if (String(args[0]).includes('/admin/preview')) window.joedocsPreviews.push(new URLSearchParams(args[1]?.body).get('project')); return real(...args); };",
        &[],
    )
    .await?;
    s.type_into(&s.find("#document-text").await?, "See [[Field notes]].")
        .await?;
    choose_view(page, "preview").await?;
    let rendered = |project: &str| {
        format!(
            "const p = document.querySelector('[data-preview]'); return !p.hidden && p.getAttribute('aria-busy') === 'false' && window.joedocsPreviews.at(-1) === '{project}';"
        )
    };
    s.wait_for("the preview for demo", &rendered("demo"), WAIT)
        .await?;
    s.run(
        "const p = document.getElementById('new-project'); p.value = 'other'; p.dispatchEvent(new Event('change', { bubbles: true }));",
        &[],
    )
    .await?;
    s.wait_for(
        "the preview rendered again for other",
        &rendered("other"),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_preview_follows_the_project() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "preview-project",
        the_preview_follows_the_project,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_preview_follows_the_project() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "preview-project",
        the_preview_follows_the_project,
    )
    .await
}

/// Wraps the page's `fetch` for preview requests: after
/// `window.joedocsHoldNext = true`, the next preview reply is held back
/// until a later one has come back, so the earlier reply arrives last.
async fn hold_preview_replies(page: &Page) -> TestResult<()> {
    page.session
        .run(
            "const real = window.fetch; let release = null; window.joedocsHoldNext = false; window.fetch = async (...args) => { const reply = await real(...args); if (!String(args[0]).includes('/admin/preview')) return reply; if (window.joedocsHoldNext) { window.joedocsHoldNext = false; await new Promise((r) => { release = r; }); return reply; } if (release) { const r = release; release = null; setTimeout(r, 50); } return reply; };",
            &[],
        )
        .await?;
    Ok(())
}

/// Waits for the preview to show `wanted` and not `unwanted`, and checks it
/// still does once a held-back reply has had time to arrive.
async fn preview_shows(page: &Page, wanted: &str, unwanted: &str) -> TestResult<()> {
    let s = &page.session;
    let check = format!(
        "const p = document.querySelector('[data-preview]'); const a = document.querySelector('[data-editor] textarea'); return !p.hidden && p.getAttribute('aria-busy') === 'false' && a.value.includes({w}) && p.textContent.includes({w}) && !p.textContent.includes({u});",
        w = json!(wanted),
        u = json!(unwanted),
    );
    s.wait_for(&format!("the preview to show {wanted}"), &check, WAIT)
        .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let still = s.run(&check, &[]).await?;
    ensure(still == json!(true), || {
        format!("an earlier reply replaced the preview of {wanted}")
    })?;
    Ok(())
}

/// JD-141 AMD03-D-03: whenever the editor replaces the text (the draft an
/// untouched create page takes on a project change, Restore it, Discard),
/// Preview renders it again, and an earlier reply arriving last never
/// replaces it.
async fn the_preview_follows_replaced_text(page: &Page) -> TestResult<()> {
    let server = &page.server;
    cli(
        server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    let id = server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    let keep = "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: arguments[1], base: arguments[2], at: 1 }));";
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    hold_preview_replies(page).await?;
    s.type_into(&s.find("#document-text").await?, "Typed for demo")
        .await?;
    choose_view(page, "preview").await?;
    preview_shows(page, "Typed for demo", "Other draft").await?;
    // An untouched page: its text back to the page's own, then another
    // project with a draft.
    s.run(
        "const a = document.getElementById('document-text'); a.value = ''; a.dispatchEvent(new Event('input', { bubbles: true }));",
        &[],
    )
    .await?;
    s.run(
        keep,
        &[json!(create_key("other")), json!("Other draft"), json!("")],
    )
    .await?;
    s.run("window.joedocsHoldNext = true;", &[]).await?;
    choose_project(page, "other").await?;
    preview_shows(page, "Other draft", "Typed for demo").await?;
    // Restore it, with a text of the page's own (the restored draft).
    s.run(
        keep,
        &[json!(create_key("demo")), json!("Demo draft"), json!("")],
    )
    .await?;
    s.run("window.joedocsHoldNext = true;", &[]).await?;
    choose_project(page, "demo").await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    preview_shows(page, "Demo draft", "Other draft").await?;
    // Discard, on an edit page whose draft came back.
    let path = format!("/admin/documents/{id}/edit");
    s.run(
        keep,
        &[
            json!(format!("joedocs-draft:v2:alice:{path}")),
            json!("# Field notes\n\nRestored text.\n"),
            json!("1"),
        ],
    )
    .await?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    hold_preview_replies(page).await?;
    choose_view(page, "preview").await?;
    preview_shows(page, "Restored text.", "First.").await?;
    choose_view(page, "write").await?;
    s.run("window.joedocsHoldNext = true;", &[]).await?;
    choose_view(page, "preview").await?;
    s.click(&s.find("[data-draft-discard]").await?).await?;
    preview_shows(page, "First.", "Restored text.").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_preview_follows_replaced_text() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "preview-replaced-text",
        the_preview_follows_replaced_text,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_preview_follows_replaced_text() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "preview-replaced-text",
        the_preview_follows_replaced_text,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_stale_draft_saves_against_its_revision() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "stale-draft",
        a_stale_draft_saves_against_its_revision,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_stale_draft_saves_against_its_revision() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "stale-draft",
        a_stale_draft_saves_against_its_revision,
    )
    .await
}

/// The same for a project's `ABOUT.md`: a draft kept at project revision
/// 0 is refused once an agent wrote revision 1, and Use revision 1 on the
/// conflict notice saves it.
async fn a_stale_project_file_draft_is_refused(page: &Page) -> TestResult<()> {
    let server = &page.server;
    sign_in_as_a_user(page).await?;
    let path = "/admin/projects/demo/edit?file=about";
    page.goto(path).await?;
    editor_ready(page).await?;
    let area = "document.getElementById('project-text')";
    append_text(page, area, "Ours.\n").await?;
    server
        .mcp(
            "update_project",
            json!({ "project": "demo", "file": "ABOUT", "content": "# About\n\nTheirs.\n", "expected_revision": 0 }),
        )
        .await?;
    reopen_stale(page, path, 0, 1).await?;
    save_and_see(
        page,
        ".notice.error",
        "changed since you opened this page at revision 0",
    )
    .await?;
    let s = &page.session;
    let link = s
        .run(
            "return document.querySelector('.notice.error a[target=_blank]')?.getAttribute('href');",
            &[],
        )
        .await?;
    ensure(
        link == json!("/admin/projects/demo/diff?file=ABOUT&from=0"),
        || format!("the conflict links to the file's changes: {link}"),
    )?;
    s.click(&s.find(".notice.error [data-use-revision]").await?)
        .await?;
    save_and_see(page, ".notice.ok", "Wrote ABOUT.md").await?;
    // The page the save landed on removed the draft it sent (AMD02-D-02).
    let kept = kept_draft(
        page,
        "joedocs-draft:v2:alice:/admin/projects/demo/files?file=about",
    )
    .await?;
    ensure(kept.is_null(), || {
        format!("the save removed its draft: {kept}")
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_stale_project_file_draft_is_refused() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "stale-project-draft",
        a_stale_project_file_draft_is_refused,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_stale_project_file_draft_is_refused() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "stale-project-draft",
        a_stale_project_file_draft_is_refused,
    )
    .await
}

/// The text of the draft kept under `key`, whether a send marked it
/// (JD-141 AMD02-D-02, AMD03-D-04), and its base; null when there is none.
async fn kept_draft(page: &Page, key: &str) -> TestResult<Value> {
    page.session
        .run(
            "const v = localStorage.getItem(arguments[0]); if (v === null) return null; const d = JSON.parse(v); return [d.text, d.sent !== undefined, d.base];",
            &[json!(key)],
        )
        .await
}

/// JD-141 AMD02-D-02 and AMD03-D-04: a save removes its own draft, its
/// result address naming its send's ID; loading that page again leaves a
/// draft a later send marked (a send that never reached the server), and
/// one marked `sent: true` by an unreleased build; a send the page stops
/// (the size check) does not mark the draft.
async fn a_result_page_removes_only_the_draft_it_sent(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let id = server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    let path = format!("/admin/documents/{id}/edit");
    let key = format!("joedocs-draft:v2:alice:{path}");
    page.goto(&path).await?;
    editor_ready(page).await?;
    append_text(page, EDIT_AREA, "Mine.\n").await?;
    save_and_see(page, ".notice.ok", "Saved").await?;
    let s = &page.session;
    let result = s
        .run("return location.pathname + location.search;", &[])
        .await?;
    let result = result.as_str().ok_or("no result address")?.to_owned();
    let sent = result.split("sent=").nth(1).unwrap_or("");
    ensure(
        result.contains("done=edited")
            && sent.len() == 32
            && sent.bytes().all(|b| b.is_ascii_hexdigit()),
        || format!("the result page names its send: {result}"),
    )?;
    let kept = kept_draft(page, &key).await?;
    ensure(kept.is_null(), || {
        format!("the save removed its draft: {kept}")
    })?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    append_text(page, EDIT_AREA, "Later.\n").await?;
    // A later send that never reaches the server: a listener after the
    // editor's stops it, once the editor has marked the draft.
    s.run(
        "window.addEventListener('submit', (e) => e.preventDefault()); document.querySelector('form.document-edit').requestSubmit();",
        &[],
    )
    .await?;
    let result_again = async || -> TestResult<Value> {
        page.goto(&result).await?;
        s.wait_for(
            "the result page again",
            "return document.readyState === 'complete' && document.querySelector('main[data-draft-done][data-draft-sent]') !== null;",
            WAIT,
        )
        .await?;
        kept_draft(page, &key).await
    };
    let kept = result_again().await?;
    ensure(
        kept[0].as_str().is_some_and(|t| t.contains("Later.")) && kept[1] == json!(true),
        || format!("the later send's draft stays: {kept}"),
    )?;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'Older build', base: '1', at: 1, sent: true }));",
        &[json!(key)],
    )
    .await?;
    let kept = result_again().await?;
    ensure(kept == json!(["Older build", true, "1"]), || {
        format!("a draft marked by an unreleased build stays: {kept}")
    })?;
    s.run("localStorage.removeItem(arguments[0]);", &[json!(key)])
        .await?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    append_text(page, EDIT_AREA, "Stopped.\n").await?;
    s.run(
        "const f = document.querySelector('form.document-edit'); f.dataset.maxBytes = '10'; f.requestSubmit();",
        &[],
    )
    .await?;
    s.wait_for(
        "the size check to stop the send",
        "return !document.querySelector('form.document-edit [data-too-long]').hidden;",
        WAIT,
    )
    .await?;
    let kept = kept_draft(page, &key).await?;
    ensure(kept[1] == json!(false), || {
        format!("a stopped send leaves the draft unmarked: {kept}")
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_result_page_removes_only_the_draft_it_sent() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "result-removes-sent-draft",
        a_result_page_removes_only_the_draft_it_sent,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_result_page_removes_only_the_draft_it_sent() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "result-removes-sent-draft",
        a_result_page_removes_only_the_draft_it_sent,
    )
    .await
}

/// JD-141 AMD02-D-03: when the browser stops keeping drafts, the editor
/// says so once; a refused save's page then shows the text it was sent,
/// not an older draft still in storage, and keeps that text with the
/// form's revision.
async fn a_refused_page_keeps_the_text_it_was_sent(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let id = server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    let path = format!("/admin/documents/{id}/edit");
    let key = format!("joedocs-draft:v2:alice:{path}");
    page.goto(&path).await?;
    editor_ready(page).await?;
    append_text(page, EDIT_AREA, "Mine.\n").await?;
    let s = &page.session;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'An older draft', base: '1', at: 1 })); Storage.prototype.setItem = () => { throw new DOMException('full', 'QuotaExceededError'); };",
        &[json!(key)],
    )
    .await?;
    append_text(page, EDIT_AREA, "More.\n").await?;
    let said = s
        .run(
            "const n = document.querySelectorAll('[data-draft-unkept]'); return n.length === 1 && !n[0].hidden;",
            &[],
        )
        .await?;
    ensure(said == json!(true), || {
        format!("the editor says it keeps no draft: {said}")
    })?;
    server
        .update_document(&id, 1, "# Field notes\n\nAn agent's text.\n")
        .await?;
    save_and_see(
        page,
        ".notice.error",
        "changed since you opened this page at revision 1",
    )
    .await?;
    editor_ready(page).await?;
    let shown = s
        .run(
            "return [document.getElementById('document-text').value.includes('More.'), document.querySelector('[data-draft-notice]').hidden, document.querySelector('input[name=revision]').value];",
            &[],
        )
        .await?;
    ensure(shown == json!([true, true, "1"]), || {
        format!("the refused page shows the text it was sent: {shown}")
    })?;
    let kept = kept_draft(page, &key).await?;
    ensure(
        kept[0].as_str().is_some_and(|t| t.contains("More.")) && kept[2] == json!("1"),
        || format!("the refused text is the draft, at revision 1: {kept}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_refused_page_keeps_the_text_it_was_sent() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "refused-page-text",
        a_refused_page_keeps_the_text_it_was_sent,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_refused_page_keeps_the_text_it_was_sent() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "refused-page-text",
        a_refused_page_keeps_the_text_it_was_sent,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_edit_from_the_document_page() -> TestResult<()> {
    in_browser(Browser::Chrome, "edit-page", edit_from_the_document_page).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_edit_from_the_document_page() -> TestResult<()> {
    in_browser(Browser::Firefox, "edit-page", edit_from_the_document_page).await
}

// --- Create new document (JD-141 REQ-09) -----------------------------------------

/// A signed-in user creates a note from the Documents page by keyboard:
/// New document, the title (focused first), the text, the tags, Enter.
async fn create_from_the_documents_page(page: &Page) -> TestResult<()> {
    sign_in_as_a_user(page).await?;
    page.goto("/admin/documents").await?;
    let s = &page.session;
    s.run(
        "document.querySelector('.page-head a.button[href=\"/admin/documents/new\"]').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the create page, the title focused",
        "return location.pathname === '/admin/documents/new' && document.readyState === 'complete' && document.activeElement?.id === 'new-title';",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#new-title").await?, "Typed by keyboard")
        .await?;
    s.run("document.getElementById('document-text').focus();", &[])
        .await?;
    s.type_into(&s.find("#document-text").await?, "# Typed\n\nA new note.")
        .await?;
    // The create page's draft keeps its project (amendment 01 D-01).
    let project = s
        .run(
            "const d = JSON.parse(localStorage.getItem('joedocs-draft:v2:alice:/admin/documents?project=demo')); return d.project !== '' && d.project === document.getElementById('new-project').value;",
            &[],
        )
        .await?;
    ensure(project == json!(true), || {
        format!("the draft keeps the project: {project}")
    })?;
    s.run("document.getElementById('edit-tags').focus();", &[])
        .await?;
    s.type_into(&s.find("#edit-tags").await?, "keyboard")
        .await?;
    // The first Enter makes the tag a capsule, the second creates.
    s.press(ENTER).await?;
    s.press(ENTER).await?;
    let shown = s
        .wait_across_pages(
            "the new document's page",
            "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Created') && document.querySelector('h1')?.textContent;",
            WAIT,
        )
        .await?;
    ensure(
        shown
            .as_str()
            .is_some_and(|t| t.contains("Typed by keyboard")),
        || format!("the new document's page: {shown}"),
    )?;
    // The page the save landed on removed its draft.
    let kept = s
        .run(
            "return localStorage.getItem('joedocs-draft:v2:alice:/admin/documents?project=demo');",
            &[],
        )
        .await?;
    ensure(kept.is_null(), || format!("the draft is gone: {kept}"))?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_create_from_the_documents_page() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "create-page",
        create_from_the_documents_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_create_from_the_documents_page() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "create-page",
        create_from_the_documents_page,
    )
    .await
}

/// The create page's key for `project`'s draft (JD-141 AMD02-D-01).
fn create_key(project: &str) -> String {
    format!("joedocs-draft:v2:alice:/admin/documents?project={project}")
}

/// Chooses `project` on the create page, as a person does.
async fn choose_project(page: &Page, project: &str) -> TestResult<()> {
    page.session
        .run(
            "const p = document.getElementById('new-project'); p.value = arguments[0]; p.dispatchEvent(new Event('change', { bubbles: true }));",
            &[json!(project)],
        )
        .await?;
    Ok(())
}

/// The create page's text, whether the restored-draft notice and the
/// choice are hidden, and the drafts kept for demo and other.
async fn create_state(page: &Page) -> TestResult<Value> {
    page.session
        .run(
            "const text = (k) => { const v = localStorage.getItem(k); return v === null ? null : JSON.parse(v).text; }; return [document.getElementById('document-text').value, document.querySelector('[data-draft-notice]').hidden, document.querySelector('[data-draft-choice]').hidden, text(arguments[0]), text(arguments[1])];",
            &[json!(create_key("demo")), json!(create_key("other"))],
        )
        .await
}

/// JD-141 AMD02-D-01: the create page keeps a draft per project. Demo's
/// draft does not show on other's page, an untouched page takes the chosen
/// project's draft, and demo's page restores it; the key without a
/// project, from unreleased builds, is removed.
async fn create_drafts_stay_with_their_project(page: &Page) -> TestResult<()> {
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.run(
        "localStorage.setItem('joedocs-draft:v2:alice:/admin/documents', JSON.stringify({ v: 2, text: 'Unscoped', base: '', at: 1 }));",
        &[],
    )
    .await?;
    s.type_into(&s.find("#document-text").await?, "Demo draft")
        .await?;
    page.goto("/admin/documents/new?project=other").await?;
    editor_ready(page).await?;
    let state = create_state(page).await?;
    ensure(state == json!(["", true, true, "Demo draft", null]), || {
        format!("other's page shows no draft of demo's: {state}")
    })?;
    let unscoped = s
        .run(
            "return localStorage.getItem('joedocs-draft:v2:alice:/admin/documents');",
            &[],
        )
        .await?;
    ensure(unscoped.is_null(), || {
        format!("the key without a project is removed: {unscoped}")
    })?;
    choose_project(page, "demo").await?;
    let state = create_state(page).await?;
    ensure(
        state == json!(["Demo draft", false, true, "Demo draft", null]),
        || format!("an untouched page takes demo's draft: {state}"),
    )?;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    let state = create_state(page).await?;
    ensure(
        state == json!(["Demo draft", false, true, "Demo draft", null]),
        || format!("demo's page restores demo's draft: {state}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_create_drafts_stay_with_their_project() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "create-drafts-per-project",
        create_drafts_stay_with_their_project,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_create_drafts_stay_with_their_project() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "create-drafts-per-project",
        create_drafts_stay_with_their_project,
    )
    .await
}

/// JD-141 AMD02-D-01: choosing another project moves a typed draft to it,
/// and never replaces a different draft of that project before the user
/// chooses: Keep this text replaces it, Restore it brings it back and
/// leaves the text under the old project.
async fn a_project_change_never_overwrites_a_draft(page: &Page) -> TestResult<()> {
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Mine")
        .await?;
    choose_project(page, "other").await?;
    let state = create_state(page).await?;
    ensure(state == json!(["Mine", true, true, null, "Mine"]), || {
        format!("the draft moved to other: {state}")
    })?;
    let keep = "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: arguments[1], base: '', at: 1 }));";
    s.run(keep, &[json!(create_key("demo")), json!("Earlier demo")])
        .await?;
    choose_project(page, "demo").await?;
    let state = create_state(page).await?;
    ensure(
        state == json!(["Mine", true, false, "Earlier demo", "Mine"]),
        || format!("demo's draft is offered, nothing overwritten: {state}"),
    )?;
    s.click(&s.find("[data-draft-keep-text]").await?).await?;
    let state = create_state(page).await?;
    ensure(state == json!(["Mine", true, true, "Mine", null]), || {
        format!("Keep this text replaced demo's draft: {state}")
    })?;
    s.run(keep, &[json!(create_key("other")), json!("Earlier other")])
        .await?;
    choose_project(page, "other").await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    let state = create_state(page).await?;
    ensure(
        state == json!(["Earlier other", false, true, "Mine", "Earlier other"]),
        || format!("Restore it brought other's draft back and kept the text under demo: {state}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_project_change_never_overwrites_a_draft() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "create-draft-choice",
        a_project_change_never_overwrites_a_draft,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_project_change_never_overwrites_a_draft() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "create-draft-choice",
        a_project_change_never_overwrites_a_draft,
    )
    .await
}

/// The create page while the project choice may be open: the address,
/// whether the notice asks for a choice, whether Restore it has the focus,
/// whether Create shows it is busy, and demo's and other's drafts with
/// their `sent` marks.
async fn choice_state(page: &Page) -> TestResult<Value> {
    page.session
        .run(
            "const d = (k) => { const v = localStorage.getItem(k); if (v === null) return null; const j = JSON.parse(v); return [j.text, j.sent ?? null]; }; const b = document.querySelector('form.document-edit button[type=submit]'); return [location.pathname, !(document.querySelector('[data-draft-choice-ask]')?.hidden ?? true), document.activeElement?.matches('[data-draft-restore]') ?? false, b ? b.disabled || b.hasAttribute('aria-busy') : null, d(arguments[0]), d(arguments[1])];",
            &[json!(create_key("demo")), json!(create_key("other"))],
        )
        .await
}

/// JD-141 AMD03-D-01: while the create page asks which draft to keep,
/// neither Create nor Enter sends the form, and neither project's draft
/// changes; after Keep this text, a refused create keeps the text under
/// the chosen project, and after Restore it, Create sends the restored
/// draft.
async fn create_waits_for_the_project_choice(page: &Page) -> TestResult<()> {
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#new-title").await?, "Chosen").await?;
    s.type_into(&s.find("#document-text").await?, "Mine")
        .await?;
    let keep = "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: arguments[1], base: '', at: 1 }));";
    s.run(keep, &[json!(create_key("other")), json!("Earlier other")])
        .await?;
    choose_project(page, "other").await?;
    let waiting = json!([
        "/admin/documents/new",
        true,
        true,
        false,
        ["Mine", null],
        ["Earlier other", null]
    ]);
    s.click(&s.find("form.document-edit button[type=submit]").await?)
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let state = choice_state(page).await?;
    ensure(state == waiting, || {
        format!("Create waits for the choice: {state}")
    })?;
    s.run("document.getElementById('new-title').focus();", &[])
        .await?;
    s.press(ENTER).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let state = choice_state(page).await?;
    ensure(state == waiting, || {
        format!("Enter waits for the choice: {state}")
    })?;
    s.click(&s.find("[data-draft-keep-text]").await?).await?;
    let asked = s
        .run(
            "return document.querySelector('[data-draft-choice-ask]').hidden;",
            &[],
        )
        .await?;
    ensure(asked == json!(true), || {
        format!("the request for a choice goes with it: {asked}")
    })?;
    s.run(
        "document.getElementById('new-title').value = '   '; document.querySelector('form.document-edit').requestSubmit();",
        &[],
    )
    .await?;
    s.wait_across_pages(
        "the refused create page",
        "return document.readyState === 'complete' && location.pathname === '/admin/documents' && document.querySelector('.notice.error[role=alert]:not([data-too-long])') !== null;",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    let state = create_state(page).await?;
    ensure(state == json!(["Mine", true, true, null, "Mine"]), || {
        format!("the refused create keeps the text under other: {state}")
    })?;
    s.run(keep, &[json!(create_key("demo")), json!("Earlier demo")])
        .await?;
    choose_project(page, "demo").await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    s.run(
        "document.getElementById('new-title').value = 'Chosen'; document.querySelector('form.document-edit').requestSubmit();",
        &[],
    )
    .await?;
    let created = s
        .wait_across_pages(
            "the new document's page",
            "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Created') && [location.pathname, document.querySelector('main').textContent.includes('Earlier demo')];",
            WAIT,
        )
        .await?;
    ensure(
        created[0]
            .as_str()
            .is_some_and(|p| p.starts_with("/admin/documents/DEMO-"))
            && created[1] == json!(true),
        || format!("Create sent demo's restored draft: {created}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_create_waits_for_the_project_choice() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "create-choice-stops-send",
        create_waits_for_the_project_choice,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_create_waits_for_the_project_choice() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "create-choice-stops-send",
        create_waits_for_the_project_choice,
    )
    .await
}

/// JD-141 AMD04-D-01: when the offered project's draft has gone before
/// Restore it (another tab saved or discarded it), the text's draft moves
/// to the chosen project and the page says so; Create then sends it
/// there, and its result page leaves no copy under either key.
async fn restore_it_when_the_offered_draft_has_gone(page: &Page) -> TestResult<()> {
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Mine")
        .await?;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'Earlier other', base: '', at: 1 }));",
        &[json!(create_key("other"))],
    )
    .await?;
    choose_project(page, "other").await?;
    // Another tab saves or discards other's draft.
    s.run(
        "localStorage.removeItem(arguments[0]);",
        &[json!(create_key("other"))],
    )
    .await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    let gone = "const g = document.querySelector('[data-draft-gone]'); return [g !== null && !g.hidden, g?.querySelector('[data-draft-gone-project]')?.textContent ?? null, document.activeElement?.id ?? null];";
    let state = create_state(page).await?;
    let said = s.run(gone, &[]).await?;
    ensure(
        state == json!(["Mine", true, true, null, "Mine"])
            && said == json!([true, "other", "document-text"]),
        || format!("the text's draft moved to other, saying so: {state} {said}"),
    )?;
    s.run(
        "document.getElementById('new-title').value = 'Moved'; document.querySelector('form.document-edit').requestSubmit();",
        &[],
    )
    .await?;
    let created = s
        .wait_across_pages(
            "the new document's page",
            "return document.readyState === 'complete' && document.querySelector('.notice.ok[role=status]')?.textContent.startsWith('Created') && [location.pathname, document.querySelector('main').textContent.includes('Mine')];",
            WAIT,
        )
        .await?;
    let kept = s
        .run(
            "return [localStorage.getItem(arguments[0]), localStorage.getItem(arguments[1])];",
            &[json!(create_key("demo")), json!(create_key("other"))],
        )
        .await?;
    ensure(
        created[0]
            .as_str()
            .is_some_and(|p| p.starts_with("/admin/documents/OTHER-"))
            && created[1] == json!(true)
            && kept == json!([null, null]),
        || format!("Create sent the text to other and left no draft: {created} {kept}"),
    )?;
    // The line goes with the next project change.
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Again")
        .await?;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'Earlier other', base: '', at: 1 }));",
        &[json!(create_key("other"))],
    )
    .await?;
    choose_project(page, "other").await?;
    s.run(
        "localStorage.removeItem(arguments[0]);",
        &[json!(create_key("other"))],
    )
    .await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    choose_project(page, "demo").await?;
    let said = s.run(gone, &[]).await?;
    ensure(said[0] == json!(false), || {
        format!("a project change hides the line: {said}")
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_restore_it_when_the_offered_draft_has_gone() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "create-choice-draft-gone",
        restore_it_when_the_offered_draft_has_gone,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_restore_it_when_the_offered_draft_has_gone() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "create-choice-draft-gone",
        restore_it_when_the_offered_draft_has_gone,
    )
    .await
}

/// Focuses `button` and presses Enter on it, as a keyboard user does, then
/// says whether the View button has the focus, the editor's view, and the
/// id of what has the focus.
async fn press_in_editor(page: &Page, button: &str) -> TestResult<Value> {
    let s = &page.session;
    s.run(
        "document.querySelector(arguments[0]).focus();",
        &[json!(button)],
    )
    .await?;
    s.press(ENTER).await?;
    s.run(
        "const a = document.activeElement; return [a?.matches('[data-views-button]') ?? false, document.querySelector('[data-editor]').dataset.view, a?.id ?? null];",
        &[],
    )
    .await
}

/// The create page for demo with "Mine" typed and other's draft kept, in
/// `view`, with other chosen so the choice shows.
async fn create_choice_in(page: &Page, view: &str) -> TestResult<()> {
    let s = &page.session;
    s.run("localStorage.clear();", &[]).await?;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Mine")
        .await?;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'Earlier other', base: '', at: 1 }));",
        &[json!(create_key("other"))],
    )
    .await?;
    if view != "write" {
        choose_view(page, view).await?;
    }
    choose_project(page, "other").await?;
    Ok(())
}

/// JD-141 AMD05-D-01: a draft notice's button that goes away leaves the
/// focus on the text area, or in Preview, where the text area is hidden,
/// on the View button; the view stays as chosen.
async fn draft_buttons_keep_the_focus_in_the_editor(page: &Page) -> TestResult<()> {
    cli(
        page.server.dir.path(),
        &[
            "project", "add", "other", "--key", "OTHER", "--title", "Other",
        ],
    )?;
    sign_in_as_a_user(page).await?;
    let in_preview = json!([true, "preview", null]);
    let focus_id = |v: &Value| {
        if v[2] == json!("") {
            json!([v[0], v[1], null])
        } else {
            v.clone()
        }
    };
    create_choice_in(page, "preview").await?;
    let restored = focus_id(&press_in_editor(page, "[data-draft-restore]").await?);
    let text = create_state(page).await?;
    ensure(
        restored == in_preview && text[0] == json!("Earlier other"),
        || format!("Restore it in Preview: {restored} {text}"),
    )?;
    create_choice_in(page, "preview").await?;
    page.session
        .run(
            "localStorage.removeItem(arguments[0]);",
            &[json!(create_key("other"))],
        )
        .await?;
    let gone = focus_id(&press_in_editor(page, "[data-draft-restore]").await?);
    ensure(gone == in_preview, || {
        format!("Restore it in Preview, the draft gone: {gone}")
    })?;
    create_choice_in(page, "preview").await?;
    let kept = focus_id(&press_in_editor(page, "[data-draft-keep-text]").await?);
    ensure(kept == in_preview, || {
        format!("Keep this text in Preview: {kept}")
    })?;
    create_choice_in(page, "write").await?;
    let written = press_in_editor(page, "[data-draft-keep-text]").await?;
    ensure(written == json!([false, "write", "document-text"]), || {
        format!("Keep this text in Write: {written}")
    })?;
    edit_notices_keep_the_focus(page).await
}

/// The edit page's Discard and "use revision", in Preview.
async fn edit_notices_keep_the_focus(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let s = &page.session;
    let id = server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    let path = format!("/admin/documents/{id}/edit");
    let keep = "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: '# Field notes\\n\\nRestored text.\\n', base: '1', at: 1 }));";
    let key = json!(format!("joedocs-draft:v2:alice:{path}"));
    s.run(keep, std::slice::from_ref(&key)).await?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    s.wait_for(
        "the restored draft's notice",
        "const n = document.querySelector('[data-draft-notice]'); return n && !n.hidden;",
        WAIT,
    )
    .await?;
    choose_view(page, "preview").await?;
    let discarded = press_in_editor(page, "[data-draft-notice] [data-draft-discard]").await?;
    ensure(
        discarded[0] == json!(true) && discarded[1] == json!("preview"),
        || format!("Discard in Preview: {discarded}"),
    )?;
    server
        .update_document(&id, 1, "# Field notes\n\nAn agent's text.\n")
        .await?;
    s.run(keep, &[key]).await?;
    reopen_stale(page, &path, 1, 2).await?;
    choose_view(page, "preview").await?;
    let used = press_in_editor(page, "[data-draft-stale] [data-use-revision]").await?;
    ensure(
        used[0] == json!(true) && used[1] == json!("preview"),
        || format!("use revision in Preview: {used}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_draft_buttons_keep_the_focus_in_the_editor() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "draft-buttons-focus",
        draft_buttons_keep_the_focus_in_the_editor,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_draft_buttons_keep_the_focus_in_the_editor() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "draft-buttons-focus",
        draft_buttons_keep_the_focus_in_the_editor,
    )
    .await
}

/// JD-141 AMD03-D-02: a send with the page's own text (only the tags
/// changed) leaves the draft another tab keeps for the same form, whether
/// the save succeeds or the send never reaches the server. The tests drive
/// one window, so the other tab's write is made to storage here, after the
/// page has loaded, as that tab's would be.
async fn an_unchanged_send_leaves_drafts_alone(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let id = server
        .new_document("Field notes", "# Field notes\n\nFirst.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    let path = format!("/admin/documents/{id}/edit");
    let key = format!("joedocs-draft:v2:alice:{path}");
    let other = "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'The other tab', base: '1', at: 1 }));";
    let s = &page.session;
    page.goto(&path).await?;
    editor_ready(page).await?;
    s.run(other, &[json!(key)]).await?;
    // A listener after the editor's stops the send, as a send that never
    // reaches the server leaves the page.
    s.run(
        "window.addEventListener('submit', (e) => e.preventDefault()); document.getElementById('edit-tags').value = 'later'; document.querySelector('form.document-edit').requestSubmit();",
        &[],
    )
    .await?;
    let kept = kept_draft(page, &key).await?;
    ensure(kept == json!(["The other tab", false, "1"]), || {
        format!("a send that never arrived left the other tab's draft: {kept}")
    })?;
    s.run("localStorage.removeItem(arguments[0]);", &[json!(key)])
        .await?;
    page.goto(&path).await?;
    editor_ready(page).await?;
    s.run(other, &[json!(key)]).await?;
    s.run("document.getElementById('edit-tags').value = 'later';", &[])
        .await?;
    save_and_see(page, ".notice.ok", "Saved").await?;
    let kept = kept_draft(page, &key).await?;
    ensure(kept == json!(["The other tab", false, "1"]), || {
        format!("a tags-only save left the other tab's draft: {kept}")
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_unchanged_send_leaves_drafts_alone() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "unchanged-send-drafts",
        an_unchanged_send_leaves_drafts_alone,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_unchanged_send_leaves_drafts_alone() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "unchanged-send-drafts",
        an_unchanged_send_leaves_drafts_alone,
    )
    .await
}

// --- Revert (JD-141 REQ-10) ------------------------------------------------------

/// Whether the revert dialog is open.
const REVERT_DIALOG_OPEN: &str = "return document.getElementById('revert-dialog')?.open === true;";

/// Opens the revert dialog from the Actions menu by keyboard: Enter on
/// the button, the arrow keys to Revert to this revision…, Enter.
async fn open_revert_by_keyboard(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.run(
        "document.getElementById('doc-actions-button').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_for(
        "the Actions menu to open with focus on its first item",
        "return document.getElementById('doc-actions').matches(':popover-open') && document.activeElement?.closest('#doc-actions') !== null;",
        WAIT,
    )
    .await?;
    let on_revert = "return document.activeElement?.textContent === 'Revert to this revision…';";
    for _ in 0..8 {
        if s.run(on_revert, &[]).await? == true {
            break;
        }
        s.press(ARROW_DOWN).await?;
    }
    s.wait_for("focus on Revert", on_revert, WAIT).await?;
    s.press(ENTER).await?;
    s.wait_for(
        "the revert dialog, its reason focused",
        "return document.getElementById('revert-dialog').open && document.activeElement?.id === 'revert-reason';",
        WAIT,
    )
    .await?;
    Ok(())
}

/// A signed-in user reverts a note to its first revision from that
/// revision's page: Escape cancels the dialog and gives the focus back,
/// and Enter in the reason reverts.
async fn revert_from_an_earlier_revision(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Rollback", "# Rollback\n\nFirst text.\n")
        .await?;
    page.server
        .update_document(&id, 1, "# Rollback\n\nSecond text.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}?version=1"))
        .await?;
    let s = &page.session;
    open_revert_by_keyboard(page).await?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "Escape to close the dialog and give the focus back",
        "return !document.getElementById('revert-dialog').open && document.activeElement?.id === 'doc-actions-button';",
        WAIT,
    )
    .await?;
    let open = s.run(REVERT_DIALOG_OPEN, &[]).await?;
    ensure(open == false, || format!("the dialog stayed open: {open}"))?;
    open_revert_by_keyboard(page).await?;
    s.type_into(&s.find("#revert-reason").await?, "Back to the first text")
        .await?;
    s.press(ENTER).await?;
    let shown = s
        .wait_across_pages(
            "the reverted document",
            "return document.readyState === 'complete' && location.search.startsWith('?done=reverted') && document.querySelector('.notice.ok')?.textContent.trim();",
            WAIT,
        )
        .await?;
    ensure(
        shown.as_str().is_some_and(|n| {
            n.starts_with(&format!(
                "Reverted {id} to revision 1; it is now at revision 3."
            ))
        }),
        || format!("the notice read {shown}"),
    )?;
    let text = s
        .run(
            "return document.querySelector('.doc-body')?.textContent ?? document.body.textContent;",
            &[],
        )
        .await?;
    ensure(
        text.as_str()
            .is_some_and(|t| t.contains("First text.") && !t.contains("Second text.")),
        || format!("the page shows {text}"),
    )
}

/// Opens `dialog`, sends its form with a reason of only spaces, and checks
/// that nothing is sent: the dialog stays, says why, and has the focus in
/// its reason. A letter typed then makes the form ready to send.
async fn a_blank_reason_stays_in(page: &Page, dialog: &str, field: &str) -> TestResult<()> {
    let s = &page.session;
    s.run(
        &format!(
            "window.joedocsHere = true; document.querySelector('[commandfor=\"{dialog}\"][command=\"show-modal\"]').click();"
        ),
        &[],
    )
    .await?;
    if dialog == "status-dialog" {
        s.run(
            "document.getElementById('status-to').value = 'approved';",
            &[],
        )
        .await?;
    }
    let reason = s.find(&format!("#{field}")).await?;
    // Twice: the second is stopped as the first was.
    for spaces in ["   ", " "] {
        s.type_into(&reason, spaces).await?;
        s.press(ENTER).await?;
        s.wait_for(
            "the dialog to say that the reason is blank",
            &format!(
                "const field = document.getElementById('{field}');
                 const send = field?.form.querySelector('button[type=submit]');
                 return field && window.joedocsHere === true && document.getElementById('{dialog}').open
                   && document.activeElement === field && field.validationMessage.includes('not only spaces')
                   && !send.disabled && !send.hasAttribute('aria-busy');"
            ),
            WAIT,
        )
        .await?;
    }
    s.type_into(&reason, "Because").await?;
    s.wait_for(
        "a reason that can be sent",
        &format!("return document.getElementById('{field}').form.checkValidity();"),
        WAIT,
    )
    .await?;
    Ok(())
}

/// A reason of only spaces is caught in the Remove comment, Revert, Change
/// status and Archive dialogs (JD-157 LOW-04, JD-156 AMD02-REQ-05): the
/// page stays, and with a real reason the same dialog goes through.
async fn blank_reasons_stay_in_their_dialogs(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let id = page.server.new_document("Reasons", "First.\n").await?;
    page.server.update_document(&id, 1, "Second.\n").await?;
    add_comment(&page.server, &id, "Worth keeping").await?;
    sign_in_as_a_user(page).await?;
    page.goto(&format!("/admin/documents/{id}/comments"))
        .await?;
    a_blank_reason_stays_in(page, "remove-c1", "remove-c1-reason").await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the removed comment's placeholder",
        "return !!document.querySelector('#c1.comment-removed');",
        WAIT,
    )
    .await?;
    page.goto(&format!("/admin/documents/{id}?version=1"))
        .await?;
    a_blank_reason_stays_in(page, "revert-dialog", "revert-reason").await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    s.wait_for(
        "revision 2, nothing reverted",
        "return document.querySelector('[data-doc-page]').dataset.revision === '2';",
        WAIT,
    )
    .await?;
    a_blank_reason_stays_in(page, "status-dialog", "status-reason").await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the status chosen before the blank reason",
        "return location.search === '?done=status' && document.querySelector('.doc-meta .badge').textContent.trim() === 'approved';",
        WAIT,
    )
    .await?;
    a_blank_reason_stays_in(page, "archive-dialog", "archive-reason").await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the Archive",
        "return location.pathname === '/admin/archive' && location.search.includes('done=archived');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_blank_reasons_stay_in_their_dialogs() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "blank-reason",
        blank_reasons_stay_in_their_dialogs,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_blank_reasons_stay_in_their_dialogs() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "blank-reason",
        blank_reasons_stay_in_their_dialogs,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_revert_from_an_earlier_revision() -> TestResult<()> {
    in_browser(Browser::Chrome, "revert", revert_from_an_earlier_revision).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_revert_from_an_earlier_revision() -> TestResult<()> {
    in_browser(Browser::Firefox, "revert", revert_from_an_earlier_revision).await
}

// --- The project file editor (JD-141 REQ-11) ----------------------------------------

/// A signed-in user writes the project's ABOUT.md by keyboard: Edit
/// ABOUT.md in the project's Actions menu, the text in the editor, a
/// summary, Enter.
async fn edit_about_from_the_project_page(page: &Page) -> TestResult<()> {
    sign_in_as_a_user(page).await?;
    page.goto("/admin/projects/demo").await?;
    let s = &page.session;
    s.run(
        "document.getElementById('project-actions-button').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_for(
        "the Actions menu to open with focus on its first item",
        "return document.getElementById('project-actions').matches(':popover-open') && document.activeElement?.closest('#project-actions') !== null;",
        WAIT,
    )
    .await?;
    let on_about = "return document.activeElement?.textContent === 'Edit ABOUT.md';";
    for _ in 0..10 {
        if s.run(on_about, &[]).await? == true {
            break;
        }
        s.press(ARROW_DOWN).await?;
    }
    s.wait_for("focus on Edit ABOUT.md", on_about, WAIT).await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the project file page, the text focused",
        "return location.pathname === '/admin/projects/demo/edit' && document.readyState === 'complete' && document.activeElement?.id === 'project-text';",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    s.type_into(
        &s.find("#project-text").await?,
        "# About\n\n**Demo** project.",
    )
    .await?;
    s.run("document.getElementById('project-summary').focus();", &[])
        .await?;
    s.type_into(&s.find("#project-summary").await?, "Say what it is")
        .await?;
    s.press(ENTER).await?;
    let shown = s
        .wait_across_pages(
            "the project page after the save",
            "return document.readyState === 'complete' && location.pathname === '/admin/projects/demo' && document.querySelector('.notice.ok[role=status]')?.textContent.trim();",
            WAIT,
        )
        .await?;
    ensure(
        shown
            .as_str()
            .is_some_and(|n| n.starts_with("Wrote ABOUT.md of project demo")),
        || format!("the notice read {shown}"),
    )?;
    let about = s
        .run(
            "return document.querySelector('#about-heading')?.closest('section')?.querySelector('strong')?.textContent;",
            &[],
        )
        .await?;
    ensure(about == json!("Demo"), || format!("ABOUT.md shows {about}"))
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_edit_about_from_the_project_page() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "project-file",
        edit_about_from_the_project_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_edit_about_from_the_project_page() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "project-file",
        edit_about_from_the_project_page,
    )
    .await
}

// --- JD-141 amendment 01 AMD01-10: code highlighting -------------------------

/// A Python block with a comment, a keyword, a function's name, a string,
/// a number and a literal.
const PYTHON_SAMPLE: &str = "```python\n# A greeting\ndef greet(name):\n    return \"hi \" * 2 + name if True else None\n```\n";

/// The colours of the highlighted Python sample's tokens: for each class,
/// its contrast on the code's ground in the theme `arguments[0]`, and
/// whether any token in the page has a `style` attribute.
const TOKEN_CONTRAST: &str = r"
document.documentElement.dataset.theme = arguments[0];
const code = document.querySelector('code.language-python.hljs');
const rgb = (text) => {
  const n = text.match(/[\d.]+/g).map(Number);
  return text.startsWith('color(') ? n.slice(0, 3).map((v) => v * 255) : n.slice(0, 3);
};
const lum = (text) => {
  const [r, g, b] = rgb(text).map((v) => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const ground = lum(getComputedStyle(code.closest('pre')).backgroundColor);
const ratios = {};
for (const name of ['keyword', 'title', 'string', 'number', 'literal', 'comment']) {
  const token = code.querySelector('.hljs-' + name);
  if (!token) { ratios[name] = 0; continue; }
  const a = lum(getComputedStyle(token).color);
  ratios[name] = (Math.max(a, ground) + 0.05) / (Math.min(a, ground) + 0.05);
}
return { ratios, styled: document.querySelectorAll('.markdown [style]').length };
";

/// JD-141 amendment 01 D-09: a block in a language highlight.js knows is
/// coloured with `hljs-*` classes and no `style`, in the theme's colours at
/// 4.5:1 or more on the code's ground in the light and dark themes; a block
/// in an unknown language, one with no language, and one of 100 001
/// characters stay plain. A live update that brings a page its first code
/// block colours it.
async fn code_is_highlighted_in_both_themes(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let big = format!("{}{}\n", "def f(): pass\n".repeat(7142), "#".repeat(12));
    ensure(big.chars().count() == 100_001, || {
        "the big block's length".to_owned()
    })?;
    let body = format!(
        "# Code\n\n{PYTHON_SAMPLE}\n```klingon\ndef nothing\n```\n\n```\ndef plain\n```\n\n```python\n{big}```\n"
    );
    let id = page.server.new_document("Code sample", &body).await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    s.wait_for(
        "the Python block to be highlighted",
        "return !!document.querySelector('code.language-python.hljs .hljs-keyword');",
        WAIT,
    )
    .await?;
    let plain = s
        .run(
            "const c = [...document.querySelectorAll('.markdown pre > code')]; return c.map((e) => ({ class: e.className, spans: e.querySelectorAll('span').length, state: e.dataset.highlighted ?? null }));",
            &[],
        )
        .await?;
    let blocks = plain.as_array().ok_or("no code blocks")?;
    ensure(blocks.len() == 4, || format!("four blocks: {plain}"))?;
    let spans = |i: usize| blocks.get(i).and_then(|b| b["spans"].as_u64()).unwrap_or(0);
    ensure(spans(0) > 0, || {
        format!("the Python block has no spans: {plain}")
    })?;
    ensure(spans(1) == 0 && spans(2) == 0 && spans(3) == 0, || {
        format!("the unknown, the unnamed and the 100 001-character blocks stay plain: {plain}")
    })?;
    ensure(
        blocks.get(2).is_some_and(|b| b["class"] == json!("")),
        || format!("the block with no language has no class: {plain}"),
    )?;
    for theme in ["light", "dark"] {
        let seen = s.run(TOKEN_CONTRAST, &[json!(theme)]).await?;
        ensure(seen["styled"] == json!(0), || {
            format!("highlighting set a style attribute: {seen}")
        })?;
        let ratios = seen["ratios"].as_object().ok_or("no ratios")?;
        for (name, ratio) in ratios {
            let ratio = ratio.as_f64().unwrap_or(0.0);
            ensure(ratio >= 4.5, || {
                format!(
                    "the {name} colour is {ratio:.2}:1 on the code in the {theme} theme: {seen}"
                )
            })?;
        }
    }
    // A live update brings a page with no code its first block.
    let live = page
        .server
        .new_document("Live code", "No code yet.\n")
        .await?;
    page.goto(&format!("/admin/documents/{live}")).await?;
    s.run(
        "window.joedocsSwaps = 0; document.addEventListener('joedocs:swapped', () => { window.joedocsSwaps += 1; });",
        &[],
    )
    .await?;
    let none = s
        .run("return typeof hljs === 'undefined' && !document.querySelector('[data-highlight-src]');", &[])
        .await?;
    ensure(none == json!(true), || {
        "a page with no code loaded highlight.js".to_owned()
    })?;
    page.server
        .update_document(&live, 1, &format!("Now with code.\n\n{PYTHON_SAMPLE}"))
        .await?;
    s.wait_for(
        "the live update's block to be highlighted",
        "return window.joedocsSwaps > 0 && !!document.querySelector('code.language-python.hljs .hljs-keyword');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_code_is_highlighted_in_both_themes() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "highlight",
        code_is_highlighted_in_both_themes,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_code_is_highlighted_in_both_themes() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "highlight",
        code_is_highlighted_in_both_themes,
    )
    .await
}

/// The editor's preview colours a block as the page does.
async fn the_preview_highlights_code(page: &Page) -> TestResult<()> {
    open_the_editor(page).await?;
    put_text(page, PYTHON_SAMPLE, 0, 0).await?;
    choose_view(page, "preview").await?;
    page.session
        .wait_for(
            "the preview to highlight the Python block",
            "const p = document.querySelector('[data-preview]'); return !p.hidden && p.getAttribute('aria-busy') === 'false' && !!p.querySelector('code.language-python.hljs .hljs-keyword');",
            WAIT,
        )
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_preview_highlights_code() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "highlight-preview",
        the_preview_highlights_code,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_preview_highlights_code() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "highlight-preview",
        the_preview_highlights_code,
    )
    .await
}

// --- JD-148 STEP-03: what each person sees -----------------------------------

/// Gives `alice` the global role `global` and, when `on` names one, the
/// role `on.1` on project `on.0`, in the database of the running server
/// (no command sets a role until JD-148 STEP-06); the next request reads
/// them.
fn set_alice_roles(page: &Page, global: &str, on: Option<(&str, &str)>) -> TestResult<()> {
    let conn = rusqlite::Connection::open(page.server.dir.path().join("state/joedocs.db"))?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute("UPDATE users SET role = ?1 WHERE name = 'alice'", [global])?;
    conn.execute(
        "DELETE FROM project_roles WHERE user_id = (SELECT id FROM users WHERE name = 'alice')",
        [],
    )?;
    if let Some((project, role)) = on {
        conn.execute(
            "INSERT INTO project_roles (user_id, project_id, role, set_at, set_by)
             SELECT u.id, p.id, ?2, '2026-12-19T00:00:00Z', 'test'
             FROM users u, projects p WHERE u.name = 'alice' AND p.name = ?1",
            [project, role],
        )?;
    }
    Ok(())
}

/// Makes `alice` a global reader with `no_access` on `project`.
fn make_alice_a_reader_without(page: &Page, project: &str) -> TestResult<()> {
    set_alice_roles(page, "reader", Some((project, "no_access")))
}

/// A reader with a hidden project: the menu offers no server page, the
/// Board shows none of its cards, and the search box suggests none of its
/// documents, nor does the search page find them (JD-148 REQ-03, REQ-14).
async fn a_reader_sees_neither_server_pages_nor_a_hidden_project(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    cli(
        dir,
        &[
            "project", "add", "hideaway", "--key", "HW", "--title", "Hideaway",
        ],
    )?;
    cli(dir, &["key", "grant", "browser", "hideaway:write"])?;
    page.server
        .mcp(
            "new_document",
            json!({ "project": "hideaway", "type": "notes", "title": "Zebra plan", "content": "Zebra stripes.\n" }),
        )
        .await?;
    let visible = page
        .server
        .new_document("Zebra crossing", "Visible stripes.\n")
        .await?;
    sign_in_as_a_user(page).await?;
    make_alice_a_reader_without(page, "hideaway")?;
    let s = &page.session;

    // The menu: the pages a reader may use, none of the server's.
    page.goto("/admin/board").await?;
    let menu = s
        .run(
            "return [...document.querySelectorAll('#main-nav a')].map(a => a.getAttribute('href'));",
            &[],
        )
        .await?;
    ensure(
        menu == json!([
            "/admin/",
            "/admin/board",
            "/admin/documents",
            "/admin/projects",
            "/admin/skills",
            "/admin/archive"
        ]),
        || format!("the reader's menu: {menu}"),
    )?;
    // The Board: the visible card, not the hidden one.
    let cards = s
        .wait_for(
            "the Board's cards",
            &format!(
                "const ids = [...document.querySelectorAll('[data-id]')].map(c => c.dataset.id); return ids.includes('{visible}') ? ids : false;"
            ),
            WAIT,
        )
        .await?;
    ensure(!cards.to_string().contains("HW-"), || {
        format!("the Board shows a hidden card: {cards}")
    })?;
    let text = s.run("return document.body.innerText;", &[]).await?;
    ensure(
        !text.to_string().contains("Zebra plan") && !text.to_string().contains("hideaway"),
        || "the Board names the hidden project".to_owned(),
    )?;

    // The search box suggests the visible document only.
    let search = s.find("#global-search").await?;
    s.type_into(&search, "Zebra").await?;
    let shown = s
        .wait_for(
            "the suggestions for Zebra",
            &format!(
                "const l = document.getElementById('suggest-list'); return !l.hidden && !!l.querySelector('[data-id=\"{visible}\"]') && l.innerText;"
            ),
            WAIT,
        )
        .await?;
    ensure(!shown.to_string().contains("Zebra plan"), || {
        format!("a hidden document is suggested: {shown}")
    })?;
    // Enter searches; the page finds the visible document only.
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the search page",
        "return location.pathname === '/admin/search' && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    let found = s
        .run("return document.querySelector('main').innerText;", &[])
        .await?;
    ensure(
        found.to_string().contains("Zebra crossing") && !found.to_string().contains("Zebra plan"),
        || format!("the search page: {found}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_reader_sees_neither_server_pages_nor_a_hidden_project() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "reader-hidden-project",
        a_reader_sees_neither_server_pages_nor_a_hidden_project,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_reader_sees_neither_server_pages_nor_a_hidden_project() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "reader-hidden-project",
        a_reader_sees_neither_server_pages_nor_a_hidden_project,
    )
    .await
}

// --- JD-148 STEP-04: what each person may do ---------------------------------

/// The items of the document page's Actions menu, opened by its button.
async fn document_actions(page: &Page, id: &str) -> TestResult<Vec<String>> {
    page.goto(&format!("/admin/documents/{id}")).await?;
    let s = &page.session;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.wait_for(
        "the Actions menu to open",
        "return document.getElementById('doc-actions').matches(':popover-open');",
        WAIT,
    )
    .await?;
    let items = s
        .run(
            "return [...document.querySelectorAll('#doc-actions [role=menuitem]')].map(e => e.textContent.trim());",
            &[],
        )
        .await?;
    s.press(ESCAPE).await?;
    Ok(serde_json::from_value(items)?)
}

/// A reader's document page offers no write control; a `comment_only`
/// user's offers commenting only, and posts a comment; a writer's offers
/// Edit and Archive, not the project admin's Convert, and opens the edit
/// page (JD-148 REQ-04, REQ-14).
async fn each_role_is_offered_only_its_document_actions(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Role check", "# Role check\n")
        .await?;
    sign_in_as_a_user(page).await?;
    let writes = [
        "Edit",
        "Revert to this revision…",
        "Change status",
        "Archive document",
    ];
    let manages = ["Convert to multi-file", "Move this file"];

    set_alice_roles(page, "reader", None)?;
    let items = document_actions(page, &id).await?;
    ensure(
        items
            .iter()
            .all(|i| !writes.contains(&i.as_str()) && !manages.contains(&i.as_str()))
            && !items.iter().any(|i| i.starts_with("Add new comment")),
        || format!("a reader is offered {items:?}"),
    )?;

    set_alice_roles(page, "reader", Some(("demo", "comment_only")))?;
    let items = document_actions(page, &id).await?;
    ensure(
        items.iter().any(|i| i.starts_with("Add new comment"))
            && items.iter().all(|i| !writes.contains(&i.as_str())),
        || format!("a comment_only user is offered {items:?}"),
    )?;
    // The tab is there before the first comment, and its button opens the
    // comment page (JD-159 REQ-03).
    let s = &page.session;
    s.run(
        "[...document.querySelectorAll('nav.tabs a')].find(a => a.textContent === 'Comments (0)').click();",
        &[],
    )
    .await?;
    s.wait_for(
        "New Comment on the tab",
        "const a = [...document.querySelectorAll('a.button')].find(a => a.textContent === 'New Comment'); if (!a) return false; a.focus(); return document.activeElement === a;",
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_for(
        "the comment page",
        "return !!document.getElementById('comment-text');",
        WAIT,
    )
    .await?;
    post_by_keyboard(page, "A comment from a commenter", &format!("{id}-1"), 1).await?;

    set_alice_roles(page, "writer", None)?;
    let items = document_actions(page, &id).await?;
    ensure(
        items.contains(&"Edit".to_owned())
            && items.contains(&"Archive document".to_owned())
            && items.iter().all(|i| !manages.contains(&i.as_str())),
        || format!("a writer is offered {items:?}"),
    )?;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(
        &s.find("#doc-actions a[role=menuitem][href$=\"/edit\"]")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "the edit page",
        "return location.pathname.endsWith('/edit') && !!document.querySelector('textarea');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_each_role_is_offered_only_its_document_actions() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "role-document-actions",
        each_role_is_offered_only_its_document_actions,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_each_role_is_offered_only_its_document_actions() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "role-document-actions",
        each_role_is_offered_only_its_document_actions,
    )
    .await
}

// --- JD-148 STEP-05: setting roles -------------------------------------------

/// The role form in `row` shows its select and Set button, the select's
/// text in a colour apart from its background, in both themes.
async fn role_form_shows(page: &Page, path: &str, row: &str) -> TestResult<()> {
    let s = &page.session;
    for theme in ["light", "dark"] {
        s.run(
            &format!("localStorage.setItem('joedocs-theme', '{theme}');"),
            &[],
        )
        .await?;
        page.goto(path).await?;
        let seen = s
            .run(
                "const f = document.querySelector(arguments[0] + ' .role-form'); const sel = f.querySelector('select'); const b = f.querySelector('button[type=submit]'); const c = getComputedStyle(sel); return { theme: document.documentElement.dataset.theme, shown: sel.getClientRects().length > 0 && b.getClientRects().length > 0, apart: c.color !== c.backgroundColor, label: !!document.querySelector(`label[for=\"${sel.id}\"]`) };",
                &[json!(row)],
            )
            .await?;
        ensure(
            seen["theme"] == theme
                && seen["shown"] == true
                && seen["apart"] == true
                && seen["label"] == true,
            || format!("{theme}, {path}: the role form in {row} shows {seen}"),
        )?;
    }
    Ok(())
}

/// A global admin sets a user's global role on their User page, then
/// their role on a project from its Roles section; both forms show in both
/// themes, and no page scrolls sideways at 390 px (JD-148 REQ-05, REQ-08,
/// REQ-14; the role form moved to the User page in AMD01-D-06).
async fn roles_are_set_from_the_users_page_and_the_project_page(page: &Page) -> TestResult<()> {
    sign_in_as_a_user(page).await?;
    cli(page.server.dir.path(), &["user", "create", "bob"])?;
    let s = &page.session;
    let role_card = "article[aria-labelledby=user-role-heading]";
    role_form_shows(page, "/admin/users/bob", role_card).await?;
    s.run("document.getElementById('role-bob').value = 'writer';", &[])
        .await?;
    s.click(&s.find(&format!("{role_card} .role-form button")).await?)
        .await?;
    s.wait_across_pages(
        "the User page with bob a writer",
        "return location.pathname === '/admin/users/bob' && document.querySelector('.notice.ok')?.textContent.trim() === 'Set the global role of bob to writer.' && document.getElementById('role-bob')?.value === 'writer';",
        WAIT,
    )
    .await?;
    role_form_shows(page, "/admin/projects/demo", "tr[data-role-user=bob]").await?;
    s.run(
        "document.getElementById('pr-bob').value = 'comment_only';",
        &[],
    )
    .await?;
    s.click(&s.find("tr[data-role-user=bob] .role-form button").await?)
        .await?;
    s.wait_across_pages(
        "the project page with bob's project role",
        "const cells = [...(document.querySelector('tr[data-role-user=bob]')?.cells ?? [])].map((c) => c.textContent.trim()); return location.pathname === '/admin/projects/demo' && document.querySelector('.notice.ok')?.textContent.trim() === 'Set the role of bob on demo to comment_only.' && cells[1] === 'comment_only' && cells[2] === 'project role';",
        WAIT,
    )
    .await?;
    s.window_size(390, 900).await?;
    fits_narrow(page, "/admin/users").await?;
    fits_narrow(page, "/admin/users/bob").await?;
    fits_narrow(page, "/admin/projects/demo").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_roles_are_set_from_the_users_page_and_the_project_page() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "roles-set",
        roles_are_set_from_the_users_page_and_the_project_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_roles_are_set_from_the_users_page_and_the_project_page() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "roles-set",
        roles_are_set_from_the_users_page_and_the_project_page,
    )
    .await
}

// --- JD-148 STEP-09: a document ID typed without its dash -------------------

/// Typing `jd1` (an ID without its dash) into the top bar's search box
/// suggests that document first, and Enter opens it (JD-148 REQ-18).
async fn an_id_without_its_dash_is_suggested_and_opened(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Dashless report", "The dashless report.\n")
        .await?;
    let typed = id.replace('-', "").to_ascii_lowercase();
    let s = &page.session;
    page.goto("/admin/").await?;
    let search = s.find("#global-search").await?;
    s.type_into(&search, &typed).await?;
    s.wait_for(
        "the suggestions for the ID without its dash",
        &format!(
            "const l = document.getElementById('suggest-list'); const first = l && l.querySelector('[role=option]'); return !l.hidden && !!first && first.dataset.id === '{id}';"
        ),
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "Enter to open the document",
        &format!(
            "return location.pathname === '/admin/documents/{id}' && document.readyState === 'complete';"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_id_without_its_dash_is_suggested_and_opened() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "id-shorthand",
        an_id_without_its_dash_is_suggested_and_opened,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_id_without_its_dash_is_suggested_and_opened() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "id-shorthand",
        an_id_without_its_dash_is_suggested_and_opened,
    )
    .await
}

// --- JD-148 AMD01-06: the tests the reviews found missing -------------------

/// The text of the project page's API key row for `key`, cells joined by
/// `|`, or `null` when there is none.
fn grant_row(key: &str) -> String {
    format!(
        "const row = document.querySelector('tr[data-grant=\"{key}\"]'); return row ? [...row.cells].slice(0, 2).map((c) => c.textContent.trim()).join('|') : null;"
    )
}

/// Grants `key` with `permission` through the project page's API keys
/// section, as a person does: choose both, then press Grant.
async fn grant_on_the_page(page: &Page, key: &str, permission: &str) -> TestResult<()> {
    page.session
        .run(
            "document.getElementById('pk-key').value = arguments[0]; document.getElementById('pk-permission').value = arguments[1];",
            &[json!(key), json!(permission)],
        )
        .await?;
    let grant = page
        .session
        .find("form.key-grant button[type=submit]")
        .await?;
    page.session.click(&grant).await?;
    Ok(())
}

/// JD-148 REQ-14 and AMD01-REQ-07: the project's API keys section grants a
/// key, changes its permission and removes the grant.
async fn the_project_keys_section_grants_changes_and_removes(page: &Page) -> TestResult<()> {
    cli(page.server.dir.path(), &["key", "create", "ci"])?;
    page.goto("/admin/projects/demo").await?;
    let before = page.session.run(&grant_row("ci"), &[]).await?;
    ensure(before == Value::Null, || {
        format!("a new key has a grant: {before}")
    })?;
    grant_on_the_page(page, "ci", "read").await?;
    let shown = |want: &str| {
        format!(
            "return (() => {{ {} }})() === {};",
            grant_row("ci"),
            json!(want)
        )
    };
    page.session
        .wait_for("the read grant in the table", &shown("ci|read"), WAIT)
        .await?;
    grant_on_the_page(page, "ci", "write").await?;
    page.session
        .wait_for("the grant changed to write", &shown("ci|write"), WAIT)
        .await?;
    let listed = cli(page.server.dir.path(), &["key", "list"])?;
    ensure(listed.contains("demo:write"), || listed.clone())?;
    let remove = page
        .session
        .find("tr[data-grant=\"ci\"] button[type=submit]")
        .await?;
    page.session.click(&remove).await?;
    let gone = format!(
        "return document.readyState === 'complete' && (() => {{ {} }})() === null && document.querySelector('tr[data-grant=\"browser\"]') !== null;",
        grant_row("ci")
    );
    page.session
        .wait_for("the grant removed, the other kept", &gone, WAIT)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_project_keys_section_grants_changes_and_removes() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "project-keys-section",
        the_project_keys_section_grants_changes_and_removes,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_project_keys_section_grants_changes_and_removes() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "project-keys-section",
        the_project_keys_section_grants_changes_and_removes,
    )
    .await
}

/// The running server's database.
fn server_db(page: &Page) -> TestResult<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(page.server.dir.path().join("state/joedocs.db"))?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

/// The last use of the browser's web session (its only one), as the
/// database holds it.
fn web_session_last_use(page: &Page) -> TestResult<Option<String>> {
    Ok(server_db(page)?.query_row(
        "SELECT last_used_at FROM admin_sessions WHERE kind = 'web' AND revoked_at IS NULL",
        [],
        |r| r.get(0),
    )?)
}

/// Sets the last use of the browser's web session to `at`, an SQLite time
/// modifier on now (such as `-25 hours`), as the idle HTTP tests age a
/// session with their clock; returns the time written.
fn age_web_session(page: &Page, at: &str) -> TestResult<String> {
    let conn = server_db(page)?;
    let changed = conn.execute(
        "UPDATE admin_sessions SET last_used_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?1) WHERE kind = 'web' AND revoked_at IS NULL",
        [at],
    )?;
    ensure(changed == 1, || format!("{changed} web sessions aged"))?;
    web_session_last_use(page)?.ok_or_else(|| "no last use after aging".into())
}

/// JD-148 REQ-14 and AMD01-REQ-07: a session unused for longer than the
/// idle limit (24 hours by default) has ended: the next page goes to
/// sign-in.
async fn an_idle_session_ends_at_the_next_page(page: &Page) -> TestResult<()> {
    page.goto("/admin/documents").await?;
    age_web_session(page, "-25 hours")?;
    page.session.goto(&page.server.url("/admin/board")).await?;
    page.session
        .wait_for(
            "the sign-in page after the idle limit",
            "return document.readyState === 'complete' && location.pathname === '/admin/login' && document.getElementById('token') !== null;",
            WAIT,
        )
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_idle_session_ends_at_the_next_page() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "idle-session",
        an_idle_session_ends_at_the_next_page,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_idle_session_ends_at_the_next_page() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "idle-session",
        an_idle_session_ends_at_the_next_page,
    )
    .await
}

/// JD-148 AMD01-REQ-03 and AMD01-REQ-07: an unattended Board refetches its
/// grid on a live change, and that refetch (with its stream) is not the
/// session's use: its last use stays where it was.
async fn an_unattended_board_leaves_the_last_use_alone(page: &Page) -> TestResult<()> {
    page.goto("/admin/board").await?;
    let aged = age_web_session(page, "-1 hours")?;
    let id = page
        .server
        .new_document("Arrived live", "A note.\n")
        .await?;
    page.session
        .wait_for(
            "the new card after the live refetch",
            &format!("return document.getElementById('card-{id}') !== null;"),
            WAIT,
        )
        .await?;
    // A second change, so the stream and a refetch run again.
    page.server
        .update_document(&id, 1, "A changed note.\n")
        .await?;
    page.session
        .wait_for(
            "the card's new revision after the second refetch",
            &format!(
                "const card = document.getElementById('card-{id}'); return card !== null && card.dataset.rev === '2';"
            ),
            WAIT,
        )
        .await?;
    let now = web_session_last_use(page)?;
    ensure(now.as_deref() == Some(aged.as_str()), || {
        format!("the session's last use moved from {aged} to {now:?}")
    })?;
    // A person's own request still moves it: the check above can fail.
    page.goto("/admin/board").await?;
    let used = web_session_last_use(page)?;
    ensure(used.is_some_and(|at| at > aged), || {
        "a page the person opened left the session's last use where it was".to_owned()
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_unattended_board_leaves_the_last_use_alone() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "unattended-board",
        an_unattended_board_leaves_the_last_use_alone,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_unattended_board_leaves_the_last_use_alone() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "unattended-board",
        an_unattended_board_leaves_the_last_use_alone,
    )
    .await
}

// --- JD-148 AMD02-04: no page reloads itself --------------------------------

/// JD-148 AMD02-REQ-05: an open document whose first Mermaid diagram
/// arrives live does not reload itself (a reload could not say it was
/// automatic, so it moved the session's last use): it stops, shows a notice
/// with a Reload button and says so, and the last use stays; the person's
/// click on Reload reloads it, which counts as use.
async fn a_first_diagram_asks_for_a_reload_instead_of_reloading(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Diagrams later", "No diagram yet.\n")
        .await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let s = &page.session;
    s.run("window.joedocsStayed = true;", &[]).await?;
    let aged = age_web_session(page, "-1 hours")?;
    page.server
        .update_document(
            &id,
            1,
            "A diagram now.\n\n```mermaid\nflowchart LR\n  a --> b\n```\n",
        )
        .await?;
    let text = "A diagram was added: reload to show it.";
    let shown = s
        .wait_for(
            "the reload notice, without a reload",
            &format!(
                "const n = document.querySelector('[data-doc-page] [data-reload-notice]'); return window.joedocsStayed === true && n !== null && n.querySelector('p')?.textContent === {0} && n.querySelector('button[data-reload]')?.textContent === 'Reload' && document.getElementById('live-region')?.textContent === {0};",
                json!(text)
            ),
            WAIT,
        )
        .await;
    let state = s
        .run(
            "return { stayed: window.joedocsStayed === true, notice: document.querySelector('[data-reload-notice]')?.textContent, said: document.getElementById('live-region')?.textContent };",
            &[],
        )
        .await?;
    shown.map_err(|e| format!("{e}; the page: {state}"))?;
    let now = web_session_last_use(page)?;
    ensure(now.as_deref() == Some(aged.as_str()), || {
        format!("the session's last use moved from {aged} to {now:?}")
    })?;
    s.click(&s.find("[data-reload-notice] button[data-reload]").await?)
        .await?;
    s.wait_across_pages(
        "the page reloaded by the person, with its diagram",
        "return window.joedocsStayed !== true && document.readyState === 'complete' && document.querySelector('.diagram.mermaid') !== null && document.querySelector('[data-reload-notice]') === null;",
        WAIT,
    )
    .await?;
    let used = web_session_last_use(page)?;
    ensure(used.is_some_and(|at| at > aged), || {
        "the person's Reload left the session's last use where it was".to_owned()
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_first_diagram_asks_for_a_reload_instead_of_reloading() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "first-diagram-reload",
        a_first_diagram_asks_for_a_reload_instead_of_reloading,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_first_diagram_asks_for_a_reload_instead_of_reloading() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "first-diagram-reload",
        a_first_diagram_asks_for_a_reload_instead_of_reloading,
    )
    .await
}

/// Counts the Board's requests from now on: `window.joedocsStreams`, the
/// event streams opened, and `window.joedocsGrids`, the fetches of the
/// grid or the stream's address (JD-148 AMD03-REQ-01).
const BOARD_REQUEST_LOG: &str = "window.joedocsStreams = 0; window.joedocsGrids = 0; const Real = window.EventSource; window.EventSource = class extends Real { constructor(...args) { window.joedocsStreams += 1; super(...args); } }; const real = window.fetch; window.fetch = (...args) => { if (String(args[0]).includes('/admin/board')) window.joedocsGrids += 1; return real(...args); };";

/// JD-148 AMD04-REQ-01: on a stopped Board the Pause button is disabled,
/// and a click that still reaches it (`element.click()`, which a disabled
/// button's handler receives in a script) changes nothing: the live
/// indicator keeps the stop's `words` after Pause and after Resume, the
/// button keeps its text and `aria-pressed`, and no stream or grid is
/// fetched (counted by `BOARD_REQUEST_LOG`, installed after the stop).
async fn pause_does_nothing_on_a_stopped_board(s: &Session, words: &str) -> TestResult<()> {
    s.run(BOARD_REQUEST_LOG, &[]).await?;
    let clicked = s
        .run(
            "const b = document.querySelector('[data-board-pause]'); const label = () => document.querySelector('[data-board-live]')?.textContent; const button = () => ({ text: b.textContent, pressed: b.getAttribute('aria-pressed') }); const before = button(); const disabled = b.disabled; b.click(); const afterPause = label(); b.click(); const afterResume = label(); return { disabled, before, afterPause, afterResume, after: button(), streams: window.joedocsStreams, grids: window.joedocsGrids };",
            &[],
        )
        .await?;
    // Longer than `admin.board_refresh_ms` (1 s), so a refresh the clicks
    // queued would have been sent.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let later = s
        .run(
            "return { live: document.querySelector('[data-board-live]')?.textContent, streams: window.joedocsStreams, grids: window.joedocsGrids };",
            &[],
        )
        .await?;
    let button = json!({ "text": "Pause", "pressed": "false" });
    ensure(
        clicked
            == json!({ "disabled": true, "before": button, "afterPause": words, "afterResume": words, "after": button, "streams": 0, "grids": 0 })
            && later == json!({ "live": words, "streams": 0, "grids": 0 }),
        || format!("Pause changed the stopped Board: {clicked}; then {later}"),
    )
}

/// JD-148 AMD02-REQ-05: a Board whose refetch is refused with `400` (its
/// address names a value the configuration no longer has; here the
/// address is changed under the page) does not reload itself: it stops,
/// shows a notice with a Reload button and says so, and the session's last
/// use stays; the person's Reload reloads it. AMD03-REQ-01: until then it
/// stays stopped, even when the tab is shown again or restored, and
/// AMD04-REQ-01: Pause and Resume leave it so.
async fn a_refused_board_refetch_asks_for_a_reload_instead_of_reloading(
    page: &Page,
) -> TestResult<()> {
    page.goto("/admin/board").await?;
    let s = &page.session;
    s.run(
        "window.joedocsStayed = true; history.replaceState(history.state, '', '/admin/board?type=nonsense');",
        &[],
    )
    .await?;
    let aged = age_web_session(page, "-1 hours")?;
    page.server
        .new_document("Arrived live", "A note.\n")
        .await?;
    let text = "The Board's filters no longer match the configuration: reload.";
    let shown = s
        .wait_for(
            "the Board's reload notice, without a reload",
            &format!(
                "const n = document.querySelector('[data-reload-notice]'); return window.joedocsStayed === true && n !== null && n.querySelector('p')?.textContent === {0} && n.querySelector('button[data-reload]')?.textContent === 'Reload' && document.getElementById('live-region')?.textContent === {0};",
                json!(text)
            ),
            WAIT,
        )
        .await;
    let state = s
        .run(
            "return { stayed: window.joedocsStayed === true, notice: document.querySelector('[data-reload-notice]')?.textContent, said: document.getElementById('live-region')?.textContent, live: document.querySelector('[data-board-live]')?.textContent };",
            &[],
        )
        .await?;
    shown.map_err(|e| format!("{e}; the page: {state}"))?;
    let now = web_session_last_use(page)?;
    ensure(now.as_deref() == Some(aged.as_str()), || {
        format!("the session's last use moved from {aged} to {now:?}")
    })?;
    // JD-148 AMD03-REQ-01: the stop is final. Hiding and showing the tab,
    // a return with Back or Forward (a persisted `pageshow`) and another
    // change open no stream and fetch no grid, counted by the test's own
    // log, and the notice and "Stopped: reload" stay.
    s.run(BOARD_REQUEST_LOG, &[]).await?;
    s.run(
        "const hide = (hidden) => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden }); document.dispatchEvent(new Event('visibilitychange')); }; hide(true); hide(false); dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));",
        &[],
    )
    .await?;
    page.server
        .new_document("Arrived after the stop", "Another note.\n")
        .await?;
    // Longer than `admin.board_refresh_ms` (1 s), so a refresh queued by
    // showing the tab would have been sent.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let after = s
        .run(
            "return { streams: window.joedocsStreams, grids: window.joedocsGrids, live: document.querySelector('[data-board-live]')?.textContent, notice: document.querySelectorAll('[data-reload-notice] button[data-reload]').length, stayed: window.joedocsStayed === true };",
            &[],
        )
        .await?;
    ensure(
        after
            == json!({ "streams": 0, "grids": 0, "live": "Stopped: reload", "notice": 1, "stayed": true }),
        || format!("the stopped Board did not stay stopped: {after}"),
    )?;
    // JD-148 AMD04-REQ-01: Pause and Resume leave it stopped too.
    pause_does_nothing_on_a_stopped_board(s, "Stopped: reload").await?;
    s.click(&s.find("[data-reload-notice] button[data-reload]").await?)
        .await?;
    s.wait_across_pages(
        "the page reloaded by the person",
        "return window.joedocsStayed !== true && document.readyState === 'complete' && location.search === '?type=nonsense';",
        WAIT,
    )
    .await?;
    let used = web_session_last_use(page)?;
    ensure(used.is_some_and(|at| at > aged), || {
        "the person's Reload left the session's last use where it was".to_owned()
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_refused_board_refetch_asks_for_a_reload_instead_of_reloading() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "board-refetch-reload",
        a_refused_board_refetch_asks_for_a_reload_instead_of_reloading,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_refused_board_refetch_asks_for_a_reload_instead_of_reloading() -> TestResult<()>
{
    in_browser(
        Browser::Firefox,
        "board-refetch-reload",
        a_refused_board_refetch_asks_for_a_reload_instead_of_reloading,
    )
    .await
}

/// JD-148 AMD04-REQ-01: a Board whose session has ended (unused past the
/// idle limit, so its next refetch goes to the sign-in page) stops with
/// "Signed out: reload to sign in", and Pause and Resume leave it so.
async fn a_signed_out_board_stays_stopped_through_pause(page: &Page) -> TestResult<()> {
    page.goto("/admin/board").await?;
    let s = &page.session;
    s.wait_for(
        "the Board's stream open",
        "return document.querySelector('[data-board-live]')?.textContent === 'Live';",
        WAIT,
    )
    .await?;
    age_web_session(page, "-25 hours")?;
    page.server
        .new_document("Arrived after the idle limit", "A note.\n")
        .await?;
    let words = "Signed out: reload to sign in";
    s.wait_for(
        "the Board signed out",
        &format!(
            "return document.querySelector('[data-board-live]')?.textContent === {};",
            json!(words)
        ),
        WAIT,
    )
    .await?;
    pause_does_nothing_on_a_stopped_board(s, words).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_signed_out_board_stays_stopped_through_pause() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "board-signed-out-pause",
        a_signed_out_board_stays_stopped_through_pause,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_signed_out_board_stays_stopped_through_pause() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "board-signed-out-pause",
        a_signed_out_board_stays_stopped_through_pause,
    )
    .await
}

// --- JD-148 AMD01-08: the User page and Hide inactive users -----------------

/// Waits for the User page of `user` showing `notice`, after a form.
async fn user_page_says(page: &Page, user: &str, notice: &str) -> TestResult<()> {
    page.session
        .wait_across_pages(
            &format!("the User page of {user} saying {notice}"),
            &format!(
                "return location.pathname === '/admin/users/{user}' && document.readyState === 'complete' && document.querySelector('.notice.ok')?.textContent.trim() === {};",
                json!(notice)
            ),
            WAIT,
        )
        .await?;
    Ok(())
}

/// Presses `button` (a selector), then, when it opens a confirm dialog,
/// its submit button.
async fn press_and_confirm(page: &Page, button: &str, dialog: Option<&str>) -> TestResult<()> {
    let s = &page.session;
    s.click(&s.find(button).await?).await?;
    if let Some(dialog) = dialog {
        s.wait_for(
            &format!("the dialog {dialog} open"),
            &format!("return document.getElementById('{dialog}')?.open === true;"),
            WAIT,
        )
        .await?;
        s.click(&s.find(&format!("#{dialog} button[type=submit]")).await?)
            .await?;
    }
    Ok(())
}

/// A global admin opens a user from the Users page, then sets their global
/// role, sets and clears a project role and the email, and disables then
/// enables them, each form returning to the User page (JD-148
/// AMD01-REQ-11).
async fn the_user_page_changes_a_user(page: &Page) -> TestResult<()> {
    sign_in_as_a_user(page).await?;
    cli(
        page.server.dir.path(),
        &["user", "create", "bob", "--role", "reader"],
    )?;
    let s = &page.session;
    page.goto("/admin/users").await?;
    s.click(
        &s.find("tr[data-user=bob] a[href='/admin/users/bob']")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "bob's User page",
        "return location.pathname === '/admin/users/bob' && document.readyState === 'complete' && document.querySelector('h1')?.textContent.trim() === 'bob';",
        WAIT,
    )
    .await?;
    s.run("document.getElementById('role-bob').value = 'writer';", &[])
        .await?;
    press_and_confirm(
        page,
        "article[aria-labelledby=user-role-heading] button[type=submit]",
        None,
    )
    .await?;
    user_page_says(page, "bob", "Set the global role of bob to writer.").await?;
    s.run(
        "document.getElementById('upr-demo').value = 'comment_only';",
        &[],
    )
    .await?;
    press_and_confirm(page, "tr[data-project=demo] button[type=submit]", None).await?;
    user_page_says(page, "bob", "Set the role of bob on demo to comment_only.").await?;
    let cells = s
        .run(
            "return [...document.querySelector('tr[data-project=demo]').cells].slice(1, 3).map((c) => c.textContent.trim()).join('|');",
            &[],
        )
        .await?;
    ensure(cells == json!("comment_only|project role"), || {
        format!("demo: {cells}")
    })?;
    s.run("document.getElementById('upr-demo').value = '';", &[])
        .await?;
    press_and_confirm(page, "tr[data-project=demo] button[type=submit]", None).await?;
    user_page_says(
        page,
        "bob",
        "Cleared the role of bob on demo: their global role applies.",
    )
    .await?;
    let email = s.find("#user-email").await?;
    s.type_into(&email, "bob@example.com").await?;
    press_and_confirm(
        page,
        "article[aria-labelledby=user-email-heading] .role-form button[type=submit]",
        None,
    )
    .await?;
    user_page_says(page, "bob", "Set the email of bob to bob@example.com.").await?;
    press_and_confirm(
        page,
        "article[aria-labelledby=user-email-heading] form.inline button[type=submit]",
        None,
    )
    .await?;
    user_page_says(page, "bob", "Cleared the email of bob.").await?;
    press_and_confirm(page, "button[commandfor=disable-bob]", Some("disable-bob")).await?;
    user_page_says(
        page,
        "bob",
        "Disabled user bob: sign-in is refused, and their sessions and devices have ended.",
    )
    .await?;
    press_and_confirm(page, "button[commandfor=enable-bob]", Some("enable-bob")).await?;
    user_page_says(page, "bob", "Enabled user bob; they sign in again.").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_user_page_changes_a_user() -> TestResult<()> {
    in_browser(Browser::Chrome, "user-page", the_user_page_changes_a_user).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_user_page_changes_a_user() -> TestResult<()> {
    in_browser(Browser::Firefox, "user-page", the_user_page_changes_a_user).await
}

// --- JD-148 AMD02-03: the User page's cards and the email field -----------

/// What overflows on the User page: each card whose content reaches past
/// its own box (its `scrollWidth`, or any shown element inside it beyond
/// its edges), and each card of the first row whose top is not the first
/// card's. Empty when every card holds its column.
const USER_CARDS_OVERFLOW: &str = "const cards = [...document.querySelectorAll('section.cards > .card')]; const bad = []; const name = (card) => card.querySelector('h2')?.textContent.trim(); for (const card of cards) { const box = card.getBoundingClientRect(); if (card.scrollWidth > card.clientWidth) { bad.push(`${name(card)} scrolls (${card.scrollWidth} > ${card.clientWidth})`); } for (const el of card.querySelectorAll('*')) { if (el.closest('.visually-hidden')) { continue; } const r = el.getBoundingClientRect(); if (r.width > 0 && (r.right > box.right + 0.5 || r.left < box.left - 0.5)) { bad.push(`${name(card)}: ${el.tagName.toLowerCase()}${el.id ? '#' + el.id : ''} at ${Math.round(r.left)}-${Math.round(r.right)}, card ${Math.round(box.left)}-${Math.round(box.right)}`); break; } } } const first = cards[0]?.getBoundingClientRect(); for (const card of cards) { const r = card.getBoundingClientRect(); if (first && r.top < first.bottom && Math.abs(r.top - first.top) > 0.5) { bad.push(`${name(card)} starts at ${r.top}, not ${first.top}`); } } return bad;";

/// The User page's cards hold their columns at the default (fixed) width
/// and at full width in a 1280 px and a 1600 px window, and in a 390 px one (500 px in
/// headless Firefox): no card overflows, the Actions buttons wrap inside
/// their card, the email field fits its card, and the first row's cards
/// share their top (JD-148 AMD02-REQ-04). Before the narrow view's cards
/// are checked, its measured window width is: at most 390 px in Chrome and
/// 500 px in Firefox (AMD03-D-03). Each view's screenshot is kept in
/// `target/browser-screenshots/` for the builder log.
async fn the_user_page_cards_fit_at_every_width(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    sign_in_as_a_user(page).await?;
    cli(dir, &["user", "create", "bob"])?;
    cli(
        dir,
        &[
            "user",
            "email",
            "bob",
            "bob.with-a-longer-address@example.com",
        ],
    )?;
    let s = &page.session;
    let browser = if s
        .run("return navigator.userAgent.includes('Firefox');", &[])
        .await?
        == json!(true)
    {
        Browser::Firefox
    } else {
        Browser::Chrome
    };
    // At 1280 px the page is narrower than the fixed width's limit, so
    // 1600 px shows the fixed and full widths apart too.
    for (width, full, view) in [
        (1280, false, "1280-default"),
        (1280, true, "1280-full"),
        (1600, false, "1600-default"),
        (1600, true, "1600-full"),
        (390, false, "390"),
    ] {
        s.window_size(width, 900).await?;
        page.goto("/admin/users/bob").await?;
        s.run(
            "if (arguments[0]) { localStorage.setItem('joedocs-width', 'full'); } else { localStorage.removeItem('joedocs-width'); }",
            &[json!(full)],
        )
        .await?;
        page.goto("/admin/users/bob").await?;
        let state = s
            .run(
                "return { full: document.documentElement.dataset.width === 'full', buttons: document.querySelectorAll('article[aria-labelledby=user-actions-heading] .key-danger button').length };",
                &[],
            )
            .await?;
        ensure(
            state == json!({"full": full && width > 390, "buttons": 3}),
            || format!("{view}: {state}"),
        )?;
        if width == 390 {
            // Headless Firefox keeps its window at least 500 px wide, so
            // there the narrowest window it gives is checked (JD-148
            // AMD03-D-03), as the other narrow-window tests do.
            let narrowest = if browser == Browser::Firefox {
                500
            } else {
                390
            };
            let sizes = s
                .run(
                    "const e = document.documentElement; return { vw: window.innerWidth, client: e.clientWidth };",
                    &[],
                )
                .await?;
            ensure(
                sizes["vw"].as_u64().is_some_and(|vw| vw <= narrowest),
                || format!("{view}: the window is not {narrowest} px or narrower: {sizes}"),
            )?;
        }
        let path = screenshot_path(&format!("amd02-03-user-page-{view}"), browser);
        s.screenshot(&path).await?;
        let bad = s.run(USER_CARDS_OVERFLOW, &[]).await?;
        ensure(bad == json!([]), || format!("{view}: {bad}"))?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_user_page_cards_fit_at_every_width() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "user-page-cards",
        the_user_page_cards_fit_at_every_width,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_user_page_cards_fit_at_every_width() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "user-page-cards",
        the_user_page_cards_fit_at_every_width,
    )
    .await
}

/// The email field leaves the check to the server (JD-148 AMD02-D-05): it
/// saves `josé@example.com`, which the server accepts, and the server's
/// own message refuses `a@@example.com` (AMD02-REQ-06).
async fn the_user_page_email_field_leaves_the_check_to_the_server(page: &Page) -> TestResult<()> {
    sign_in_as_a_user(page).await?;
    cli(page.server.dir.path(), &["user", "create", "bob"])?;
    let s = &page.session;
    page.goto("/admin/users/bob").await?;
    let submit = "article[aria-labelledby=user-email-heading] .role-form button[type=submit]";
    let email = s.find("#user-email").await?;
    s.type_into(&email, "josé@example.com").await?;
    s.click(&s.find(submit).await?).await?;
    user_page_says(page, "bob", "Set the email of bob to josé@example.com.").await?;
    s.run("document.getElementById('user-email').value = '';", &[])
        .await?;
    let email = s.find("#user-email").await?;
    s.type_into(&email, "a@@example.com").await?;
    s.click(&s.find(submit).await?).await?;
    s.wait_across_pages(
        "the server's refusal of a@@example.com",
        "return location.pathname.startsWith('/admin/users/bob') && document.readyState === 'complete' && (document.querySelector('.notice.error')?.textContent ?? '').includes('\"a@@example.com\" is not an email address');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_user_page_email_field_leaves_the_check_to_the_server() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "user-page-email",
        the_user_page_email_field_leaves_the_check_to_the_server,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_user_page_email_field_leaves_the_check_to_the_server() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "user-page-email",
        the_user_page_email_field_leaves_the_check_to_the_server,
    )
    .await
}

/// Which users the Users table shows, by name, comma-separated.
const USERS_SHOWN: &str = "return [...document.querySelectorAll('#users-results tr[data-user]')].map((r) => r.dataset.user).join(',');";

/// The one-line filter of `form` (JD-148 AMD02-D-02): no chip, count or
/// Clear all, and `Filter:` beside the switch, the line one row high.
fn one_line_filter(form: &str) -> String {
    format!(
        "const form = document.getElementById('{form}'); const line = form.querySelector('.filter-line'); const label = line?.querySelector('.filter-line-label'); const sw = line?.querySelector('label.switch'); const mid = (e) => {{ const r = e.getBoundingClientRect(); return r.top + r.height / 2; }}; return !!line && !form.querySelector('[data-filter-chips], [data-filter-count], [data-filter-clear], [data-filter-bar], [data-filter-panel]') && label.textContent === 'Filter:' && Math.abs(mid(label) - mid(sw)) < 2 && line.getBoundingClientRect().height <= sw.getBoundingClientRect().height + 1;"
    )
}

/// Hide inactive users hides the disabled and the removed user without a
/// reload, keeps `inactive=hide` in the address and says so in the live
/// region; the switch, on one line, brings them back (JD-148 AMD01-REQ-10,
/// AMD02-REQ-01 and AMD02-REQ-02).
async fn hide_inactive_users_filters_the_users_table(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    sign_in_as_a_user(page).await?;
    cli(dir, &["user", "create", "bob"])?;
    cli(dir, &["user", "create", "carl"])?;
    cli(dir, &["user", "disable", "carl"])?;
    cli(dir, &["user", "create", "dave"])?;
    cli(dir, &["user", "remove", "dave"])?;
    let s = &page.session;
    page.goto("/admin/users").await?;
    s.run("window.joedocsStayed = true;", &[]).await?;
    let all = s.run(USERS_SHOWN, &[]).await?;
    ensure(all == json!("alice,bob,carl,dave"), || {
        format!("shown at first: {all}")
    })?;
    let line = s.run(&one_line_filter("users-filters"), &[]).await?;
    ensure(line == json!(true), || {
        "the filter is not one line".to_owned()
    })?;
    s.click(&s.find("label[for=uf-inactive]").await?).await?;
    let hidden = s.wait_for(
        "carl and dave hidden, the address kept",
        &format!(
            "return (() => {{ {USERS_SHOWN} }})() === 'alice,bob' && location.search === '?inactive=hide' && document.getElementById('live-region')?.textContent.includes('Inactive users hidden') && window.joedocsStayed === true;"
        ),
        WAIT,
    )
    .await;
    let state = s.run(&format!("return {{ shown: (() => {{ {USERS_SHOWN} }})(), search: location.search, said: document.getElementById('live-region')?.textContent, stayed: window.joedocsStayed === true }};"), &[]).await?;
    hidden.map_err(|e| format!("{e}; the page: {state}"))?;
    let line = s.run(&one_line_filter("users-filters"), &[]).await?;
    ensure(line == json!(true), || {
        "on: the filter is not one line".to_owned()
    })?;
    // The switch turns it off.
    s.click(&s.find("label[for=uf-inactive]").await?).await?;
    s.wait_for(
        "every user back after the switch",
        &format!(
            "return (() => {{ {USERS_SHOWN} }})() === 'alice,bob,carl,dave' && location.search === '' && !document.getElementById('uf-inactive').checked && document.getElementById('live-region')?.textContent.includes('Every user shown') && window.joedocsStayed === true;"
        ),
        WAIT,
    )
    .await?;
    // The address alone turns it on.
    page.goto("/admin/users?inactive=hide").await?;
    let shown = s.run(USERS_SHOWN, &[]).await?;
    ensure(shown == json!("alice,bob"), || {
        format!("shown from the address: {shown}")
    })?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_hide_inactive_users_filters_the_users_table() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "hide-inactive-users",
        hide_inactive_users_filters_the_users_table,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_hide_inactive_users_filters_the_users_table() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "hide-inactive-users",
        hide_inactive_users_filters_the_users_table,
    )
    .await
}

// --- JD-148 AMD01-09: the project's Roles section ---------------------------

/// Which users the project's Roles table shows, comma-separated.
const ROLES_SHOWN: &str = "return [...document.querySelectorAll('#roles-results tr[data-role-user]')].map((r) => r.dataset.roleUser).join(',');";

/// The Roles section is full width after `AGENTS.md`, sorts, links a
/// global admin to each User page, and Hide inactive users, on one line,
/// filters it without a reload, with the address and the live region; its
/// form still sets a role after the table is swapped (JD-148
/// AMD01-REQ-09, AMD02-REQ-02). A removed user is never listed.
async fn the_project_roles_section_filters_sorts_and_sets(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    sign_in_as_a_user(page).await?;
    cli(dir, &["user", "create", "bob", "--role", "reader"])?;
    cli(dir, &["user", "create", "carl", "--role", "reader"])?;
    cli(dir, &["user", "disable", "carl"])?;
    cli(dir, &["user", "create", "dave", "--role", "reader"])?;
    cli(dir, &["user", "remove", "dave"])?;
    let s = &page.session;
    page.goto("/admin/projects/demo").await?;
    s.run("window.joedocsStayed = true;", &[]).await?;
    let layout = s
        .run(
            "const at = (id) => { const e = document.getElementById(id); return e ? e.getBoundingClientRect().top + scrollY : -1; }; const section = document.querySelector('section.project-roles'); return { order: at('agents-heading') < at('roles-heading') && at('roles-heading') < at('keys-file-heading'), wide: Math.abs(section.getBoundingClientRect().width - document.querySelector('section.project-file').getBoundingClientRect().width) < 2, heads: [...section.querySelectorAll('thead th')].map((th) => th.textContent.replace(/[↕↑↓]/g, '').trim()).join('|'), link: section.querySelector('tr[data-role-user=bob] a')?.getAttribute('href') };",
            &[],
        )
        .await?;
    ensure(
        layout
            == json!({
                "order": true,
                "wide": true,
                "heads": "User|Role|From|State|Authenticator|Last sign-in (UTC)|Change",
                "link": "/admin/users/bob",
            }),
        || format!("layout: {layout}"),
    )?;
    let shown = s.run(ROLES_SHOWN, &[]).await?;
    ensure(shown == json!("bob,carl"), || format!("shown: {shown}"))?;
    // Sorted by State: disabled before waiting for setup.
    s.click(
        &s.find("section.project-roles thead th:nth-child(4) .sort-button")
            .await?,
    )
    .await?;
    s.wait_for(
        "the table sorted by state",
        &format!("return (() => {{ {ROLES_SHOWN} }})() === 'carl,bob';"),
        WAIT,
    )
    .await?;
    let line = s.run(&one_line_filter("roles-filters"), &[]).await?;
    ensure(line == json!(true), || {
        "the filter is not one line".to_owned()
    })?;
    s.click(&s.find("label[for=rf-inactive]").await?).await?;
    s.wait_for(
        "carl hidden, the address, without a reload",
        &format!(
            "return (() => {{ {ROLES_SHOWN} }})() === 'bob' && location.search === '?inactive=hide' && document.getElementById('live-region')?.textContent.includes('Inactive users hidden') && window.joedocsStayed === true;"
        ),
        WAIT,
    )
    .await?;
    let line = s.run(&one_line_filter("roles-filters"), &[]).await?;
    ensure(line == json!(true), || {
        "on: the filter is not one line".to_owned()
    })?;
    s.click(&s.find("label[for=rf-inactive]").await?).await?;
    s.wait_for(
        "carl back after the switch",
        &format!(
            "return (() => {{ {ROLES_SHOWN} }})() === 'bob,carl' && location.search === '' && document.getElementById('live-region')?.textContent.includes('Every user shown') && window.joedocsStayed === true;"
        ),
        WAIT,
    )
    .await?;
    // The swapped table's form still sets a role.
    s.run(
        "document.getElementById('pr-bob').value = 'comment_only';",
        &[],
    )
    .await?;
    s.click(&s.find("tr[data-role-user=bob] .role-form button").await?)
        .await?;
    s.wait_across_pages(
        "bob comment_only on demo",
        "return location.pathname === '/admin/projects/demo' && document.querySelector('.notice.ok')?.textContent.trim() === 'Set the role of bob on demo to comment_only.' && document.querySelector('tr[data-role-user=bob]')?.cells[1].textContent.trim() === 'comment_only';",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_project_roles_section_filters_sorts_and_sets() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "project-roles",
        the_project_roles_section_filters_sorts_and_sets,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_project_roles_section_filters_sorts_and_sets() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "project-roles",
        the_project_roles_section_filters_sorts_and_sets,
    )
    .await
}

// --- JD-156 STEP-06: the Skills page --------------------------------------------

/// The side menu's Skills item leads to the list by keyboard, a skill's
/// link opens its page with its text, and neither scrolls sideways in a
/// narrow window.
async fn the_skills_page_is_reached_and_read(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.window_size(1280, 800).await?;
    page.goto("/admin/").await?;
    // From Users, one Tab further is Skills: the menu's order.
    s.run(
        "document.querySelector('.sidenav a[href=\"/admin/users\"]').focus();",
        &[],
    )
    .await?;
    s.press(TAB).await?;
    s.wait_for(
        "the focus on Skills",
        "return document.activeElement?.getAttribute('href') === '/admin/skills' && document.activeElement.textContent.trim() === 'Skills';",
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the list, whole in the window",
        "const wrap = document.querySelector('.table-wrap');
         return location.pathname === '/admin/skills' && document.querySelectorAll('tr[data-skill]').length === 11
           && wrap.scrollWidth <= wrap.clientWidth;",
        WAIT,
    )
    .await?;
    s.click(&s.find("tr[data-skill=joedocs-planner] a").await?)
        .await?;
    s.wait_across_pages(
        "the planner's page",
        "return location.pathname === '/admin/skills/joedocs-planner' && document.querySelector('h1').textContent === 'joedocs-planner'
           && document.querySelector('.markdown h2').textContent.includes('JoeDocs Delivery Planner')
           && !document.querySelector('.markdown').textContent.includes('description:');",
        WAIT,
    )
    .await?;
    s.window_size(390, 900).await?;
    for path in ["/admin/skills", "/admin/skills/joedocs-planner"] {
        fits_narrow(page, path).await?;
    }
    Ok(())
}

/// A skill's name of 64 letters, the longest, without a hyphen to break at.
fn long_skill_name() -> String {
    "abcdefgh".repeat(8)
}

/// A skill page's head wraps a long name and a description without a
/// space, so the page does not scroll sideways (JD-157 LOW-03).
async fn a_long_skill_head_wraps(page: &Page) -> TestResult<()> {
    let name = long_skill_name();
    page.session.window_size(390, 900).await?;
    for path in [format!("/admin/skills/{name}"), "/admin/skills".to_owned()] {
        fits_narrow(page, &path).await?;
    }
    page.goto(&format!("/admin/skills/{name}")).await?;
    page.session
        .wait_for(
            "the whole head in the window",
            &format!(
                "const parts = [...document.querySelectorAll('.crumbs, h1, .lede')];
                 return parts.length === 3 && parts[1].textContent === '{name}'
                   && parts.every((part) => part.scrollWidth <= part.clientWidth);"
            ),
            WAIT,
        )
        .await?;
    Ok(())
}

/// Runs [`a_long_skill_head_wraps`] with a skills folder that adds one.
async fn with_a_long_skill(browser: Browser) -> TestResult<()> {
    let folder = TempDir::new()?;
    let dir = folder.path().join(long_skill_name());
    std::fs::create_dir(&dir)?;
    std::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {}\ndescription: {}\n---\n\n# Long\n",
            long_skill_name(),
            "unbroken".repeat(40)
        ),
    )?;
    let path = folder.path().to_str().ok_or("not UTF-8")?;
    in_browser_with(
        browser,
        "long-skill",
        &[("JOEDOCS__SKILLS__DIR", path)],
        a_long_skill_head_wraps,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_long_skill_head_wraps() -> TestResult<()> {
    with_a_long_skill(Browser::Chrome).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_long_skill_head_wraps() -> TestResult<()> {
    with_a_long_skill(Browser::Firefox).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_skills_page_is_reached_and_read() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "skills",
        the_skills_page_is_reached_and_read,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_skills_page_is_reached_and_read() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "skills",
        the_skills_page_is_reached_and_read,
    )
    .await
}

/// While the choice about an older draft is open after an upload, nothing
/// changes the text: not typing, a paste, the toolbar, a shortcut or a menu
/// (JD-159 AMD03-REQ-05). Preview still shows the uploaded text.
async fn nothing_changes_the_waiting_text(page: &Page, file: &str) -> TestResult<()> {
    let s = &page.session;
    editor_ready(page).await?;
    let area = s.find("#document-text").await?;
    let before = s
        .run(
            "return document.getElementById('document-text').value;",
            &[],
        )
        .await?;
    ensure(
        before.as_str().is_some_and(|text| text.contains(file)),
        || format!("the file's text: {before}"),
    )?;
    let state = s
        .run(
            "const a = document.getElementById('document-text'); const w = document.querySelector('[data-draft-choice-wait]');
             return [a.readOnly, w.checkVisibility(), a.getAttribute('aria-describedby').split(' ').includes(w.id)];",
            &[],
        )
        .await?;
    ensure(state == json!([true, true, true]), || {
        format!("the text waits, saying so: {state}")
    })?;
    s.type_into(&area, "TYPED").await?;
    s.press_with(CONTROL, "b").await?;
    s.press_with(CONTROL, "k").await?;
    s.press(ENTER).await?;
    s.click(&s.find("[data-toolbar] [data-md=bold]").await?)
        .await?;
    s.click(&s.find("[data-toolbar] [data-md=quick]").await?)
        .await?;
    s.click(&s.find("[data-toolbar] [data-md-menu=callout]").await?)
        .await?;
    // A paste, a drop, and each action the menus hold.
    let left = s
        .run(
            "const a = document.getElementById('document-text');
             a.focus(); a.setSelectionRange(0, 0);
             document.execCommand('insertText', false, 'PASTED');
             for (const b of document.querySelectorAll('[data-editor] [data-md]')) b.click();
             return [a.value, document.querySelector('dialog[open], [data-editor] [popover]:popover-open') === null];",
            &[],
        )
        .await?;
    ensure(left == json!([before, true]), || {
        format!("the text changed while waiting: {left}")
    })?;
    // Tab moves on rather than indenting.
    s.press(TAB).await?;
    s.wait_for(
        "Tab leaves the text",
        "return document.activeElement?.id !== 'document-text';",
        WAIT,
    )
    .await?;
    s.run(
        "document.querySelector('[data-view-choice=preview]').click();",
        &[],
    )
    .await?;
    s.wait_for(
        "Preview shows the file's text",
        "return document.querySelector('[data-preview]').getAttribute('aria-busy') === 'false' && document.querySelector('[data-preview]').textContent.includes('From');",
        WAIT,
    )
    .await?;
    s.run(
        "document.querySelector('[data-view-choice=write]').click();",
        &[],
    )
    .await?;
    Ok(())
}

/// Types at the end of the text, and finds it kept when `path` is opened
/// again.
async fn typing_is_kept(page: &Page, path: &str, typed: &str) -> TestResult<()> {
    let s = &page.session;
    let state = s
        .run(
            "const a = document.getElementById('document-text'); a.focus(); a.setSelectionRange(a.value.length, a.value.length); return [a.readOnly, document.querySelectorAll('[data-editor] [aria-disabled]').length];",
            &[],
        )
        .await?;
    ensure(state == json!([false, 0]), || {
        format!("the text can be changed again: {state}")
    })?;
    s.type_into(&s.find("#document-text").await?, typed).await?;
    s.wait_for(
        "the draft kept",
        &format!("return Object.values(localStorage).some(v => v.includes('{typed}'));"),
        WAIT,
    )
    .await?;
    page.goto(path).await?;
    editor_ready(page).await?;
    let text = s
        .run(
            "return document.getElementById('document-text').value;",
            &[],
        )
        .await?;
    ensure(
        text.as_str().is_some_and(|text| text.contains(typed)),
        || format!("{path} opened again: {text}"),
    )?;
    Ok(())
}

/// Keeps `Old draft.` at `path`, then uploads `file` from `from` with the
/// dialog, which `menu` (when given) holds, and waits for the choice.
async fn upload_over_a_draft(
    page: &Page,
    (path, from): (&str, &str),
    menu: bool,
    file: &std::path::Path,
) -> TestResult<()> {
    let s = &page.session;
    page.goto(path).await?;
    s.run("localStorage.clear();", &[]).await?;
    page.goto(path).await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#document-text").await?, "Old draft.")
        .await?;
    s.wait_for(
        "the old draft kept",
        "return Object.values(localStorage).some(v => v.includes('Old draft.'));",
        WAIT,
    )
    .await?;
    page.goto(from).await?;
    if menu {
        s.click(&s.find("#doc-actions-button").await?).await?;
    }
    s.click(&s.find("[commandfor=upload][command=show-modal]").await?)
        .await?;
    s.type_into(&s.find("#upload-file").await?, &file.display().to_string())
        .await?;
    s.wait_across_pages(
        "the page asking about the draft",
        "return document.readyState === 'complete' && document.querySelector('[data-draft-choice]')?.hidden === false;",
        WAIT,
    )
    .await?;
    Ok(())
}

async fn an_upload_waits_for_the_draft_choice(page: &Page) -> TestResult<()> {
    let files = tempfile::tempdir()?;
    let named = files.path().join("a.md");
    std::fs::write(&named, "---\ntitle: T\nproject: demo\n---\nFrom file.\n")?;
    let bare = files.path().join("b.md");
    std::fs::write(&bare, "From a file without a project.\n")?;
    for (name, key) in [("other", "OTHER"), ("third", "THIRD")] {
        cli(
            page.server.dir.path(),
            &["project", "add", name, "--key", key, "--title", name],
        )?;
    }
    let made = page.server.new_document("Log", "The log.\n").await?;
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    let new = "/admin/documents/new?project=demo";
    let file_page = format!("/admin/documents/{made}/files/new");
    let document = format!("/admin/documents/{made}");
    for (path, from, menu) in [
        (new, "/admin/documents", false),
        (file_page.as_str(), document.as_str(), true),
    ] {
        upload_over_a_draft(page, (path, from), menu, &named).await?;
        nothing_changes_the_waiting_text(page, "From file.").await?;
        s.click(&s.find("[data-draft-keep-text]").await?).await?;
        typing_is_kept(page, path, "AFTER KEEP").await?;
        upload_over_a_draft(page, (path, from), menu, &named).await?;
        editor_ready(page).await?;
        s.click(&s.find("[data-draft-restore]").await?).await?;
        typing_is_kept(page, path, "AFTER RESTORE").await?;
    }
    // Choosing a project that keeps no different draft ends the wait too;
    // one that keeps another goes on with it.
    upload_over_a_draft(page, (new, "/admin/documents"), false, &named).await?;
    editor_ready(page).await?;
    s.run(
        "localStorage.setItem(arguments[0], JSON.stringify({ v: 2, text: 'Earlier other', base: '', at: 1 }));",
        &[json!(create_key("other"))],
    )
    .await?;
    choose_project(page, "other").await?;
    nothing_changes_the_waiting_text(page, "From file.").await?;
    choose_project(page, "third").await?;
    typing_is_kept(page, "/admin/documents/new?project=third", "AFTER PROJECT").await?;

    // The offered draft gone, with no project chosen (AMD03-REQ-06).
    upload_over_a_draft(
        page,
        ("/admin/documents/new", "/admin/documents"),
        false,
        &bare,
    )
    .await?;
    editor_ready(page).await?;
    s.run("localStorage.clear();", &[]).await?;
    s.click(&s.find("[data-draft-restore]").await?).await?;
    let said = s
        .run(
            "const g = document.querySelector('[data-draft-gone]'); return [g.hidden, g.textContent];",
            &[],
        )
        .await?;
    ensure(
        said == json!([
            false,
            "Project (not chosen) no longer has an unsaved draft: your text is kept for it."
        ]),
        || format!("the draft gone: {said}"),
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_upload_waits_for_the_draft_choice() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "upload-choice",
        an_upload_waits_for_the_draft_choice,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_upload_waits_for_the_draft_choice() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "upload-choice",
        an_upload_waits_for_the_draft_choice,
    )
    .await
}

/// A press that leaves the Tags field makes the capsule when it ends, by a
/// release or by the browser cancelling it, and once (JD-159 AMD03-REQ-07).
async fn a_cancelled_press_makes_the_tag(page: &Page) -> TestResult<()> {
    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto("/admin/documents/new?project=demo").await?;
    editor_ready(page).await?;
    let tags = "return [...document.querySelectorAll('.tag')].map((t) => t.querySelector('span').textContent);";
    for (ends, typed, wanted) in [
        ("pointercancel", "one", json!(["one"])),
        ("pointerup", "two", json!(["one", "two"])),
    ] {
        let entry = s.find("#edit-tags").await?;
        s.type_into(&entry, typed).await?;
        let during = s
            .run(
                "const press = (type) => document.body.dispatchEvent(new PointerEvent(type, { bubbles: true }));
                 press('pointerdown'); document.activeElement.blur();
                 const n = document.querySelectorAll('.tag').length;
                 press(arguments[0]); return n;",
                &[json!(ends)],
            )
            .await?;
        s.wait_for(
            "the capsule",
            &format!(
                "return document.querySelectorAll('.tag').length === {};",
                wanted.as_array().map_or(0, Vec::len)
            ),
            WAIT,
        )
        .await?;
        let now = s.run(tags, &[]).await?;
        ensure(
            now == wanted && during == json!(wanted.as_array().map_or(0, Vec::len) - 1),
            || format!("after {ends}: {now}, during the press {during}"),
        )?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_cancelled_press_makes_the_tag() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "tag-press",
        a_cancelled_press_makes_the_tag,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_cancelled_press_makes_the_tag() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "tag-press",
        a_cancelled_press_makes_the_tag,
    )
    .await
}

// --- JD-164 STEP-11: a moved file takes its links along ----------------------

/// Whether the Move file dialog is open.
const MOVE_DIALOG_OPEN: &str = "return document.getElementById('move-dialog').open;";

/// The Move file dialog's box is off when it opens; ticked from the
/// keyboard, the move changes the links to the file, which then open it in
/// the document it joined.
async fn a_moved_file_takes_its_links_along(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let done = server.new_document("Done", "# Done\n").await?;
    let list = server.new_document("Backlog", "# Backlog\n").await?;
    server
        .mcp(
            "new_document_file",
            json!({ "document_id": list, "file": "items/one", "content": "# One\n\n## Scope\n\nIn.\n" }),
        )
        .await?;
    let link = format!("Next: (({list}/items/one#Scope))\n");
    server.update_document(&list, 2, &link).await?;
    let notes = server.new_document("Notes", &link).await?;

    sign_in_as_a_user(page).await?;
    let s = &page.session;
    page.goto(&format!("/admin/documents/{list}?file=items%2Fone"))
        .await?;
    s.click(&s.find("#doc-actions-button").await?).await?;
    s.click(
        &s.find("[commandfor=\"move-dialog\"][role=\"menuitem\"]")
            .await?,
    )
    .await?;
    s.wait_for("the Move file dialog to open", MOVE_DIALOG_OPEN, WAIT)
        .await?;
    let ticked = "return document.getElementById('move-links').checked;";
    let before = s.run(ticked, &[]).await?;
    ensure(before == json!(false), || "the box started ticked".into())?;
    let to = s.find("#move-to").await?;
    s.type_into(&to, &done).await?;
    // To, As, then the box: Space ticks it.
    s.press(TAB).await?;
    s.press(TAB).await?;
    let focused = s.run("return document.activeElement.id;", &[]).await?;
    ensure(focused == json!("move-links"), || {
        format!("Tab went to {focused}")
    })?;
    s.press(" ").await?;
    let after = s.run(ticked, &[]).await?;
    ensure(after == json!(true), || "Space did not tick the box".into())?;
    s.click(&s.find("#move-dialog button[type=\"submit\"]").await?)
        .await?;
    s.wait_across_pages(
        "the page after the move",
        "return new URLSearchParams(location.search).get('done') === 'moved';",
        WAIT,
    )
    .await?;
    let notice = s
        .run(
            "return document.querySelector('.notice.ok').textContent.trim();",
            &[],
        )
        .await?;
    ensure(
        notice.as_str().is_some_and(|n| {
            n.starts_with(&format!("Moved here from {list};"))
                && n.ends_with("The links to it in 2 documents were rewritten.")
        }),
        || format!("the notice read {notice}"),
    )?;

    // The link in another document opens the file where it is now.
    page.goto(&format!("/admin/documents/{notes}")).await?;
    s.click(&s.find(".markdown a.quicklink").await?).await?;
    s.wait_across_pages(
        "the moved file",
        &format!(
            "return location.pathname === '/admin/documents/{done}' && location.search === '?file=items%2Fone' && document.getElementById(location.hash.slice(1)) !== null;"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_moved_file_takes_its_links_along() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "move-links",
        a_moved_file_takes_its_links_along,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_moved_file_takes_its_links_along() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "move-links",
        a_moved_file_takes_its_links_along,
    )
    .await
}

// --- JD-164 AMD01-02: a quick link that closes itself in the search boxes -----

/// The two search boxes: a page, and the box on it.
const SEARCH_BOXES: [(&str, &str); 2] = [("/admin/", "#global-search"), ("/admin/search", "#s-q")];

/// Types `text` a key at a time, on whatever has focus.
async fn type_keys(s: &Session, text: &str) -> TestResult<()> {
    for key in text.chars() {
        s.press(&key.to_string()).await?;
    }
    Ok(())
}

/// Puts focus in the search box `selector` with `text` in it and the
/// cursor at `at`, as if it had been there before.
async fn search_box_with(s: &Session, selector: &str, text: &str, at: usize) -> TestResult<()> {
    s.run(
        "const b = document.querySelector(arguments[0]); b.blur(); b.value = arguments[1]; b.focus(); b.setSelectionRange(arguments[2], arguments[2]);",
        &[json!(selector), json!(text), json!(at)],
    )
    .await?;
    Ok(())
}

/// What the box with focus holds, with `|` where the cursor is.
async fn box_text(s: &Session) -> TestResult<String> {
    let shown = s
        .run(
            "const b = document.activeElement; const [from, to] = [b.selectionStart, b.selectionEnd];
             return from === to ? `${b.value.slice(0, from)}|${b.value.slice(from)}` : `${b.value} [${from}, ${to}]`;",
            &[],
        )
        .await?;
    Ok(shown.as_str().unwrap_or_default().to_owned())
}

/// Fails unless the box with focus shows `wanted` (`|` for the cursor).
async fn expect_box(s: &Session, what: &str, wanted: &str) -> TestResult<()> {
    let shown = box_text(s).await?;
    ensure(shown == wanted, || {
        format!("{what}: the box holds {shown}, not {wanted}")
    })
}

/// `((` typed in a search box gets its `))` after the cursor, which typing
/// `))` moves past, and Backspace and Ctrl+Z take away; only where a link
/// is begun (JD-164 AMD01-D-04, D-05).
async fn a_quick_link_closes_itself_in_a_search_box(page: &Page) -> TestResult<()> {
    let s = &page.session;
    for (path, selector) in SEARCH_BOXES {
        let case = |what: &str| format!("{selector}: {what}");
        page.goto(path).await?;
        search_box_with(s, selector, "", 0).await?;
        type_keys(s, "((").await?;
        expect_box(s, &case("typed (("), "((|))").await?;
        type_keys(s, "DEMO-1").await?;
        expect_box(s, &case("the ID inside"), "((DEMO-1|))").await?;
        type_keys(s, ")").await?;
        expect_box(s, &case("one )"), "((DEMO-1)|)").await?;
        type_keys(s, ") x)").await?;
        expect_box(s, &case("typed whole, then on"), "((DEMO-1)) x)|").await?;

        // A keyboard whose typing cannot be stopped first, as on a phone.
        search_box_with(s, selector, "", 0).await?;
        type_keys(s, "((DEMO-1").await?;
        for _ in 0..2 {
            s.run("document.execCommand('insertText', false, ')');", &[])
                .await?;
        }
        expect_box(s, &case("typed whole on a phone"), "((DEMO-1))|").await?;

        // Taken away again.
        search_box_with(s, selector, "", 0).await?;
        type_keys(s, "((").await?;
        s.press(BACKSPACE).await?;
        expect_box(s, &case("Backspace after the closing"), "(|").await?;
        search_box_with(s, selector, "", 0).await?;
        type_keys(s, "((").await?;
        s.press_with(CONTROL, "z").await?;
        expect_box(s, &case("Ctrl+Z after the closing"), "((|").await?;
        // With something inside, Backspace deletes that alone.
        search_box_with(s, selector, "", 0).await?;
        type_keys(s, "((J").await?;
        s.press(BACKSPACE).await?;
        expect_box(s, &case("Backspace after a letter"), "((|))").await?;

        // Before a space it closes, before a word it does not, nor for a
        // third (.
        search_box_with(s, selector, " cache", 0).await?;
        type_keys(s, "((").await?;
        expect_box(s, &case("before a space"), "((|)) cache").await?;
        type_keys(s, "J)").await?;
        expect_box(s, &case("a ) before a space"), "((J)|) cache").await?;
        search_box_with(s, selector, "cache", 0).await?;
        type_keys(s, "((").await?;
        expect_box(s, &case("before a word"), "((|cache").await?;
        search_box_with(s, selector, "((", 2).await?;
        type_keys(s, "(").await?;
        expect_box(s, &case("a third ("), "(((|").await?;

        // Over selected text it only replaces it (AMD02-D-10), and the next
        // link typed closes itself again.
        search_box_with(s, selector, "(abc", 0).await?;
        s.run("document.activeElement.setSelectionRange(1, 4);", &[])
            .await?;
        type_keys(s, "(").await?;
        expect_box(s, &case("a ( over a selection"), "((|").await?;
        type_keys(s, " ((").await?;
        expect_box(s, &case("typed straight after"), "(( ((|))").await?;
        // As a phone's keyboard types it.
        search_box_with(s, selector, "", 0).await?;
        for _ in 0..2 {
            s.run("document.execCommand('insertText', false, '(');", &[])
                .await?;
        }
        expect_box(s, &case("typed (( on a phone"), "((|))").await?;

        // Pasted, it stays as it was copied.
        search_box_with(s, selector, "((", 0).await?;
        s.press_with(CONTROL, "a").await?;
        s.press_with(CONTROL, "x").await?;
        expect_box(s, &case("cut"), "|").await?;
        s.press_with(CONTROL, "v").await?;
        expect_box(s, &case("pasted"), "((|").await?;

        // Once the cursor has left the link, a ) is a ) again.
        search_box_with(s, selector, "", 0).await?;
        type_keys(s, "((J").await?;
        s.press(END).await?;
        expect_box(s, &case("End"), "((J))|").await?;
        // The browser says once a frame that the cursor moved.
        s.run(
            "return new Promise((done) => requestAnimationFrame(() => setTimeout(done)));",
            &[],
        )
        .await?;
        s.press(ARROW_LEFT).await?;
        s.press(ARROW_LEFT).await?;
        type_keys(s, ")").await?;
        expect_box(s, &case("a ) after coming back"), "((J)|))").await?;
    }
    Ok(())
}

/// The suggestions wait for something inside the link, and Enter from
/// inside it opens what it names, or lists what links to it on the Search
/// page.
async fn a_quick_link_is_searched_from_inside_it(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Search plan", "The plan.\n")
        .await?;
    let source = page
        .server
        .new_document("Links", &format!("See (({id})).\n"))
        .await?;
    let s = &page.session;
    page.goto("/admin/").await?;
    s.click(&s.find("#global-search").await?).await?;
    s.run(HOLD_SUGGESTIONS, &[]).await?;
    type_keys(s, "((").await?;
    expect_box(s, "typed ((", "((|))").await?;
    let asked = s.run("return window.joedocsHeld;", &[]).await?;
    ensure(asked == json!(0), || {
        format!("{asked} suggestion requests for an empty link")
    })?;
    s.run("window.joedocsRelease();", &[]).await?;
    type_keys(s, &id).await?;
    s.wait_for(
        "the document the link names, suggested",
        &format!(
            "const l = document.getElementById('suggest-list'); const rows = [...l.querySelectorAll('[role=option]')];
             return !l.hidden && l.getAttribute('aria-busy') !== 'true' && rows.length === 2
               && rows[0].dataset.id === '{id}' && rows[1].textContent === 'What links to ‘(({id}))’';"
        ),
        WAIT,
    )
    .await?;
    expect_box(s, "the ID typed", &format!("(({id}|))")).await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "Enter to open the document",
        &format!("return location.pathname === '/admin/documents/{id}';"),
        WAIT,
    )
    .await?;
    page.goto("/admin/search").await?;
    s.click(&s.find("#s-q").await?).await?;
    type_keys(s, &format!("(({id}")).await?;
    s.press(ENTER).await?;
    s.wait_for(
        "what links to the document, listed",
        &format!(
            "return [...document.querySelectorAll('#results .hit-link')].some((a) => a.getAttribute('href') === '/admin/documents/{source}');"
        ),
        WAIT,
    )
    .await?;
    expect_box(s, "Enter in Words", &format!("(({id}|))")).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_quick_link_closes_itself_in_a_search_box() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "link-closes",
        a_quick_link_closes_itself_in_a_search_box,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_quick_link_closes_itself_in_a_search_box() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "link-closes",
        a_quick_link_closes_itself_in_a_search_box,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_quick_link_is_searched_from_inside_it() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "link-inside",
        a_quick_link_is_searched_from_inside_it,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_quick_link_is_searched_from_inside_it() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "link-inside",
        a_quick_link_is_searched_from_inside_it,
    )
    .await
}

// --- JD-168 AMD01-01: search tips in the empty search box ---------------------

/// Whether the tips show, the suggestions show, and the search box says it
/// has a list open.
const TIPS: &str = "
const t = document.getElementById('search-tips');
return [t.checkVisibility(), document.getElementById('suggest-list').checkVisibility(),
  document.getElementById('global-search').getAttribute('aria-expanded')];";

/// Fails unless the tips show or not, as `open` says, with the suggestions
/// closed.
async fn expect_tips(s: &Session, what: &str, open: bool) -> TestResult<()> {
    let shown = s.run(TIPS, &[]).await?;
    ensure(shown == json!([open, false, "false"]), || {
        format!("{what}: tips, suggestions and aria-expanded are {shown}")
    })
}

/// A click in the empty search box, `/` and Down open the tips, asking the
/// server for nothing; Tab does not, nor does a box with text. The first
/// character closes them, and so do Escape, an earlier search, a click
/// outside and leaving the form (JD-168 AMD01-D-02, D-03).
async fn the_empty_search_box_shows_tips(page: &Page) -> TestResult<()> {
    page.server.new_document("Cache plan", "Text.\n").await?;
    let s = &page.session;
    page.goto("/admin/").await?;
    let find = async || s.find("#global-search").await;
    expect_tips(s, "the page as opened", false).await?;
    let requests = "return performance.getEntriesByType('resource').length;";
    let before = s.run(requests, &[]).await?;
    s.click(&find().await?).await?;
    expect_tips(s, "a click in the empty box", true).await?;
    let said = "return document.getElementById('live-region').textContent;";
    let spoken = s.run(said, &[]).await?;
    ensure(
        spoken == json!("Search tips shown. Press Tab for all search syntax."),
        || format!("announced {spoken}"),
    )?;
    s.run(HOLD_SUGGESTIONS, &[]).await?;
    type_keys(s, "c").await?;
    expect_tips(s, "the first character", false).await?;
    s.press(BACKSPACE).await?;
    expect_tips(s, "the text deleted again", false).await?;
    let after = s.run(requests, &[]).await?;
    ensure(before == after, || {
        format!("{before} requests before the tips, {after} after")
    })?;
    s.press(ARROW_DOWN).await?;
    expect_tips(s, "Down in the empty box", true).await?;
    s.press(ESCAPE).await?;
    expect_tips(s, "Escape", false).await?;
    expect_box(s, "Escape", "|").await?;
    s.click(&find().await?).await?;
    expect_tips(s, "another click", true).await?;
    // A press on the tips keeps them, and the focus in the box.
    s.click(&s.find("#search-tips-title").await?).await?;
    expect_tips(s, "a click on the tips", true).await?;
    expect_box(s, "a click on the tips", "|").await?;
    s.click(&s.find("h1").await?).await?;
    expect_tips(s, "a click outside", false).await?;
    s.press("/").await?;
    expect_tips(s, "the / shortcut", true).await?;
    expect_box(s, "the / shortcut", "|").await?;

    // Two letters bring the suggestions, and only those.
    s.run("window.joedocsRelease();", &[]).await?;
    type_keys(s, "ca").await?;
    s.wait_for(
        "the suggestions in place of the tips",
        "return document.getElementById('suggest-list').checkVisibility() && !document.getElementById('search-tips').checkVisibility();",
        WAIT,
    )
    .await?;
    // A box with text never opens them.
    s.press(ESCAPE).await?;
    s.click(&find().await?).await?;
    expect_tips(s, "a click in a box with text", false).await?;
    tips_and_earlier_searches(page).await?;
    the_tips_link_to_the_syntax(page).await
}

/// Up and Down go through the earlier searches as before: one shown closes
/// the tips, and with none kept the tips stay.
async fn tips_and_earlier_searches(page: &Page) -> TestResult<()> {
    let s = &page.session;
    page.goto("/admin/").await?;
    s.click(&s.find("#global-search").await?).await?;
    s.press(ARROW_UP).await?;
    expect_tips(s, "Up with no earlier search", true).await?;
    search_from_the_top_bar(page, "cache").await?;
    page.goto("/admin/").await?;
    s.click(&s.find("#global-search").await?).await?;
    expect_tips(s, "a click", true).await?;
    s.press(ARROW_UP).await?;
    expect_box(s, "Up", "cache|").await?;
    expect_tips(s, "an earlier search", false).await?;
    s.press(ARROW_DOWN).await?;
    expect_box(s, "Down again", "|").await?;
    expect_tips(s, "back in the empty box", false).await?;
    s.press(ARROW_DOWN).await?;
    expect_tips(s, "Down in the empty box", true).await
}

/// Tab into the box opens nothing. From the box with the tips open, Tab
/// goes to their link, where Escape closes them and Enter opens the Search
/// page at its syntax section; on that page it opens the section in place.
async fn the_tips_link_to_the_syntax(page: &Page) -> TestResult<()> {
    const ON: &str = "return document.activeElement.id || document.activeElement.textContent;";
    let s = &page.session;
    page.goto("/admin/").await?;
    s.run("document.querySelector('.brand').focus();", &[])
        .await?;
    s.press(TAB).await?;
    let on = s.run(ON, &[]).await?;
    ensure(on == json!("global-search"), || format!("Tab went to {on}"))?;
    expect_tips(s, "Tab into the box", false).await?;
    s.press(ARROW_DOWN).await?;
    s.press(TAB).await?;
    let on = s.run(ON, &[]).await?;
    ensure(on == json!("All search syntax"), || {
        format!("Tab from the box went to {on}")
    })?;
    expect_tips(s, "the link with focus", true).await?;
    s.press(ESCAPE).await?;
    expect_tips(s, "Escape on the link", false).await?;
    expect_box(s, "Escape on the link", "|").await?;
    s.press(ARROW_DOWN).await?;
    s.press(TAB).await?;
    s.press(TAB).await?;
    expect_tips(s, "Tab past the link", false).await?;

    s.click(&s.find("#global-search").await?).await?;
    s.press(TAB).await?;
    s.press(ENTER).await?;
    let open = "const d = document.getElementById('search-syntax'); if (location.pathname !== '/admin/search' || !d?.open) return false; const at = d.getBoundingClientRect(); return at.top >= document.querySelector('.topbar').getBoundingClientRect().bottom && at.top < innerHeight;";
    s.wait_across_pages("the syntax section, open", open, WAIT)
        .await?;

    // On the Search page itself, nothing chosen there is lost.
    page.goto("/admin/search?type=notes").await?;
    s.click(&s.find("#global-search").await?).await?;
    s.click(&s.find("#search-tips a").await?).await?;
    s.wait_for("the section opened in place", open, WAIT)
        .await?;
    expect_tips(s, "the link followed", false).await?;
    let kept = s.run("return location.search;", &[]).await?;
    ensure(kept == json!("?type=notes"), || {
        format!("the filters became {kept}")
    })
}

/// The line on `/` is there only while the shortcut is on, and in a narrow
/// window the tips fill the width under the top bar, with no sideways
/// scroll.
async fn the_tips_fit_and_name_the_shortcut(page: &Page) -> TestResult<()> {
    let s = &page.session;
    page.goto("/admin/").await?;
    let slash = "return document.querySelector('[data-slash-tip]').checkVisibility();";
    for (stored, wanted) in [("off", false), ("on", true)] {
        s.run(
            "localStorage.setItem('joedocs-slash-search', arguments[0]);",
            &[json!(stored)],
        )
        .await?;
        page.goto("/admin/").await?;
        s.click(&s.find("#global-search").await?).await?;
        let shown = s.run(slash, &[]).await?;
        ensure(shown == json!(wanted), || {
            format!("the line on / with the shortcut {stored}: {shown}")
        })?;
    }
    for height in [900, 480] {
        s.window_size(390, height).await?;
        fits_narrow(page, "/admin/").await?;
        s.click(&s.find("#global-search").await?).await?;
        expect_tips(s, "a narrow window", true).await?;
        let place = s
            .run(
                "const t = document.getElementById('search-tips'); const at = t.getBoundingClientRect();
                 const bar = document.querySelector('.topbar').getBoundingClientRect();
                 const e = document.documentElement;
                 return { left: at.left, wide: Math.round(at.width) === e.clientWidth, under: Math.abs(at.top - bar.bottom) <= 1,
                   inside: at.bottom <= innerHeight + 1, sideways: t.scrollWidth > t.clientWidth || e.scrollWidth > e.clientWidth };",
                &[],
            )
            .await?;
        ensure(
            place
                == json!({ "left": 0, "wide": true, "under": true, "inside": true, "sideways": false }),
            || format!("the tips in a window {height} px high: {place}"),
        )?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_empty_search_box_shows_tips() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "search-tips",
        the_empty_search_box_shows_tips,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_empty_search_box_shows_tips() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "search-tips",
        the_empty_search_box_shows_tips,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_tips_fit_and_name_the_shortcut() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "search-tips-fit",
        the_tips_fit_and_name_the_shortcut,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_tips_fit_and_name_the_shortcut() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "search-tips-fit",
        the_tips_fit_and_name_the_shortcut,
    )
    .await
}

// --- JD-164 AMD01-03: earlier searches on the arrow keys ----------------------

/// The up arrow key.
const ARROW_UP: &str = "\u{e013}";

/// The searches kept for the page's search box, newest first; null for
/// none.
const KEPT: &str = "return JSON.parse(localStorage.getItem(document.getElementById('global-search').dataset.searches) ?? 'null');";

/// Counts the `input` events of the page's search boxes from here on, in
/// `window.joedocsInputs`, and holds every suggestion request back.
async fn watch_the_search_boxes(s: &Session) -> TestResult<()> {
    s.run(
        "window.joedocsInputs = 0; document.addEventListener('input', () => { window.joedocsInputs += 1; }, true);",
        &[],
    )
    .await?;
    s.run(HOLD_SUGGESTIONS, &[]).await?;
    Ok(())
}

/// Fails unless the page kept `wanted`, newest first.
async fn expect_kept(s: &Session, what: &str, wanted: &Value) -> TestResult<()> {
    let kept = s.run(KEPT, &[]).await?;
    ensure(kept == *wanted, || {
        format!("{what}: kept {kept}, not {wanted}")
    })
}

/// Searches for `words` from the Overview's search box with Enter, and
/// waits for the Search page.
async fn search_from_the_top_bar(page: &Page, words: &str) -> TestResult<()> {
    page.goto("/admin/").await?;
    let s = &page.session;
    s.type_into(&s.find("#global-search").await?, words).await?;
    s.press(ENTER).await?;
    on_the_search_page(s, words).await
}

/// Waits for the Search page for `words`.
async fn on_the_search_page(s: &Session, words: &str) -> TestResult<()> {
    s.wait_across_pages(
        &format!("the search for {words}"),
        &format!(
            "return location.pathname === '/admin/search' && document.readyState === 'complete' && new URLSearchParams(location.search).get('q') === '{words}' && document.documentElement.classList.contains('js');"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

/// Up and Down go through the earlier searches from an empty box, asking
/// for nothing; Space or the right arrow selects the one shown, Enter sends
/// it and Escape gives the empty box back; a box with text of its own keeps
/// the suggestions' keys (JD-164 AMD01-D-07, D-13).
async fn the_arrow_keys_recall_earlier_searches(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Cache plan", "The plan.\n")
        .await?;
    let s = &page.session;
    for words in ["redis", " cache ", "plan"] {
        page.goto("/admin/").await?;
        s.type_into(&s.find("#global-search").await?, words).await?;
        s.press(ENTER).await?;
        s.wait_across_pages(
            &format!("the search for {words}"),
            "return location.pathname === '/admin/search' && document.readyState === 'complete';",
            WAIT,
        )
        .await?;
    }
    page.goto("/admin/").await?;
    expect_kept(s, "after three", &json!(["plan", "cache", "redis"])).await?;
    s.click(&s.find("#global-search").await?).await?;
    watch_the_search_boxes(s).await?;
    s.press(ARROW_DOWN).await?;
    expect_box(s, "Down in an empty box", "|").await?;
    for (key, wanted) in [
        (ARROW_UP, "plan|"),
        (ARROW_UP, "cache|"),
        (ARROW_DOWN, "plan|"),
        (ARROW_DOWN, "|"),
        (ARROW_UP, "plan|"),
        (ARROW_UP, "cache|"),
        (ARROW_UP, "redis|"),
        (ARROW_UP, "redis|"),
    ] {
        s.press(key).await?;
        expect_box(s, "going through them", wanted).await?;
    }
    let said = "return document.getElementById('live-region').textContent;";
    let place = s.run(said, &[]).await?;
    ensure(place == json!("Search 3 of 3"), || {
        format!("announced {place}")
    })?;
    // Moving the cursor, or a key held with Shift, neither selects it nor
    // asks for anything.
    s.press(ARROW_LEFT).await?;
    expect_box(s, "Left", "redi|s").await?;
    s.press_with(SHIFT, ARROW_UP).await?;
    s.press(END).await?;
    s.press(ARROW_DOWN).await?;
    expect_box(s, "Down after moving the cursor", "cache|").await?;
    s.press(ESCAPE).await?;
    expect_box(s, "Escape", "|").await?;
    let quiet = "return [window.joedocsHeld, window.joedocsInputs, document.getElementById('suggest-list').hidden];";
    let asked = s.run(quiet, &[]).await?;
    ensure(asked == json!([0, 0, true]), || {
        format!("while going through them: {asked}")
    })?;

    // The right arrow selects: the suggestions are asked for, once, and the
    // arrows then choose one.
    s.press(ARROW_UP).await?;
    s.press(ARROW_RIGHT).await?;
    let asked = s.run(quiet, &[]).await?;
    ensure(asked == json!([1, 1, true]), || {
        format!("after the right arrow: {asked}")
    })?;
    s.run("window.joedocsRelease();", &[]).await?;
    let listed = format!(
        "const l = document.getElementById('suggest-list'); return !l.hidden && l.getAttribute('aria-busy') !== 'true' && !!l.querySelector('[data-id=\"{id}\"]');"
    );
    s.wait_for("the suggestions for the search selected", &listed, WAIT)
        .await?;
    let chosen =
        "return document.querySelector('#suggest-list [aria-selected=true]')?.dataset.id ?? null;";
    s.press(ARROW_DOWN).await?;
    let first = s.run(chosen, &[]).await?;
    s.press(ARROW_UP).await?;
    let last = s.run(chosen, &[]).await?;
    ensure(first == json!(id) && last == json!("search"), || {
        format!("the arrows chose {first}, then {last}")
    })?;
    expect_box(s, "choosing a suggestion", "plan|").await?;

    // With text of its own and the list closed, an arrow opens it again.
    s.press(ESCAPE).await?;
    expect_box(s, "Escape with the list open", "plan|").await?;
    s.press(ARROW_UP).await?;
    s.wait_for("the suggestions again", &listed, WAIT).await?;
    expect_box(s, "Up in a box with text", "plan|").await?;

    typing_or_enter_takes_the_search_shown(page, &listed).await
}

/// Space selects the search shown and types itself, and so does any other
/// typing; Enter sends it. `listed` waits for the suggestions.
async fn typing_or_enter_takes_the_search_shown(page: &Page, listed: &str) -> TestResult<()> {
    let s = &page.session;
    for (typed, wanted) in [(" plan", "cache plan|"), ("s", "caches|")] {
        search_box_with(s, "#global-search", "", 0).await?;
        s.press(ARROW_UP).await?;
        s.press(ARROW_UP).await?;
        type_keys(s, typed).await?;
        expect_box(s, "typing", wanted).await?;
        s.press(ARROW_DOWN).await?;
        expect_box(s, "Down after typing", wanted).await?;
    }
    search_box_with(s, "#global-search", "", 0).await?;
    s.press(ARROW_UP).await?;
    s.press(ARROW_UP).await?;
    s.press(SPACE).await?;
    s.wait_for("the suggestions after Space", listed, WAIT)
        .await?;

    // Enter sends the one shown, which is then the newest.
    search_box_with(s, "#global-search", "", 0).await?;
    for _ in 0..3 {
        s.press(ARROW_UP).await?;
    }
    s.press(ENTER).await?;
    on_the_search_page(s, "redis").await?;
    expect_kept(s, "after Enter", &json!(["redis", "plan", "cache"])).await
}

/// In Words on the Search page the keys do the same, and the results stay
/// as they are until an earlier search is selected or sent (JD-164
/// AMD01-D-14). Opening a result keeps the search that found it, and a
/// filter keeps nothing (AMD01-D-08).
async fn earlier_searches_in_words_leave_the_results(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Cache plan", "The plan.\n")
        .await?;
    let s = &page.session;
    for words in ["redis", "cache"] {
        search_from_the_top_bar(page, words).await?;
    }
    page.goto("/admin/search").await?;
    s.click(&s.find("#s-q").await?).await?;
    // What the results are for, once a pending request had its time.
    let settled = "return new Promise((done) => setTimeout(() => done(new URLSearchParams(location.search).get('q')), 700));";
    s.press(ARROW_UP).await?;
    s.press(ARROW_UP).await?;
    expect_box(s, "Up twice in Words", "redis|").await?;
    let q = s.run(settled, &[]).await?;
    ensure(q.is_null(), || format!("the results changed to {q}"))?;
    // Leaving the box keeps the text and still asks for nothing.
    s.press(TAB).await?;
    let q = s.run(settled, &[]).await?;
    let text = s
        .run("return document.getElementById('s-q').value;", &[])
        .await?;
    ensure(q.is_null() && text == json!("redis"), || {
        format!("after leaving Words: {text}, results for {q}")
    })?;

    // Selected, its results show.
    search_box_with(s, "#s-q", "", 0).await?;
    s.press(ARROW_UP).await?;
    s.press(ARROW_RIGHT).await?;
    let results = |words: &str| {
        format!(
            "return new URLSearchParams(location.search).get('q') === '{words}' && !document.querySelector('#results.htmx-request');"
        )
    };
    s.wait_for("the results for cache", &results("cache"), WAIT)
        .await?;
    expect_box(s, "the right arrow in Words", "cache|").await?;

    // Cleared and Up at once: the request then due is for the empty box.
    s.press_with(CONTROL, "a").await?;
    s.press(BACKSPACE).await?;
    s.press(ARROW_UP).await?;
    s.press(ARROW_UP).await?;
    expect_box(s, "cleared, then Up twice", "redis|").await?;
    let q = s.run(settled, &[]).await?;
    ensure(q.is_null() || q == json!(""), || {
        format!("a search only shown gave the results for {q}")
    })?;
    // Sent, its results show.
    s.press(ENTER).await?;
    s.wait_for("the results for redis", &results("redis"), WAIT)
        .await?;
    expect_kept(s, "after Enter in Words", &json!(["redis", "cache"])).await?;

    // Words typed are kept once a result is opened, not while typing, nor
    // when a filter sends the form.
    s.press_with(CONTROL, "a").await?;
    type_keys(s, "plan").await?;
    s.wait_for("the results for plan", &results("plan"), WAIT)
        .await?;
    s.run(
        "document.getElementById('search-filters').dispatchEvent(new CustomEvent('filters:changed', { bubbles: true }));",
        &[],
    )
    .await?;
    expect_kept(s, "while typing", &json!(["redis", "cache"])).await?;
    // The form was sent again: its results take the place of the old.
    s.run(settled, &[]).await?;
    s.wait_for(
        "the document found",
        &format!("return document.querySelector('#results .hit-link')?.getAttribute('href') === '/admin/documents/{id}';"),
        WAIT,
    )
    .await?;
    s.click(&s.find("#results .hit-link").await?).await?;
    s.wait_across_pages(
        "the document opened from the results",
        &format!("return location.pathname === '/admin/documents/{id}' && document.readyState === 'complete';"),
        WAIT,
    )
    .await?;
    expect_kept(
        s,
        "after opening a result",
        &json!(["plan", "redis", "cache"]),
    )
    .await
}

/// What is kept: at most 50, each once, none over 1,000 characters, the
/// newest first, a suggestion opened included; a list this page did not
/// write counts as empty, and a browser that keeps nothing still searches
/// (JD-164 AMD01-D-08, AMD01-REQ-03).
async fn the_last_fifty_searches_are_kept(page: &Page) -> TestResult<()> {
    let id = page
        .server
        .new_document("Cache plan", "The plan.\n")
        .await?;
    let s = &page.session;
    let keep = "localStorage.setItem(document.getElementById('global-search').dataset.searches, arguments[0]);";
    page.goto("/admin/").await?;
    let fifty: Vec<String> = (1..=50).map(|n| format!("search {n}")).collect();
    s.run(keep, &[json!(serde_json::to_string(&fifty)?)])
        .await?;
    search_from_the_top_bar(page, "one more").await?;
    let mut wanted = vec!["one more".to_owned()];
    wanted.extend_from_slice(&fifty[..49]);
    expect_kept(s, "the 51st", &json!(wanted)).await?;
    // Kept already, it moves to the front.
    search_from_the_top_bar(page, "search 7").await?;
    wanted.retain(|words| words != "search 7");
    wanted.insert(0, "search 7".to_owned());
    expect_kept(s, "one again", &json!(wanted)).await?;

    // Another tab wrote one meanwhile: it stays.
    page.goto("/admin/").await?;
    s.run(keep, &[json!("[\"from another tab\"]")]).await?;
    s.type_into(&s.find("#global-search").await?, "cache")
        .await?;
    s.wait_for(
        "the suggestion",
        &format!("return !document.getElementById('suggest-list').hidden && !!document.querySelector('#suggest-list [data-id=\"{id}\"]');"),
        WAIT,
    )
    .await?;
    s.press(ARROW_DOWN).await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the suggested document",
        &format!("return location.pathname === '/admin/documents/{id}' && document.readyState === 'complete';"),
        WAIT,
    )
    .await?;
    expect_kept(
        s,
        "after a suggestion",
        &json!(["cache", "from another tab"]),
    )
    .await?;

    // Over 1,000 characters: the server refuses it, and it is not kept.
    page.goto("/admin/").await?;
    s.run(keep, &[json!("[\"cache\"]")]).await?;
    search_box_with(s, "#global-search", &"x".repeat(1001), 1001).await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the reply to a search too long",
        "return location.pathname === '/admin/search' && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    page.goto("/admin/").await?;
    expect_kept(s, "one too long", &json!(["cache"])).await?;

    // Not a list of texts: as none.
    for other in ["{\"a\": 1}", "[\"cache\", 2]", "null", "not JSON"] {
        page.goto("/admin/").await?;
        s.run(keep, &[json!(other)]).await?;
        s.click(&s.find("#global-search").await?).await?;
        s.press(ARROW_UP).await?;
        expect_box(s, &format!("Up over {other}"), "|").await?;
    }
    search_from_the_top_bar(page, "plan").await?;
    expect_kept(s, "after a list that was none", &json!(["plan"])).await?;

    // Storage refused: nothing is recalled, and Enter still searches.
    page.goto("/admin/").await?;
    s.run(
        "const refuse = () => { throw new DOMException('refused', 'SecurityError'); };
         Storage.prototype.getItem = refuse; Storage.prototype.setItem = refuse;",
        &[],
    )
    .await?;
    s.click(&s.find("#global-search").await?).await?;
    s.press(ARROW_UP).await?;
    expect_box(s, "Up with storage refused", "|").await?;
    type_keys(s, "cache").await?;
    s.press(ENTER).await?;
    on_the_search_page(s, "cache").await?;
    expect_kept(s, "with storage refused", &json!(["plan"])).await
}

/// One person's searches, under one project set, show for nobody else and
/// under no other set, and signing out removes them all (JD-164
/// AMD01-D-09, D-10). An admin token and a user of the same name are not
/// one person (AMD02-D-09).
async fn earlier_searches_are_one_persons_until_signing_out(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let up_is_empty = async |what: &str| -> TestResult<()> {
        page.goto("/admin/").await?;
        s.click(&s.find("#global-search").await?).await?;
        s.press(ARROW_UP).await?;
        expect_box(s, what, "|").await
    };
    search_from_the_top_bar(page, "by the token").await?;
    // Signed out without the page noticing, as when a session ends by
    // itself: the list stays, for that token alone. The token's name is
    // `browser`; a list under the name alone is nobody's.
    s.run(
        "localStorage.setItem('joedocs-searches:v1:browser:all', '[\"by either\"]');",
        &[],
    )
    .await?;
    sign_in_as(page, "browser").await?;
    up_is_empty("a user of the token's name").await?;
    search_from_the_top_bar(page, "by the user").await?;
    expect_kept(s, "the user's own", &json!(["by the user"])).await?;
    s.run(
        "window.joedocsSet = '';
         const csrf = document.querySelector('input[name=csrf]').value;
         const post = (path, fields) => fetch(path, { method: 'POST', redirect: 'manual', body: new URLSearchParams({ csrf, ...fields }) });
         (async () => {
           await post('/admin/account/sets', { name: 'Nothing' });
           const account = await (await fetch('/admin/account')).text();
           const set = account.match(/action=\"\\/admin\\/account\\/sets\\/(s[0-9a-f]+)\"/)[1];
           await post('/admin/account/project-set', { set, back: '/admin/' });
           window.joedocsSet = set;
         })();",
        &[],
    )
    .await?;
    s.wait_for("the other set", "return window.joedocsSet !== '';", WAIT)
        .await?;
    up_is_empty("another project set").await?;
    search_from_the_top_bar(page, "in the set").await?;
    expect_kept(s, "under the set", &json!(["in the set"])).await?;
    let keys =
        "return Object.keys(localStorage).filter((k) => k.startsWith('joedocs-searches:')).length;";
    let lists = s.run(keys, &[]).await?;
    ensure(lists == json!(4), || {
        format!("{lists} lists before signing out")
    })?;
    s.run(
        "localStorage.setItem('joedocs-theme', 'dark'); document.querySelector('form[action=\"/admin/logout\"]').requestSubmit();",
        &[],
    )
    .await?;
    s.wait_across_pages(
        "the sign-in page",
        "return location.pathname === '/admin/login' && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    let lists = s.run(keys, &[]).await?;
    let theme = s
        .run("return localStorage.getItem('joedocs-theme');", &[])
        .await?;
    ensure(lists == json!(0) && theme == json!("dark"), || {
        format!("{lists} lists after signing out, the theme {theme}")
    })
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_arrow_keys_recall_earlier_searches() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "searches-recalled",
        the_arrow_keys_recall_earlier_searches,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_arrow_keys_recall_earlier_searches() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "searches-recalled",
        the_arrow_keys_recall_earlier_searches,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_earlier_searches_in_words_leave_the_results() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "searches-in-words",
        earlier_searches_in_words_leave_the_results,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_earlier_searches_in_words_leave_the_results() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "searches-in-words",
        earlier_searches_in_words_leave_the_results,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_last_fifty_searches_are_kept() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "searches-kept",
        the_last_fifty_searches_are_kept,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_last_fifty_searches_are_kept() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "searches-kept",
        the_last_fifty_searches_are_kept,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_earlier_searches_are_one_persons_until_signing_out() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "searches-whose",
        earlier_searches_are_one_persons_until_signing_out,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_earlier_searches_are_one_persons_until_signing_out() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "searches-whose",
        earlier_searches_are_one_persons_until_signing_out,
    )
    .await
}

// --- JD-168 STEP-03: the Search page's filters -------------------------------

/// The Search page's filters and results as the page shows them.
const SEARCH_FILTERS: &str = r#"
const badge = document.querySelector('[data-filter-count]');
const lit = (name) => [...document.querySelectorAll(`#search-filters input[name="${name}"]:checked`)].map((i) => i.value);
return {
  lit: [lit('project'), lit('type'), lit('status')],
  matter: [document.getElementById('s-filter-1').value, document.getElementById('s-filters').value],
  chips: [...document.querySelectorAll('[data-filter-chips] .fchip-text')].map((c) => c.textContent),
  count: badge.hidden ? '' : badge.textContent,
  address: decodeURIComponent(location.search),
  hits: [...document.querySelectorAll('#results .hit-head code')].map((c) => c.textContent).sort(),
  alert: document.querySelector('#results [role="alert"]')?.textContent ?? '',
};
"#;

/// Waits until the Search page shows `wanted`, also while it loads.
async fn search_shows(s: &Session, what: &str, wanted: &Value) -> TestResult<()> {
    let started = Instant::now();
    loop {
        let shown = s.run(SEARCH_FILTERS, &[]).await;
        if shown.as_ref().is_ok_and(|shown| shown == wanted) {
            return Ok(());
        }
        if started.elapsed() > WAIT {
            return Err(format!("{what}: the page shows {shown:?}, not {wanted}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Six documents in three projects, each named by its project, type and
/// status, with `x_area` and, for three, `x_rank`.
async fn documents_to_filter(page: &Page) -> TestResult<()> {
    let dir = page.server.dir.path();
    for (name, key, title) in [("site", "SITE", "Site"), ("tools", "TOOL", "Tools")] {
        cli(
            dir,
            &["project", "add", name, "--key", key, "--title", title],
        )?;
        cli(dir, &["key", "grant", "browser", &format!("{name}:write")])?;
    }
    for (project, doc_type, status, front_matter) in [
        (
            "demo",
            "notes",
            "draft",
            json!({"x_area": "cache", "x_rank": 3}),
        ),
        (
            "demo",
            "specs",
            "review",
            json!({"x_area": "cache", "x_rank": 1}),
        ),
        (
            "demo",
            "home",
            "draft",
            json!({"x_area": "cache", "x_rank": 3}),
        ),
        ("demo", "notes", "done", json!({"x_area": "cache"})),
        ("site", "specs", "draft", json!({"x_area": "search"})),
        ("tools", "notes", "draft", json!({"x_area": "cache"})),
    ] {
        page.server
            .mcp(
                "new_document",
                json!({
                    "project": project, "type": doc_type, "status": status,
                    "title": format!("{project} {doc_type} {status}"),
                    "content": "Text.\n", "front_matter": front_matter,
                }),
            )
            .await?;
    }
    Ok(())
}

/// The filter typed as JSON.
const JSON_FILTER: &str = r#"{"x_rank": {"gte": 2}}"#;

/// Chooses two projects, two types and two statuses and types both front
/// matter filters, checking the page after each; returns what it shows and
/// its chips.
async fn narrow_the_search(s: &Session, nothing: &Value) -> TestResult<(Value, Vec<&'static str>)> {
    // Two projects in the picker.
    s.click(
        &s.find("[data-filter-group=\"project\"] [data-picker-open]")
            .await?,
    )
    .await?;
    for name in ["demo", "site"] {
        s.click(&s.find(&format!("label[for=\"sf-project-{name}\"]")).await?)
            .await?;
    }
    s.press(ESCAPE).await?;
    let mut shown = nothing.clone();
    shown["lit"][0] = json!(["demo", "site"]);
    let mut chips = vec!["Projects:Demo, Site"];
    shown["chips"] = json!(chips);
    shown["count"] = json!("1");
    shown["address"] = json!("?project=demo,site&start=1");
    shown["hits"] = json!(["DEMO-1", "DEMO-2", "DEMO-3", "DEMO-4", "SITE-1"]);
    search_shows(s, "two projects", &shown).await?;

    // Two types, then two statuses, by their pills.
    for (at, group, values, chip, address, hits) in [
        (
            1,
            "type",
            ["specs", "notes"],
            "Types:specs, notes",
            "?project=demo,site&type=specs,notes&start=1",
            json!(["DEMO-1", "DEMO-2", "DEMO-4", "SITE-1"]),
        ),
        (
            2,
            "status",
            ["draft", "review"],
            "Statuses:draft, review",
            "?project=demo,site&type=specs,notes&status=draft,review&start=1",
            json!(["DEMO-1", "DEMO-2", "SITE-1"]),
        ),
    ] {
        for value in values {
            s.click(
                &s.find(&format!("label[for=\"sf-{group}-{value}\"]"))
                    .await?,
            )
            .await?;
        }
        shown["lit"][at] = json!(values);
        chips.push(chip);
        shown["chips"] = json!(chips);
        shown["count"] = json!((at + 1).to_string());
        shown["address"] = json!(address);
        shown["hits"] = hits;
        search_shows(s, &format!("two values of {group}"), &shown).await?;
    }

    // The front matter filters, as typed.
    for (at, field, text, chip, more, hits) in [
        (
            0,
            "#s-filter-1",
            "x_area=cache",
            "Front matter:x_area=cache",
            "&filter=x_area=cache",
            json!(["DEMO-1", "DEMO-2"]),
        ),
        (
            1,
            "#s-filters",
            JSON_FILTER,
            r#"JSON:{"x_rank": {"gte": 2}}"#,
            r#"&filter=x_area=cache&filters={"x_rank": {"gte": 2}}"#,
            json!(["DEMO-1"]),
        ),
    ] {
        s.type_into(&s.find(field).await?, text).await?;
        // Typing leaves the chips to the field's change, on leaving it.
        s.press(TAB).await?;
        shown["matter"][at] = json!(text);
        chips.push(chip);
        shown["chips"] = json!(chips);
        shown["count"] = json!((4 + at).to_string());
        shown["address"] = json!(format!(
            "?project=demo,site&type=specs,notes&status=draft,review{more}&start=1"
        ));
        shown["hits"] = hits;
        search_shows(s, &format!("{text} in {field}"), &shown).await?;
    }

    Ok((shown, chips))
}

/// Each filter of the Search page narrows the results at once, with its
/// chip, the count and the address in the comma form; a chip's × and Clear
/// all take them away; Back, Forward and a reload bring filters and
/// results back (JD-168 REQ-08).
async fn the_search_filters_narrow_and_come_back(page: &Page) -> TestResult<()> {
    documents_to_filter(page).await?;
    let s = &page.session;
    page.goto("/admin/search").await?;
    let nothing = json!({
        "lit": [[], [], []], "matter": ["", ""], "chips": [], "count": "",
        "address": "", "hits": [], "alert": "",
    });
    search_shows(s, "the page as opened", &nothing).await?;
    let (mut shown, mut chips) = narrow_the_search(s, &nothing).await?;

    // One away by its chip, whose place the next one takes with the focus.
    s.click(
        &s.find("[data-filter-chips] button[aria-label=\"Remove the types filter\"]")
            .await?,
    )
    .await?;
    shown["lit"][1] = json!([]);
    chips.remove(1);
    shown["chips"] = json!(chips);
    shown["count"] = json!("4");
    shown["address"] = json!(format!(
        "?project=demo,site&status=draft,review&filter=x_area=cache&filters={JSON_FILTER}&start=1"
    ));
    shown["hits"] = json!(["DEMO-1", "DEMO-3"]);
    search_shows(s, "the types' chip removed", &shown).await?;
    let focus = s
        .run(
            "return document.activeElement.getAttribute('aria-label');",
            &[],
        )
        .await?;
    ensure(focus == json!("Remove the statuses filter"), || {
        format!("after a chip went, the focus is on {focus}")
    })?;

    // All away.
    s.click(&s.find("[data-filter-clear]").await?).await?;
    let mut cleared = nothing.clone();
    cleared["address"] = json!("?start=1");
    search_shows(s, "Clear all", &cleared).await?;

    // Back, forward, back and a reload.
    for (what, script, wanted) in [
        ("Back", "history.back();", &shown),
        ("Forward", "history.forward();", &cleared),
        ("Back again", "history.back();", &shown),
        ("a reload", "location.reload();", &shown),
    ] {
        s.run(script, &[]).await?;
        search_shows(s, what, wanted).await?;
    }

    back_sets_up_the_documents_filters(page).await
}

/// Back sets the filters up on the other filter pages too: the chips are
/// drawn and the picker opens.
async fn back_sets_up_the_documents_filters(page: &Page) -> TestResult<()> {
    let s = &page.session;
    page.goto("/admin/documents?type=notes").await?;
    let chip_is = |text: &str| {
        format!(
            "return document.querySelector('[data-filter-chips] .fchip-text')?.textContent === '{text}';"
        )
    };
    s.click(
        &s.find("label:has(input[name=\"type\"][value=\"specs\"])")
            .await?,
    )
    .await?;
    s.wait_for(
        "Documents of two types",
        &chip_is("Types:specs, notes"),
        WAIT,
    )
    .await?;
    s.wait_for(
        "the address of two types",
        "return location.search.includes('type=specs,notes');",
        WAIT,
    )
    .await?;
    s.run("history.back();", &[]).await?;
    s.wait_across_pages("Documents of one type", &chip_is("Types:notes"), WAIT)
        .await?;
    s.click(
        &s.find("[data-filter-group=\"project\"] [data-picker-open]")
            .await?,
    )
    .await?;
    s.wait_for(
        "the picker to open",
        "return document.querySelector('[data-filter-group=\"project\"] [data-picker-pop]').matches(':popover-open');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_search_filters_narrow_and_come_back() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "search-filters",
        the_search_filters_narrow_and_come_back,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_search_filters_narrow_and_come_back() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "search-filters",
        the_search_filters_narrow_and_come_back,
    )
    .await
}

// --- JD-168 STEP-04: filters typed in Words ----------------------------------

/// A filter typed in Words is a hint until its value is whole, never an
/// alert; then the page says what the text narrowed, beside its own
/// filters, and why the two together find nothing. The address of an
/// unknown value is refused (JD-168 D-16).
async fn a_filter_typed_in_words_is_a_hint_until_whole(page: &Page) -> TestResult<()> {
    documents_to_filter(page).await?;
    let s = &page.session;
    page.goto("/admin/search").await?;
    s.run(
        "window.joedocsAlerts = [];
         new MutationObserver(() => {
           const alert = document.querySelector('#results [role=\"alert\"]');
           if (alert) { window.joedocsAlerts.push(alert.textContent); }
         }).observe(document.getElementById('results'), { childList: true, subtree: true });",
        &[],
    )
    .await?;
    let shows = |hits: &str, first: &str| {
        format!(
            "return [...document.querySelectorAll('#results .hit-head code')].map((c) => c.textContent).sort().join() === '{hits}'
               && document.querySelector('#results > p')?.textContent === '{first}';"
        )
    };
    s.click(&s.find("#s-q").await?).await?;
    type_keys(s, "type:").await?;
    s.wait_for(
        "the types to choose from",
        "return document.querySelector('#results .filter-values')?.textContent.startsWith('Types: home, plans, ');",
        WAIT,
    )
    .await?;
    type_keys(s, "spe").await?;
    let hint = "No type \"spe\"; did you mean specs? Types: home, plans, ideas, issues, reviews, \
                research, specs, notes, briefs. To search for the words, put \"type:spe\" in quotes";
    s.wait_for("the hint", &shows("", hint), WAIT).await?;
    let said = format!("return document.getElementById('live-region').textContent === '{hint}';");
    s.wait_for("the hint to be announced", &said, WAIT).await?;
    type_keys(s, "cs text").await?;
    let line = "From your text: type specs";
    s.wait_for("the specs", &shows("DEMO-2,SITE-1", line), WAIT)
        .await?;

    // With a pill, what both allow; the controls show only their own.
    s.click(&s.find("label[for=\"sf-status-draft\"]").await?)
        .await?;
    s.wait_for("the draft specs", &shows("SITE-1", line), WAIT)
        .await?;
    s.click(&s.find("label[for=\"sf-type-home\"]").await?)
        .await?;
    s.wait_for(
        "the reason nothing is found",
        "return document.querySelector('#results .empty')?.textContent === 'Your text asks for specs and the Types filter for home.';",
        WAIT,
    )
    .await?;
    let chips = s
        .run(
            "return [...document.querySelectorAll('[data-filter-chips] .fchip-text')].map((c) => c.textContent);",
            &[],
        )
        .await?;
    ensure(chips == json!(["Types:home", "Statuses:draft"]), || {
        format!("the chips are {chips}")
    })?;
    let alerts = s.run("return window.joedocsAlerts;", &[]).await?;
    ensure(alerts == json!([]), || format!("alerts: {alerts}"))?;

    page.goto("/admin/search?q=type:spe").await?;
    let refused = s
        .run(
            "return document.querySelector('#results [role=\"alert\"]')?.textContent ?? '';",
            &[],
        )
        .await?;
    ensure(
        refused
            .as_str()
            .is_some_and(|text| text.contains("no type \"spe\"; did you mean specs?")),
        || format!("the address of an unknown type shows {refused}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_filter_typed_in_words_is_a_hint_until_whole() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "filter-in-words",
        a_filter_typed_in_words_is_a_hint_until_whole,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_filter_typed_in_words_is_a_hint_until_whole() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "filter-in-words",
        a_filter_typed_in_words_is_a_hint_until_whole,
    )
    .await
}

// --- JD-168 STEP-05: filters in the top bar's suggestions --------------------

/// A filter typed in the top bar lists the newest documents, then keeps the
/// suggestions to it, and Down and Enter open the one found; while its
/// value is unfinished the list and the live region never say that nothing
/// matches (JD-168 D-17).
async fn a_filter_typed_in_the_top_bar_keeps_the_suggestions_to_it(page: &Page) -> TestResult<()> {
    documents_to_filter(page).await?;
    let s = &page.session;
    let shows = |query: &str, label: &str, rows: &str| {
        format!(
            "const l = document.getElementById('suggest-list');
             const last = l?.querySelector('[data-id=search]');
             return !!l && !l.hidden && last?.textContent.endsWith('‘{query}’')
               && [...l.querySelectorAll('.suggest-label')].map((g) => g.textContent).join() === '{label}'
               && [...l.querySelectorAll('[role=option]')].map((r) => r.dataset.id).join() === '{rows}';"
        )
    };
    page.goto("/admin/").await?;
    s.click(&s.find("#global-search").await?).await?;
    type_keys(s, "type:spe").await?;
    let unfinished = shows("type:spe", "", "search");
    s.wait_for("only the last row", &unfinished, WAIT).await?;
    let said = s
        .run(
            "return [document.getElementById('suggest-list').textContent.trim(), document.getElementById('live-region').textContent];",
            &[],
        )
        .await?;
    ensure(said == json!(["Search for ‘type:spe’", ""]), || {
        format!("an unfinished filter shows and says {said}")
    })?;
    type_keys(s, "cs").await?;
    let newest = shows("type:specs", "Newest", "SITE-1,DEMO-2,search");
    s.wait_for("the newest specs", &newest, WAIT).await?;
    type_keys(s, " demo").await?;
    let titled = shows("type:specs demo", "Titles", "DEMO-2,search");
    s.wait_for("the specs of that title", &titled, WAIT).await?;
    s.press(ARROW_DOWN).await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "Down and Enter to open the document",
        "return location.pathname === '/admin/documents/DEMO-2' && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_filter_typed_in_the_top_bar_keeps_the_suggestions_to_it() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "filter-in-top-bar",
        a_filter_typed_in_the_top_bar_keeps_the_suggestions_to_it,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_filter_typed_in_the_top_bar_keeps_the_suggestions_to_it() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "filter-in-top-bar",
        a_filter_typed_in_the_top_bar_keeps_the_suggestions_to_it,
    )
    .await
}
