//! A small `WebDriver` client for `tests/browser.rs`: it starts chromedriver
//! or geckodriver, opens one headless browser session, and sends the
//! commands the tests need over plain HTTP with `reqwest` and `serde_json`.
//! The Board showcase (`examples/board_drive_showcase.rs`) includes it too,
//! by `#[path]`, for a visible window ([`Driver::visible_session`]); the
//! tests' sessions stay headless.
//!
//! The drivers are found through `CHROMEWEBDRIVER` and `GECKOWEBDRIVER`
//! (directories holding them, as the GitHub runner images set), then on
//! `PATH`. Each driver finds its own browser: Chrome or Chromium for
//! chromedriver, Firefox for geckodriver.
//!
//! Helpers return `Result`, because only `#[test]` functions may unwrap.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::{Value, json};

/// What the client's calls return: the tests' `TestResult`, and usable
/// from the showcase, which has no `common` module.
pub type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The key `WebDriver` names an element reference with.
const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";

/// How long a driver may take to say which port it listens on.
const DRIVER_START: Duration = Duration::from_secs(30);

/// The Enter key, for [`Session::press`].
pub const ENTER: &str = "\u{e007}";
/// The Space key, for [`Session::press`].
pub const SPACE: &str = " ";
/// The down arrow key, for [`Session::press`].
pub const ARROW_DOWN: &str = "\u{e015}";
/// The up arrow key, for [`Session::press`].
pub const ARROW_UP: &str = "\u{e013}";
/// The Escape key, for [`Session::press`].
pub const ESCAPE: &str = "\u{e00c}";
/// The Shift key, for [`Session::press_with`].
pub const SHIFT: &str = "\u{e008}";
/// The Control key, for [`Session::press_with`].
pub const CONTROL: &str = "\u{e009}";
/// The left arrow key, for [`Session::press`].
pub const ARROW_LEFT: &str = "\u{e012}";
/// The right arrow key, for [`Session::press`].
pub const ARROW_RIGHT: &str = "\u{e014}";
/// The End key, for [`Session::press_with`].
pub const END: &str = "\u{e010}";

/// A browser the tests drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    /// Chrome or Chromium, through chromedriver.
    Chrome,
    /// Firefox, through geckodriver.
    Firefox,
}

impl std::fmt::Display for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Browser {
    /// The browser's name in file names and messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Firefox => "firefox",
        }
    }

    /// The driver's program name and the variable naming its directory.
    fn driver(self) -> (&'static str, &'static str) {
        match self {
            Self::Chrome => ("chromedriver", "CHROMEWEBDRIVER"),
            Self::Firefox => ("geckodriver", "GECKOWEBDRIVER"),
        }
    }

    /// The driver to run: the one in the variable's directory, or the
    /// program name, found on `PATH`.
    fn driver_program(self) -> PathBuf {
        let (program, variable) = self.driver();
        if let Ok(dir) = std::env::var(variable) {
            let path = Path::new(&dir).join(program);
            if path.is_file() {
                return path;
            }
        }
        PathBuf::from(program)
    }

    /// The driver's arguments: any free port, which it then prints.
    fn driver_args(self) -> &'static [&'static str] {
        match self {
            Self::Chrome => &["--port=0"],
            Self::Firefox => &["--port", "0"],
        }
    }

    /// The new-session capabilities: headless, with a fixed window size so
    /// the layout is the same on every machine.
    fn capabilities(self) -> Value {
        match self {
            // No sandbox: the pages are the test's own, and the sandbox
            // needs kernel features some CI runners lack.
            Self::Chrome => json!({
                "browserName": "chrome",
                "goog:chromeOptions": {
                    "args": [
                        "--headless=new",
                        "--no-sandbox",
                        "--disable-dev-shm-usage",
                        "--window-size=1280,1000",
                    ],
                },
            }),
            // A wheel turn goes through Firefox's own scrolling, as a real
            // one does: without the preference WebDriver's events skip it,
            // and scroll past `overscroll-behavior: contain`.
            Self::Firefox => json!({
                "browserName": "firefox",
                "moz:firefoxOptions": {
                    "args": ["-headless", "-width=1280", "-height=1000"],
                    "prefs": { "remote.events.async.wheel.enabled": true },
                },
            }),
        }
    }

    /// The new-session capabilities of a visible window, `width` x `height`
    /// to start with, for the showcase's recording: no automation bar
    /// (Chrome), and no offer to save the password it signs in with.
    fn visible_capabilities(self, width: u32, height: u32) -> Value {
        match self {
            Self::Chrome => json!({
                "browserName": "chrome",
                "goog:chromeOptions": {
                    "args": [
                        format!("--window-size={width},{height}"),
                        "--no-first-run",
                        "--no-default-browser-check",
                    ],
                    "excludeSwitches": ["enable-automation"],
                    "prefs": {
                        "credentials_enable_service": false,
                        "profile.password_manager_enabled": false,
                    },
                },
            }),
            Self::Firefox => json!({
                "browserName": "firefox",
                "moz:firefoxOptions": {
                    "args": [format!("-width={width}"), format!("-height={height}")],
                    "prefs": { "signon.rememberSignons": false },
                },
            }),
        }
    }
}

/// The port in a driver's start-up line, if it is that line.
fn port_in(line: &str) -> Option<u16> {
    // chromedriver: "ChromeDriver was started successfully on port 41234."
    // geckodriver: "... INFO Listening on 127.0.0.1:41234"
    let rest = if let Some((_, rest)) = line.split_once("started successfully on port ") {
        rest
    } else {
        line.split_once("Listening on ")?.1.rsplit(':').next()?
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// An HTTP client for the driver and the server: no proxy, no redirects
/// followed, and a time limit on every request.
pub fn http() -> TestResult<reqwest::Client> {
    // reqwest is built with rustls but no crypto provider (the binary
    // installs aws-lc-rs the same way, in src/client.rs).
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()?)
}

/// The longest path a browser makes in its driver's folder: the socket
/// Chrome keeps for its profile.
const BROWSER_SOCKET: &str = "/.org.chromium.Chromium.XXXXXX/SingletonSocket";

/// How long a socket's path may be: macOS allows 104 bytes with the end
/// mark, Linux 108.
const SOCKET_PATH: usize = 100;

/// What a driver's folder is called: this and six characters.
const FOLDER_PREFIX: &str = "jd";

/// Where the drivers' folders go: `temp`, or `/tmp` when a browser's socket
/// would get too long a path there, as in macOS's own temporary folder.
fn folder_base(temp: PathBuf) -> PathBuf {
    let own = "/".len() + FOLDER_PREFIX.len() + 6;
    if temp.as_os_str().len() + own + BROWSER_SOCKET.len() < SOCKET_PATH {
        temp
    } else {
        PathBuf::from("/tmp")
    }
}

/// The temporary folder of one driver and its browser, removed when
/// dropped. The browser can outlive its driver for a moment, still writing
/// there, so the removal is tried again until it holds.
struct Folder(PathBuf);

impl Folder {
    fn new() -> TestResult<Self> {
        let folder = tempfile::Builder::new()
            .prefix(FOLDER_PREFIX)
            .tempdir_in(folder_base(std::env::temp_dir()))?;
        Ok(Self(folder.keep()))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let started = Instant::now();
        while std::fs::remove_dir_all(&self.0).is_err() && self.0.exists() {
            if started.elapsed() > Duration::from_secs(10) {
                eprintln!("could not remove {}", self.0.display());
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What one start of a driver came to.
enum Launch {
    /// It reported its port; the folder is its own.
    Started(Child, u16, Folder),
    /// It exited first: what it printed, and how it exited.
    Exited(String),
    /// It reported no port within the time limit, and was stopped.
    TimedOut(String),
}

/// What a driver printed so far, kept by its reader threads.
#[derive(Clone, Default)]
struct Printed(std::sync::Arc<std::sync::Mutex<String>>);

impl Printed {
    fn push(&self, line: &str) {
        if let Ok(mut text) = self.0.lock() {
            text.push_str(line);
            text.push('\n');
        }
    }

    fn text(&self) -> String {
        self.0
            .lock()
            .map(|text| text.trim_end().to_owned())
            .unwrap_or_default()
    }
}

/// Starts the driver once and waits up to `limit` for its port. Threads
/// read its stdout and stderr to the end, so a chatty browser never fills
/// a pipe, keeping what they read for the error. The driver and its browser
/// write their temporary files to a folder of their own.
fn launch(browser: Browser, program: &Path, args: &[&str], limit: Duration) -> TestResult<Launch> {
    let (name, variable) = browser.driver();
    let folder = Folder::new()?;
    let mut child = Command::new(program)
        .args(args)
        .env("TMPDIR", &folder.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "could not start {}: {e}; install {name}, or set {variable} to its directory",
                program.display()
            )
        })?;
    let stdout = child.stdout.take().ok_or("no driver output")?;
    let stderr = child.stderr.take().ok_or("no driver error output")?;
    let (out, err) = (Printed::default(), Printed::default());
    let (tx, rx) = mpsc::channel();
    let out_reader = out.clone();
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            out_reader.push(&line);
            if let Some(port) = port_in(&line)
                && let Some(tx) = tx.take()
            {
                let _ = tx.send(port);
            }
        }
    });
    let err_reader = err.clone();
    let err_thread = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            err_reader.push(&line);
        }
    });
    let printed = |out: &Printed, err: &Printed| {
        format!("stdout: {:?}; stderr: {:?}", out.text(), err.text())
    };
    let deadline = Instant::now() + limit;
    let timed_out = |child: &mut Child, out: &Printed, err: &Printed| {
        let _ = child.kill();
        let _ = child.wait();
        Ok(Launch::TimedOut(format!(
            "{name} did not report its port within {limit:?}; {}",
            printed(out, err)
        )))
    };
    match rx.recv_timeout(limit) {
        Ok(port) => Ok(Launch::Started(child, port, folder)),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            // Its stdout closed without a port: it exited, is exiting, or
            // closed it and stays (JD-137 AMD01-REQ-08), so it is waited
            // for only until the deadline, then killed as a timeout.
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.to_string(),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(None) => return timed_out(&mut child, &out, &err),
                    Err(e) => break format!("unknown ({e})"),
                }
            };
            let started = Instant::now();
            while !err_thread.is_finished() && started.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(Launch::Exited(format!(
                "{name} exited before reporting its port ({status}); {}",
                printed(&out, &err)
            )))
        }
        Err(mpsc::RecvTimeoutError::Timeout) => timed_out(&mut child, &out, &err),
    }
}

/// A running driver, stopped when dropped; its folder goes after it.
pub struct Driver {
    browser: Browser,
    child: Child,
    port: u16,
    http: reqwest::Client,
    folder: Folder,
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Driver {
    /// Starts the driver for `browser` and waits until it is ready.
    pub async fn start(browser: Browser) -> TestResult<Self> {
        let program = browser.driver_program();
        Self::start_program(browser, &program, browser.driver_args(), DRIVER_START).await
    }

    /// Starts `program` with `args` as the driver for `browser`, waiting
    /// up to `limit` for its port. A driver that exits before reporting
    /// its port is started once more (JD-133); an error says what the
    /// driver printed, and tells an exit from a timeout.
    pub async fn start_program(
        browser: Browser,
        program: &Path,
        args: &[&str],
        limit: Duration,
    ) -> TestResult<Self> {
        let (child, port, folder) = match launch(browser, program, args, limit)? {
            Launch::Started(child, port, folder) => (child, port, folder),
            Launch::TimedOut(output) => return Err(output.into()),
            Launch::Exited(first) => match launch(browser, program, args, limit)? {
                Launch::Started(child, port, folder) => (child, port, folder),
                Launch::TimedOut(second) | Launch::Exited(second) => {
                    return Err(
                        format!("{second}\n(retried once; the first attempt: {first})").into(),
                    );
                }
            },
        };
        let driver = Self {
            browser,
            child,
            port,
            http: http()?,
            folder,
        };
        driver.wait_ready().await?;
        Ok(driver)
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// The folder the driver and its browser write their temporary files
    /// to: the driver's `TMPDIR`.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "a test looks there; the showcase does not")
    )]
    pub fn folder(&self) -> &Path {
        &self.folder.0
    }

    /// The driver's process ID: the browser it starts is its child.
    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "the showcase finds its window by it; the tests do not"
        )
    )]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Waits for the driver's `/status` to say it is ready.
    async fn wait_ready(&self) -> TestResult<()> {
        let started = Instant::now();
        loop {
            if let Ok(reply) = self.http.get(self.url("/status")).send().await
                && let Ok(bytes) = reply.bytes().await
                && let Ok(status) = serde_json::from_slice::<Value>(&bytes)
                && status["value"]["ready"] == json!(true)
            {
                return Ok(());
            }
            if started.elapsed() > DRIVER_START {
                return Err(format!("{} never became ready", self.browser.driver().0).into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Opens a headless browser session.
    pub async fn session(&self) -> TestResult<Session> {
        self.open(self.browser.capabilities()).await
    }

    /// Opens a headless browser session that prefers reduced motion:
    /// Chrome emulates it (`--force-prefers-reduced-motion`) and Firefox
    /// takes it from its `ui.prefersReducedMotion` preference.
    pub async fn reduced_motion_session(&self) -> TestResult<Session> {
        let mut capabilities = self.browser.capabilities();
        match self.browser {
            Browser::Chrome => {
                if let Some(args) = capabilities["goog:chromeOptions"]["args"].as_array_mut() {
                    args.push(json!("--force-prefers-reduced-motion"));
                }
            }
            Browser::Firefox => {
                capabilities["moz:firefoxOptions"]["prefs"]["ui.prefersReducedMotion"] = json!(1);
            }
        }
        self.open(capabilities).await
    }

    /// Opens a headless browser session whose commands never wait for a
    /// page to load, so a script can run in one that is still loading.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "a test needs it; the showcase does not")
    )]
    pub async fn unwaited_session(&self) -> TestResult<Session> {
        let mut capabilities = self.browser.capabilities();
        capabilities["pageLoadStrategy"] = json!("none");
        self.open(capabilities).await
    }

    /// Opens a browser session in a visible window, `width` x `height` to
    /// start with (the window manager may give it another size).
    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "the showcase opens visible windows; the tests do not"
        )
    )]
    pub async fn visible_session(&self, width: u32, height: u32) -> TestResult<Session> {
        self.open(self.browser.visible_capabilities(width, height))
            .await
    }

    async fn open(&self, capabilities: Value) -> TestResult<Session> {
        let body = json!({ "capabilities": { "alwaysMatch": capabilities } });
        let value = send(&self.http, Method::POST, &self.url("/session"), Some(&body)).await?;
        let id = value["sessionId"]
            .as_str()
            .ok_or_else(|| format!("no session id in {value}"))?
            .to_owned();
        Ok(Session {
            http: self.http.clone(),
            port: self.port,
            id,
        })
    }
}

/// Sends one `WebDriver` command and returns its `value`, or the driver's
/// error as an error.
async fn send(
    http: &reqwest::Client,
    method: Method,
    url: &str,
    body: Option<&Value>,
) -> TestResult<Value> {
    let mut request = http.request(method.clone(), url);
    if let Some(body) = body {
        request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(body)?);
    }
    let reply = request.send().await?;
    let status = reply.status();
    let bytes = reply.bytes().await?;
    let mut parsed: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("{method} {url}: {status}, not JSON ({e})"))?;
    let value = parsed["value"].take();
    if !status.is_success() || value.get("error").is_some_and(|e| !e.is_null()) {
        return Err(format!(
            "{method} {url}: {status} {}: {}",
            value["error"].as_str().unwrap_or("error"),
            value["message"].as_str().unwrap_or_default()
        )
        .into());
    }
    Ok(value)
}

/// An element in the page, as `WebDriver` refers to it.
pub struct Element(String);

/// One browser session, closed (with its browser) when dropped.
pub struct Session {
    http: reqwest::Client,
    port: u16,
    id: String,
}

impl Drop for Session {
    /// Ends the session even when a test panics: a plain blocking request,
    /// since an async one cannot run here.
    fn drop(&mut self) {
        let request = format!(
            "DELETE /session/{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            self.id, self.port
        );
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", self.port)) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
            if stream.write_all(request.as_bytes()).is_ok() {
                read_reply(&mut stream);
            }
        }
    }
}

/// Reads one HTTP reply to its end: to its `Content-Length`, since a
/// driver may keep the connection open (chromedriver does), or to the
/// connection's close, an error or the read time limit.
fn read_reply(stream: &mut TcpStream) {
    let mut reply = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(end) = reply.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&reply[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok());
            if length.is_some_and(|length| reply.len() >= end + 4 + length) {
                return;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => reply.extend_from_slice(&buf[..n]),
        }
    }
}

impl Session {
    async fn command(&self, method: Method, path: &str, body: Option<&Value>) -> TestResult<Value> {
        let url = format!("http://127.0.0.1:{}/session/{}{path}", self.port, self.id);
        send(&self.http, method, &url, body).await
    }

    /// Opens `url` and waits for it to load.
    pub async fn goto(&self, url: &str) -> TestResult<()> {
        self.command(Method::POST, "/url", Some(&json!({ "url": url })))
            .await?;
        Ok(())
    }

    /// Sets the window's outer size.
    pub async fn window_size(&self, width: u32, height: u32) -> TestResult<()> {
        let rect = json!({ "width": width, "height": height });
        self.command(Method::POST, "/window/rect", Some(&rect))
            .await?;
        Ok(())
    }

    /// The window's outer size, as `(width, height)`.
    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "the showcase sizes its window; the tests do not read it"
        )
    )]
    pub async fn window_rect(&self) -> TestResult<(u32, u32)> {
        let rect = self.command(Method::GET, "/window/rect", None).await?;
        let side = |key: &str| {
            rect[key]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| format!("no {key} in the window rect {rect}"))
        };
        Ok((side("width")?, side("height")?))
    }

    /// The first element matching the CSS selector `css`.
    pub async fn find(&self, css: &str) -> TestResult<Element> {
        let query = json!({ "using": "css selector", "value": css });
        let value = self
            .command(Method::POST, "/element", Some(&query))
            .await
            .map_err(|e| format!("{css}: {e}"))?;
        let id = value[ELEMENT]
            .as_str()
            .ok_or_else(|| format!("{css}: no element reference in {value}"))?;
        Ok(Element(id.to_owned()))
    }

    /// Clicks `element` as `WebDriver`'s element click does (scrolled into
    /// view, at its centre).
    pub async fn click(&self, element: &Element) -> TestResult<()> {
        self.command(
            Method::POST,
            &format!("/element/{}/click", element.0),
            Some(&json!({})),
        )
        .await?;
        Ok(())
    }

    /// Types `text` into `element`.
    pub async fn type_into(&self, element: &Element, text: &str) -> TestResult<()> {
        self.command(
            Method::POST,
            &format!("/element/{}/value", element.0),
            Some(&json!({ "text": text })),
        )
        .await?;
        Ok(())
    }

    /// Runs `script` (a function body; `arguments` holds `args`) in the
    /// page and returns what it returns.
    pub async fn run(&self, script: &str, args: &[Value]) -> TestResult<Value> {
        let body = json!({ "script": script, "args": args });
        self.command(Method::POST, "/execute/sync", Some(&body))
            .await
    }

    /// Runs `script` until it returns something truthy, and returns that,
    /// or fails after `limit` naming `what` it waited for.
    pub async fn wait_for(&self, what: &str, script: &str, limit: Duration) -> TestResult<Value> {
        let started = Instant::now();
        loop {
            let value = self.run(script, &[]).await?;
            if truthy(&value) {
                return Ok(value);
            }
            if started.elapsed() > limit {
                return Err(format!("waited {limit:?} for {what}").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// As [`Session::wait_for`], while the window may be moving to another
    /// page: a script that fails (the old page going, the new one not yet
    /// there) is run again, and the last failure is named after `limit`.
    pub async fn wait_across_pages(
        &self,
        what: &str,
        script: &str,
        limit: Duration,
    ) -> TestResult<Value> {
        let started = Instant::now();
        loop {
            let last = match self.run(script, &[]).await {
                Ok(value) if truthy(&value) => return Ok(value),
                Ok(value) => format!("it returned {value}"),
                Err(e) => e.to_string(),
            };
            if started.elapsed() > limit {
                return Err(format!("waited {limit:?} for {what}; {last}").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Sends one action sequence and releases every key and button after.
    async fn perform(&self, actions: Value) -> TestResult<()> {
        let body = json!({ "actions": [actions] });
        let result = self.command(Method::POST, "/actions", Some(&body)).await;
        self.command(Method::DELETE, "/actions", None).await?;
        result.map(|_| ())
    }

    /// Presses and releases `key` (a character, or [`ENTER`] and the like)
    /// on whatever has focus, through the keyboard input source.
    pub async fn press(&self, key: &str) -> TestResult<()> {
        self.perform(json!({
            "type": "key",
            "id": "keyboard",
            "actions": [
                { "type": "keyDown", "value": key },
                { "type": "keyUp", "value": key },
            ],
        }))
        .await
    }

    /// Presses `key` while `modifier` (such as [`CONTROL`]) is held, on
    /// whatever has focus.
    pub async fn press_with(&self, modifier: &str, key: &str) -> TestResult<()> {
        self.perform(json!({
            "type": "key",
            "id": "keyboard",
            "actions": [
                { "type": "keyDown", "value": modifier },
                { "type": "keyDown", "value": key },
                { "type": "keyUp", "value": key },
                { "type": "keyUp", "value": modifier },
            ],
        }))
        .await
    }

    /// Moves the mouse to the centre of `element`, as a hover.
    pub async fn hover(&self, element: &Element) -> TestResult<()> {
        self.perform(json!({
            "type": "pointer",
            "id": "mouse",
            "parameters": { "pointerType": "mouse" },
            "actions": [
                { "type": "pointerMove", "duration": 0, "x": 0, "y": 0,
                  "origin": { (ELEMENT): &element.0 } },
            ],
        }))
        .await
    }

    /// Moves the mouse to the centre of `element` and clicks its main
    /// button there, through the pointer input source.
    pub async fn pointer_click(&self, element: &Element) -> TestResult<()> {
        self.perform(json!({
            "type": "pointer",
            "id": "mouse",
            "parameters": { "pointerType": "mouse" },
            "actions": [
                { "type": "pointerMove", "duration": 0, "x": 0, "y": 0,
                  "origin": { (ELEMENT): &element.0 } },
                { "type": "pointerDown", "button": 0 },
                { "type": "pointerUp", "button": 0 },
            ],
        }))
        .await
    }

    /// Presses the mouse at (`x`, `y`) from the centre of `element`, moves
    /// it `dy` pixels down in steps, and lets go: a drag, such as a text
    /// area's resize grip.
    pub async fn drag_down(&self, element: &Element, x: i64, y: i64, dy: i64) -> TestResult<()> {
        let mut actions = vec![
            json!({ "type": "pointerMove", "duration": 0, "x": x, "y": y,
                    "origin": { (ELEMENT): &element.0 } }),
            json!({ "type": "pointerDown", "button": 0 }),
        ];
        for _ in 0..4 {
            actions.push(
                json!({ "type": "pointerMove", "duration": 20, "x": 0, "y": dy / 4,
                                 "origin": "pointer" }),
            );
        }
        actions.push(json!({ "type": "pointerUp", "button": 0 }));
        self.perform(json!({
            "type": "pointer",
            "id": "mouse",
            "parameters": { "pointerType": "mouse" },
            "actions": actions,
        }))
        .await
    }

    /// Turns the mouse wheel `dy` pixels down over the window's point
    /// (`x`, `y`), through the wheel input source.
    pub async fn wheel(&self, x: i64, y: i64, dy: i64) -> TestResult<()> {
        self.perform(json!({
            "type": "wheel",
            "id": "wheel",
            "actions": [
                { "type": "scroll", "duration": 0, "origin": "viewport",
                  "x": x, "y": y, "deltaX": 0, "deltaY": dy },
            ],
        }))
        .await
    }

    /// Touches the centre of `element` and lifts, through a touch pointer
    /// input source: a tap on a touch screen.
    pub async fn tap(&self, element: &Element) -> TestResult<()> {
        self.perform(json!({
            "type": "pointer",
            "id": "finger",
            "parameters": { "pointerType": "touch" },
            "actions": [
                { "type": "pointerMove", "duration": 0, "x": 0, "y": 0,
                  "origin": { (ELEMENT): &element.0 } },
                { "type": "pointerDown", "button": 0 },
                { "type": "pointerUp", "button": 0 },
            ],
        }))
        .await
    }

    /// Writes a screenshot of the window to `path` as PNG.
    pub async fn screenshot(&self, path: &Path) -> TestResult<()> {
        let value = self.command(Method::GET, "/screenshot", None).await?;
        let png = base64_decode(value.as_str().ok_or("no screenshot data")?)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, png)?;
        Ok(())
    }
}

/// Whether a script's result counts as true, as JavaScript would have it.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Decodes standard base64 (`WebDriver`'s screenshots), ignoring padding.
fn base64_decode(text: &str) -> TestResult<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0;
    for byte in text.bytes() {
        let sextet = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return Err(format!("not base64: {:?}", char::from(byte)).into()),
        };
        buffer = (buffer << 6) | u32::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xff)?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{base64_decode, folder_base, port_in};

    /// JD-179 STEP-01: macOS's own temporary folder is too long for a
    /// browser's socket inside a driver's folder inside a run's.
    #[test]
    fn a_long_temporary_folder_is_not_used() {
        for (temp, used) in [
            ("/tmp", "/tmp"),
            ("/tmp/jdb.a1B2c3", "/tmp/jdb.a1B2c3"),
            ("/var/folders/zz/zyxvpxvq6csfxvn_n0000000000000/T", "/tmp"),
        ] {
            assert_eq!(folder_base(PathBuf::from(temp)), Path::new(used), "{temp}");
        }
    }

    #[test]
    fn ports_are_read_from_both_drivers() {
        assert_eq!(
            port_in("ChromeDriver was started successfully on port 41234."),
            Some(41234)
        );
        assert_eq!(
            port_in("1796856198776\tgeckodriver\tINFO\tListening on 127.0.0.1:36123"),
            Some(36123)
        );
        assert_eq!(port_in("Only local connections are allowed."), None);
    }

    #[test]
    fn base64_decodes_with_and_without_padding() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGk").unwrap(), b"hi");
        assert!(base64_decode("a*b").is_err());
    }
}
