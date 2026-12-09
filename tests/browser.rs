//! Tests of the web interface's page scripts in real browsers: headless
//! Chrome (or Chromium) through chromedriver and headless Firefox through
//! geckodriver, driven with `WebDriver` commands (`common/webdriver.rs`).
//!
//! Each test starts `joedocs serve` on a temporary store, writes documents
//! over MCP, signs the browser in, and checks what the scripts do. They
//! are ignored by `just test` and `just ci`; `just test-browser` runs them,
//! and CI's `browser` job runs that. A failing test keeps a screenshot in
//! `target/browser-screenshots/`.

#[expect(dead_code, reason = "these tests use only the MCP client helpers")]
mod common;
// Only this crate uses the WebDriver client, so it is not in common/mod.rs.
#[path = "common/webdriver.rs"]
mod webdriver;

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tempfile::TempDir;

use common::TestResult;
use webdriver::{ARROW_DOWN, Browser, Driver, ENTER, SPACE, Session};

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

/// A signed-in browser on a fresh server. Fields drop in order: the
/// session (and its browser), the driver, then the server.
struct Page {
    session: Session,
    _driver: Driver,
    server: Server,
}

impl Page {
    async fn open(browser: Browser, env: &[(&str, &str)]) -> TestResult<Self> {
        let server = Server::start(env).await?;
        let driver = Driver::start(browser).await?;
        let session = driver.session().await?;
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
        s.click(&s.find(".token-sign-in summary").await?).await?;
        s.type_into(&s.find("#token").await?, &self.server.admin_token)
            .await?;
        s.type_into(&s.find("#code").await?, &self.server.code()?)
            .await?;
        s.click(&s.find(".token-sign-in button[type=submit]").await?)
            .await?;
        s.wait_for(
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
    let page = Page::open(browser, env)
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

// --- JD-120: the last status chip returns the open statuses ------------------

/// Thirteen statuses, as `a_long_status_list_is_a_picker` in `tests/web.rs`:
/// more than twelve, so the Board's status filter is a picker with chips.
const THIRTEEN_STATUSES: &str = r#"["draft", "review", "approved", "rejected", "superseded", "done", "parked", "extra-1", "extra-2", "extra-3", "extra-4", "extra-5", "extra-6"]"#;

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
/// the open statuses and says so (JD-120: the chip's remove button skipped
/// the back-to-default rule, leaving no status chosen).
async fn the_last_status_chip_returns_the_open_statuses(page: &Page) -> TestResult<()> {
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
        || format!("the Board did not start at the open statuses in a picker: {start}"),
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
            "the announcement that the statuses are back to open",
            "return window.joedocsSaid.some((text) => text.includes('Statuses: back to open'));",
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
        || format!("after the last chip the status filter is {end}, not the open statuses {start}"),
    )
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_last_status_chip_returns_the_open_statuses() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "last-status-chip",
        &[("JOEDOCS__DOCUMENTS__STATUSES", THIRTEEN_STATUSES)],
        the_last_status_chip_returns_the_open_statuses,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_last_status_chip_returns_the_open_statuses() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "last-status-chip",
        &[("JOEDOCS__DOCUMENTS__STATUSES", THIRTEEN_STATUSES)],
        the_last_status_chip_returns_the_open_statuses,
    )
    .await
}
