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
use webdriver::{ARROW_DOWN, Browser, Driver, ENTER, ESCAPE, SPACE, Session};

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
    let created = cli(page.server.dir.path(), &["user", "create", "alice"])?;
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
    s.type_into(&s.find("#user").await?, "alice").await?;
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
    Ok(())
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
                    "content": "# Rollout\n", "status": "approved" }),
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
