//! The Board showcase, for `just board-drive-showcase`
//! (`scripts/board-drive-showcase.sh`): four agents on two machines working
//! on three projects, for recording the README media. Developer tooling:
//! not published, not part of the server.
//!
//! `seed` writes the background documents of a fresh showcase store; `play
//! [chrome|firefox]` opens a visible browser window through `WebDriver`
//! (the tests' client, `tests/common/webdriver.rs`), signs in as the user
//! `demo`, shows the Board with a 1920 x 1080 page, waits for a key, then
//! runs one feature from idea to done on it, beat by beat, with a pause
//! after each (`DRIVE_PAUSE_MS`; `0` waits for a keystroke), and a caption
//! next to its card at each cue (`JoeDocs.caption`), typed one character
//! at a time and read before the next cue's beat. Each agent is an API
//! key named for its machine and agent, connecting as that agent's MCP
//! client. The script passes the MCP endpoint in `SCRATCH_MCP_URL`, the
//! tokens in `SHOWCASE_TOKEN_<KEY>` (for example `SHOWCASE_TOKEN_MAC_CODEX`),
//! and for `play` the folder of the agents' logs in `SHOWCASE_LOG_DIR` and
//! `demo`'s one-time password in `SHOWCASE_DEMO_PASSWORD`; the password it
//! sets and its authenticator secret stay in this program's memory. With
//! `SHOWCASE_SCREENSHOTS=<dir>` it also saves the page at each cue and at
//! the end, for checking the captions' places. The content is the same on
//! every run, so a fresh store always gets the same document IDs.
//!
//! `copy-user OLD_DB NEW_DB` carries the user `dev` over a reset: it copies
//! `dev`'s row of the `users` table from the old store's database into the
//! new one's, password hash and authenticator included, when `dev` has set
//! up an authenticator. The row goes from one database to the other in SQL,
//! never through this program's output. It prints `kept`, or why not.

#[path = "common/drive.rs"]
mod drive;
#[path = "../tests/common/webdriver.rs"]
#[expect(
    dead_code,
    reason = "the showcase uses part of the tests' WebDriver client"
)]
mod webdriver;

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension as _};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use drive::{Client, Pause, Result};
use webdriver::{Browser, Driver, Session};

/// Plans on the laptop: drafts the plan and closes it on sign-off.
const LAPTOP_CLAUDE: Agent = Agent {
    key: "laptop-claude",
    client: "claude-code",
};
/// The agent that writes the background of `project-b`.
const LAPTOP_OPENCODE: Agent = Agent {
    key: "laptop-opencode",
    client: "opencode",
};
/// On the Mac: shapes the idea, then builds the plan.
const MAC_CLAUDE: Agent = Agent {
    key: "mac-claude",
    client: "claude-code",
};
/// The agent that writes the background of `project-c`, and plan (3).
const MAC_CODEX: Agent = Agent {
    key: "mac-codex",
    client: "codex",
};

/// An API key and the MCP client name it connects with.
#[derive(Clone, Copy)]
struct Agent {
    key: &'static str,
    client: &'static str,
}

impl Agent {
    /// Connects with this agent's token from `SHOWCASE_TOKEN_<KEY>`.
    async fn connect(self, url: &str) -> Result<Client> {
        let var = format!(
            "SHOWCASE_TOKEN_{}",
            self.key.to_ascii_uppercase().replace('-', "_")
        );
        let token = std::env::var(&var).map_err(|_| format!("{var} is not set"))?;
        drive::connect(url, &token, self.client).await
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, old, new] = args.as_slice()
        && mode == "copy-user"
    {
        let outcome = copy_user(Path::new(old), Path::new(new))?;
        writeln!(std::io::stdout(), "{outcome}")?;
        return Ok(());
    }
    let url = std::env::var("SCRATCH_MCP_URL").map_err(|_| "SCRATCH_MCP_URL is not set")?;
    match args.first().map(String::as_str) {
        Some("seed") => seed(&url).await,
        Some("play") => {
            let browser = match args.get(1).map(String::as_str) {
                None | Some("chrome") => Browser::Chrome,
                Some("firefox") => Browser::Firefox,
                Some(other) => {
                    return Err(format!("no browser {other:?}: chrome or firefox").into());
                }
            };
            // Ctrl-C drops the play, which closes the browser and stops its
            // driver, and ends the program at once: a read of the keyboard
            // may still be waiting.
            let played = tokio::select! {
                played = play(&url, browser) => Some(played),
                _ = tokio::signal::ctrl_c() => None,
            };
            if let Some(played) = played {
                return played;
            }
            say("interrupted; the browser and its driver are closed")?;
            std::process::exit(130);
        }
        _ => Err(
            "usage: board_drive_showcase seed|play [chrome|firefox]|copy-user OLD_DB NEW_DB".into(),
        ),
    }
}

/// The page the recording shows, in CSS pixels.
const PAGE: (i64, i64) = (1920, 1080);

/// After a resize, the page is read every `SETTLE_GAP` until two reads in
/// a row agree (and, on Hyprland, it reports the window at the size and
/// place asked for), or `SETTLE_MAX` has passed: with Hyprland's window
/// animations on, a resize is still moving after a fixed wait (JD-136
/// D-A01).
const SETTLE_GAP: Duration = Duration::from_millis(150);
const SETTLE_MAX: Duration = Duration::from_secs(3);

/// The fit on Hyprland: within `NEAR` CSS pixels of the page's size on an
/// axis, it steps the window one logical pixel at a time on that axis, up
/// to `SEARCH` either side of its estimate, as one logical pixel is less
/// than a CSS pixel at a scale of 1.25; `RESIZES` in all (JD-136 D-A02,
/// D-A03).
const NEAR: i64 = 8;
const SEARCH: i64 = 6;
const RESIZES: usize = 24;

/// How long the last caption stays once it is fully typed, before it is
/// hidden and the play ends (after the last beat, which comes sooner).
const HOLD: Duration = Duration::from_secs(4);

/// Milliseconds a character of the typed captions: the slowest from 50
/// down to 40 at which a play at the default pause takes at most 58 s in
/// Chrome and in Firefox (JD-136 D-01).
const TYPE_MS: u64 = 50;

/// How long each caption stays once it is fully typed before the beat of
/// the next cue (JD-136 D-02), so no card moves on before it is read.
const READ: Duration = Duration::from_millis(1500);

/// The captions typed so far: the last cue fully typed (0 for none) and
/// when.
type Typed = (usize, Instant);

/// The Board the showcase opens: the statuses the flow uses, closed ones
/// included, and a row per project (D-08).
const BOARD: &str = "/admin/board?status=draft&status=review&status=approved&status=in-progress&status=done&status=rejected&group=project";

/// One caption: the card it sits next to, the state of that card (a
/// condition on `c`, the card's element) to wait for before it shows, so
/// it appears once the Board has caught up, its side, and its words.
struct Cue {
    card: &'static str,
    ready: &'static str,
    placement: &'static str,
    text: &'static str,
}

/// The captions, word for word as JD-134 REQ-04 approved them, in order.
/// Most sit above their card: PA-1 and PA-2 are in the top row, so a
/// caption there covers only the column names and the filters, and above
/// PB-4 it falls in the gap between the rows (touching the edge of PA-2's
/// glow, in the next column); below a card it would cover the card under it
/// in its column. The last sits left of PA-2, over the row's empty cells,
/// because PA-1 is then above PA-2 in the done column. Checked by the
/// screenshots of a play in Chrome and Firefox.
const CUES: [Cue; 9] = [
    Cue {
        card: "PA-1",
        ready: "c.dataset.status === 'draft'",
        placement: "above",
        text: "An agent drafts an idea and puts it to you. You accept it.",
    },
    Cue {
        card: "PA-2",
        ready: "c.dataset.status === 'draft'",
        placement: "above",
        text: "Another agent, on another machine, plans it. You approve the plan.",
    },
    Cue {
        card: "PB-4",
        ready: "c.dataset.status === 'draft'",
        placement: "above",
        text: "Meanwhile, a third agent drafts a plan in another project.",
    },
    Cue {
        card: "PA-2",
        ready: "c.dataset.status === 'in-progress'",
        placement: "above",
        text: "The builder takes the plan: In Progress, step by step.",
    },
    Cue {
        card: "PA-2",
        ready: "c.dataset.status === 'review' && c.dataset.building === 'completed'",
        placement: "above",
        text: "Built. The plan waits for your review.",
    },
    Cue {
        card: "PA-2",
        ready: "(c.dataset.attention || '').startsWith('Amendment 01 waiting')",
        placement: "above",
        text: "You ask for one more change: amendment 01. You approve it.",
    },
    Cue {
        card: "PA-2",
        ready: "c.dataset.building === 'fixing'",
        placement: "above",
        text: "The builder makes the change: fixing (01).",
    },
    Cue {
        card: "PA-2",
        ready: "c.dataset.status === 'review' && (c.dataset.attention || '').startsWith('Amendment 01 built')",
        placement: "above",
        text: "Built again, after amendment 01. It waits for your sign-off.",
    },
    Cue {
        card: "PA-2",
        ready: "c.dataset.status === 'done'",
        placement: "left",
        text: "You sign it off: the plan and its idea are done. The other plan is rejected.",
    },
];

/// What the play tells the browser: show cue `n` (from 1), or end.
enum Direction {
    Cue(usize),
    End,
}

/// One key on standard input, after `prompt`: the byte read. The script
/// puts a terminal in non-canonical mode, so one key is one byte, with no
/// Enter; from a pipe, the next byte.
async fn key(prompt: &str) -> Result<u8> {
    writeln!(std::io::stderr(), "board-drive-showcase: {prompt}")?;
    let (read, byte) = tokio::task::spawn_blocking(|| {
        let mut byte = [0_u8; 1];
        std::io::stdin().read(&mut byte).map(|n| (n, byte[0]))
    })
    .await??;
    if read == 0 {
        return Err("standard input ended while waiting for a key".into());
    }
    Ok(byte)
}

/// A password for `demo`'s first sign-in, from the system's random
/// source: 48 hex digits, kept in memory only.
fn new_password() -> Result<String> {
    let mut bytes = [0_u8; 24];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut password = String::with_capacity(48);
    for b in bytes {
        write!(password, "{b:02x}")?;
    }
    Ok(password)
}

/// The play: the browser on the Board, the start key, the flow with its
/// captions, the end hold, the time it took, and the key that closes the
/// browser.
async fn play(url: &str, browser: Browser) -> Result<()> {
    let base = url
        .strip_suffix("/mcp")
        .ok_or("SCRATCH_MCP_URL must end in /mcp")?;
    let stage = {
        let initial = std::env::var("SHOWCASE_DEMO_PASSWORD")
            .map_err(|_| "SHOWCASE_DEMO_PASSWORD is not set")?;
        Stage::open(browser, base, &initial).await?
    };
    let (cues, directions) = unbounded_channel();
    let (typed_tx, typed) = tokio::sync::watch::channel::<Typed>((0, Instant::now()));
    let mut play = Play::new(url, cues, typed).await?;
    key("start your recorder, then press a key to play").await?;
    let started = Instant::now();
    play.started = started;
    tokio::try_join!(play.run(), stage.direct(directions, &typed_tx, started))?;
    let total = started.elapsed();
    say(&format!(
        "played in {:.1} s, from the start key to the end of the hold, with captions typed at {TYPE_MS} ms a character",
        total.as_secs_f64()
    ))?;
    stage.check_in_view().await?;
    key("press a key to close the browser").await?;
    Ok(())
}

/// The browser's window as Hyprland sees it, in its logical pixels.
struct HyprWindow {
    address: String,
    floating: bool,
    at: (f64, f64),
    size: (f64, f64),
    /// The monitor it is on: its place, size and scale.
    screen: (f64, f64, f64, f64),
    scale: f64,
}

/// Runs `hyprctl <what> -j` and reads its JSON.
fn hyprctl_json(what: &str) -> Option<Value> {
    let out = std::process::Command::new("hyprctl")
        .args([what, "-j"])
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// Runs one `hyprctl dispatch`, in Hyprland's Lua form (0.55 and later)
/// or, when that is refused, its older form; whether either worked.
fn hyprctl_dispatch(lua: &str, classic: &[&str]) -> bool {
    let ok = |args: &[&str]| {
        std::process::Command::new("hyprctl")
            .arg("dispatch")
            .args(args)
            .output()
            .is_ok_and(|out| out.status.success() && out.stdout.starts_with(b"ok"))
    };
    ok(&[lua]) || ok(classic)
}

/// On Hyprland, the window of the browser that the driver `driver`
/// started; `None` elsewhere, or when it is not found.
fn hyprland_window(driver: u32) -> Option<HyprWindow> {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let clients = hyprctl_json("clients")?;
    let window = clients.as_array()?.iter().find(|c| {
        c["pid"]
            .as_u64()
            .and_then(|p| u32::try_from(p).ok())
            .is_some_and(|p| descends_from(p, driver))
    })?;
    let monitors = hyprctl_json("monitors")?;
    let monitor = monitors
        .as_array()?
        .iter()
        .find(|m| m["id"] == window["monitor"])?;
    let scale = monitor["scale"].as_f64().filter(|s| *s > 0.0)?;
    let number = |v: &Value| v.as_f64();
    Some(HyprWindow {
        address: window["address"].as_str()?.to_owned(),
        floating: window["floating"].as_bool() == Some(true),
        at: (number(&window["at"][0])?, number(&window["at"][1])?),
        size: (number(&window["size"][0])?, number(&window["size"][1])?),
        screen: (
            number(&monitor["x"])?,
            number(&monitor["y"])?,
            number(&monitor["width"])? / scale,
            number(&monitor["height"])? / scale,
        ),
        scale,
    })
}

impl HyprWindow {
    /// What is wrong with the window for the recording, if anything: tiled
    /// (only part of the page shows, whatever size the browser reports), or
    /// not all on its screen.
    fn problem(&self) -> Option<String> {
        if !self.floating {
            return Some(
                "Hyprland tiles the browser's window, so only part of the page shows, whatever size the browser reports: focus the window and press Super+T to float it; the showcase then sizes it".to_owned(),
            );
        }
        let (mx, my, mw, mh) = self.screen;
        let ((x, y), (w, h)) = (self.at, self.size);
        if w > mw || h > mh {
            return Some(format!(
                "the browser's window ({w} x {h}) is larger than the screen ({mw} x {mh}) at this display and text scale, so the page cannot be 1920 x 1080 there; use a larger screen or a smaller scale"
            ));
        }
        if x < mx || y < my || x + w > mx + mw || y + h > my + mh {
            return Some(format!(
                "the browser's window ({w} x {h} at {x}, {y}) runs off the screen ({mw} x {mh}): move it so all of it shows (on Hyprland, drag it with Super held)"
            ));
        }
        None
    }

    /// Why the window cannot be `width` x `height` (its logical pixels)
    /// where it is, if it cannot: that size would run off its screen, so
    /// it has to be moved first, by how much is said (D-05).
    fn no_room(&self, width: i64, height: i64) -> Option<String> {
        let (mx, my, mw, mh) = self.screen;
        let (x, y) = self.at;
        #[expect(
            clippy::cast_precision_loss,
            reason = "window sizes are a few thousand pixels"
        )]
        let (right, bottom) = (x + width as f64 - (mx + mw), y + height as f64 - (my + mh));
        if right <= 0.0 && bottom <= 0.0 {
            return None;
        }
        let mut moves = Vec::new();
        if right > 0.0 {
            moves.push(format!("left by {}", right.ceil()));
        }
        if bottom > 0.0 {
            moves.push(format!("up by {}", bottom.ceil()));
        }
        Some(format!(
            "for a 1920 x 1080 page the browser's window must be {width} x {height}, which from where it is ({x}, {y}) runs off the screen ({mw} x {mh}): move it {} (on Hyprland, drag it with Super held); it is not moved for you",
            moves.join(" and ")
        ))
    }

    /// The window's size in Hyprland's logical pixels, rounded.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a window size, rounded, fits an i64"
    )]
    fn size_px(&self) -> [i64; 2] {
        [self.size.0.round() as i64, self.size.1.round() as i64]
    }

    /// The window's top-left corner in Hyprland's logical pixels, rounded.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a window's place, rounded, fits an i64"
    )]
    fn corner_px(&self) -> [i64; 2] {
        [self.at.0.round() as i64, self.at.1.round() as i64]
    }

    /// Asks Hyprland for the window `width` x `height` (its logical
    /// pixels), keeping its top-left corner where it is: on Hyprland the
    /// browser cannot size a floating window itself, and the window keeps
    /// its place, as it may be placed for a screen recorder (D-05).
    /// Hyprland resizes a floating window about its centre, so the corner
    /// is put back where it was straight after.
    fn resize(&self, width: i64, height: i64) {
        let window = format!("address:{}", self.address);
        hyprctl_dispatch(
            &format!(
                "hl.dsp.window.resize({{ x = {width}, y = {height}, relative = false, window = \"{window}\" }})"
            ),
            &[
                "resizewindowpixel",
                &format!("exact {width} {height},{window}"),
            ],
        );
        let (x, y) = (self.at.0.round(), self.at.1.round());
        hyprctl_dispatch(
            &format!(
                "hl.dsp.window.move({{ x = {x}, y = {y}, relative = false, window = \"{window}\" }})"
            ),
            &["movewindowpixel", &format!("exact {x} {y},{window}")],
        );
    }
}

/// Whether process `pid` is `ancestor` or one of its descendants, by the
/// parent IDs in `/proc` (Linux, where Hyprland runs).
fn descends_from(mut pid: u32, ancestor: u32) -> bool {
    for _ in 0..32 {
        if pid == ancestor {
            return true;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(parent) = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|p| p.parse::<u32>().ok())
        else {
            return false;
        };
        if parent <= 1 {
            return false;
        }
        pid = parent;
    }
    false
}

/// Where the window is, for an error: the page's path and its alert, or
/// its title. Never a field's value.
async fn where_now(s: &Session) -> String {
    s.run(
        "const alert = document.querySelector('[role=alert], .notice'); return location.pathname + ': ' + (alert ? alert.textContent.trim() : document.title);",
        &[],
    )
    .await
    .map(|v| v.as_str().unwrap_or_default().to_owned())
    .unwrap_or_default()
}

/// The browser window the recording shows, signed in as `demo`, on the
/// Board. Fields drop in order: the session (and its window), then the
/// driver.
struct Stage {
    session: Session,
    _driver: Driver,
    driver_pid: u32,
    browser: Browser,
    shots: Option<PathBuf>,
}

impl Stage {
    /// Starts the driver, opens a visible window, signs in as `demo`
    /// through the first sign-in's setup page, opens the Board, and gives
    /// the page 1920 x 1080 CSS pixels.
    async fn open(browser: Browser, base: &str, initial: &str) -> Result<Self> {
        let driver = Driver::start(browser).await?;
        let session = driver.visible_session(1920, 1200).await?;
        let stage = Self {
            session,
            driver_pid: driver.pid(),
            _driver: driver,
            browser,
            shots: std::env::var_os("SHOWCASE_SCREENSHOTS").map(PathBuf::from),
        };
        stage.sign_in(base, initial).await?;
        stage.session.goto(&format!("{base}{BOARD}")).await?;
        stage
            .session
            .wait_for(
                "the Board",
                "return document.readyState === 'complete' && document.documentElement.classList.contains('js') && document.querySelector('[data-board-grid]') !== null;",
                Duration::from_secs(15),
            )
            .await?;
        stage.fit().await?;
        say(&format!("the Board, in {browser}: {base}{BOARD}"))?;
        Ok(stage)
    }

    /// Signs in as `demo` with its one-time password `initial`, and sets
    /// a new password and an authenticator, whose secret and codes stay
    /// here.
    async fn sign_in(&self, base: &str, initial: &str) -> Result<()> {
        let s = &self.session;
        let wait = Duration::from_secs(15);
        s.goto(&format!("{base}/admin/login")).await?;
        s.type_into(&s.find("#user").await?, "demo").await?;
        s.type_into(&s.find("#password").await?, initial).await?;
        s.click(
            &s.find("form[action=\"/admin/sign-in\"] button[type=submit]")
                .await?,
        )
        .await?;
        let secret = match s
            .wait_across_pages(
                "the first sign-in's setup page",
                "const el = document.getElementById('totp-secret'); return el ? el.textContent.trim() : false;",
                wait,
            )
            .await
        {
            Ok(secret) => secret,
            Err(e) => return Err(format!("{e}; the page: {}", where_now(s).await).into()),
        };
        let secret = joedocs::totp::base32_decode(secret.as_str().ok_or("no secret text")?)
            .ok_or("the setup page's secret is not base32")?;
        let password = new_password()?;
        s.type_into(&s.find("#password").await?, &password).await?;
        s.type_into(&s.find("#password-again").await?, &password)
            .await?;
        let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        let code = joedocs::totp::code(&secret, joedocs::totp::step_at(now));
        s.type_into(&s.find("#code").await?, &code).await?;
        s.click(
            &s.find("form[action=\"/admin/setup\"] button[type=submit]")
                .await?,
        )
        .await?;
        if let Err(e) = s
            .wait_across_pages(
                "the Overview after the first sign-in",
                "return location.pathname === '/admin/' && document.documentElement.classList.contains('js');",
                wait,
            )
            .await
        {
            return Err(format!("{e}; the page: {}", where_now(s).await).into());
        }
        say("signed in as demo")?;
        Ok(())
    }

    /// The page's size in CSS pixels and the screen pixels per CSS pixel.
    async fn page(&self) -> Result<(i64, i64, f64)> {
        let size = self
            .session
            .run("return [innerWidth, innerHeight, devicePixelRatio];", &[])
            .await?;
        let at = |i: usize| {
            size[i]
                .as_i64()
                .ok_or_else(|| format!("no page size in {size}"))
        };
        Ok((at(0)?, at(1)?, size[2].as_f64().unwrap_or(1.0)))
    }

    /// Sizes the window until the page is 1920 x 1080 CSS pixels, and on
    /// Hyprland checks that the window floats and is all on the screen: a
    /// tiled window shows only part of the page, however large the browser
    /// thinks it is. A floating window on Hyprland is sized through
    /// Hyprland alone, the browser's own resize left out, as Hyprland
    /// applies that late, over its own (JD-136 amendment 01). The window
    /// keeps its place: when the size it needs would run off the screen
    /// from there, says how far to move it. When the size or the window is
    /// wrong, says what to do and waits for a key to try again, or `q` to
    /// stop (JD-134 D-05, JD-136 D-05). It is the last that touches the
    /// window: nothing sizes or moves it after the start prompt.
    async fn fit(&self) -> Result<()> {
        loop {
            let floating = hyprland_window(self.driver_pid).is_some_and(|window| window.floating);
            let stopped = if floating {
                self.resize_on_hyprland().await?
            } else {
                self.resize().await?;
                None
            };
            let (width, height, ratio) = self.page().await?;
            let problem = if let Some(problem) = stopped {
                Some(problem)
            } else if let Some(problem) =
                hyprland_window(self.driver_pid).and_then(|window| window.problem())
            {
                Some(problem)
            } else if (width, height) == PAGE {
                None
            } else {
                Some(format!(
                    "the page is {width} x {height} CSS pixels, not 1920 x 1080: the window manager decides the window's size. Float the window (on Hyprland: focus it and press Super+T) and give it room on the screen"
                ))
            };
            let Some(problem) = problem else {
                say(&format!(
                    "the page is 1920 x 1080 CSS pixels ({:.0} x {:.0} on the screen, {ratio:.3} screen pixels per CSS pixel)",
                    1920.0 * ratio,
                    1080.0 * ratio
                ))?;
                return Ok(());
            };
            say(&problem)?;
            if key("press a key to try again, or q to stop").await? == b'q' {
                return Err("the page could not be shown at 1920 x 1080".into());
            }
        }
    }

    /// On Hyprland, with the window floating: sets its size through
    /// Hyprland until the page is 1920 x 1080, waiting for each resize to
    /// settle before it measures (D-A01). Far from the size on an axis, it
    /// moves by the difference measured (in screen pixels, then
    /// Hyprland's); within `NEAR` CSS pixels, from that estimate one
    /// logical pixel at a time towards the size, up to `SEARCH` either
    /// side, as one logical pixel is less than a CSS pixel (D-A02, D-A03).
    /// Says each try on one line. Returns why it stopped short: a size that
    /// would run the window off the screen from where it is (the window is
    /// then left as it was), no size near the estimate giving the exact
    /// page, or `RESIZES` resizes made.
    async fn resize_on_hyprland(&self) -> Result<Option<String>> {
        // Per axis, once it is near: the estimate it started from and the
        // window sizes measured since.
        let mut near: [Option<(i64, Vec<i64>)>; 2] = [None, None];
        for resizes in 0..=RESIZES {
            let (width, height, ratio) = self.page().await?;
            if (width, height) == PAGE {
                return Ok(None);
            }
            let Some(window) = hyprland_window(self.driver_pid) else {
                return Ok(None);
            };
            if resizes == RESIZES {
                return Ok(Some(format!(
                    "after {RESIZES} resizes the page is {width} x {height} CSS pixels, not 1920 x 1080 (each try is above)"
                )));
            }
            let have = window.size_px();
            let (page, want) = ([width, height], [PAGE.0, PAGE.1]);
            let mut next = have;
            for axis in 0..2 {
                let off = want[axis] - page[axis];
                if off == 0 {
                    continue;
                }
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "page and window sizes are a few thousand pixels"
                )]
                let by = off as f64 * ratio / window.scale;
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_precision_loss,
                    reason = "a window size, rounded, fits an i64"
                )]
                let estimate = match (have[axis] as f64 + by).round() as i64 {
                    same if same == have[axis] => same + off.signum(),
                    moved => moved,
                };
                if off.abs() > NEAR {
                    near[axis] = None;
                    next[axis] = estimate;
                    continue;
                }
                next[axis] = match &mut near[axis] {
                    None => {
                        near[axis] = Some((estimate, vec![have[axis]]));
                        estimate
                    }
                    Some((from, measured)) => {
                        measured.push(have[axis]);
                        let step = have[axis] + off.signum();
                        if measured.contains(&step) || (step - *from).abs() > SEARCH {
                            let axis_name = ["width", "height"][axis];
                            return Ok(Some(format!(
                                "no window {axis_name} within {SEARCH} logical pixels of {from} gives a page {axis_name} of exactly {} CSS pixels (tried {measured:?}; each try is above): the page is {width} x {height}",
                                want[axis]
                            )));
                        }
                        step
                    }
                };
            }
            if let Some(problem) = window.no_room(next[0], next[1]) {
                return Ok(Some(problem));
            }
            window.resize(next[0], next[1]);
            let settled = self.settle(Some((next, window.corner_px()))).await?;
            let (got_w, got_h, _) = self.page().await?;
            let [now_w, now_h] = hyprland_window(self.driver_pid).map_or(next, |w| w.size_px());
            say(&format!(
                "fit, try {}: the page was {width} x {height} at a window of {} x {}; asked for {} x {}, got {now_w} x {now_h}, the page is {got_w} x {got_h} ({})",
                resizes + 1,
                have[0],
                have[1],
                next[0],
                next[1],
                settled.map_or_else(
                    || format!("not settled in {:.0} s", SETTLE_MAX.as_secs_f64()),
                    |after| format!("settled in {:.2} s", after.as_secs_f64())
                )
            ))?;
        }
        Ok(None)
    }

    /// Waits for a resize to settle (D-A01): until the page's size reads
    /// the same twice, `SETTLE_GAP` apart, and, with `hyprland` (the size
    /// and the top-left corner asked for), Hyprland reports the window
    /// there both times. Hyprland may settle a pixel off the size asked
    /// for (it resizes about the window's centre, so an odd change is
    /// rounded): then three reads alike, Hyprland's report included, are
    /// enough. `SETTLE_MAX` at most. How long it took, or `None` when it
    /// did not settle in time (the page is then measured anyway).
    async fn settle(&self, hyprland: Option<([i64; 2], [i64; 2])>) -> Result<Option<Duration>> {
        let start = Instant::now();
        let mut last = None;
        let mut alike = 0;
        while start.elapsed() < SETTLE_MAX {
            tokio::time::sleep(SETTLE_GAP).await;
            let report = hyprland.and_then(|_| {
                hyprland_window(self.driver_pid)
                    .map(|window| (window.size_px(), window.corner_px()))
            });
            let (width, height, _) = self.page().await?;
            let reading = Some(((width, height), report));
            alike = if reading == last { alike + 1 } else { 1 };
            last = reading;
            if alike >= 3 || (alike == 2 && report == hyprland) {
                return Ok(Some(start.elapsed()));
            }
        }
        Ok(None)
    }

    /// Sets the window's outer size by the difference between the page's
    /// size and 1920 x 1080, three times at most, until they match, each
    /// resize let settle before the page is measured (D-A01).
    async fn resize(&self) -> Result<()> {
        for _ in 0..3 {
            let (width, height, _) = self.page().await?;
            if (width, height) == PAGE {
                return Ok(());
            }
            let Ok((outer_w, outer_h)) = self.session.window_rect().await else {
                return Ok(());
            };
            let want_w = i64::from(outer_w) + PAGE.0 - width;
            let want_h = i64::from(outer_h) + PAGE.1 - height;
            let (Ok(want_w), Ok(want_h)) = (u32::try_from(want_w), u32::try_from(want_h)) else {
                return Ok(());
            };
            if self.session.window_size(want_w, want_h).await.is_err() {
                return Ok(());
            }
            self.settle(None).await?;
        }
        Ok(())
    }

    /// Shows each caption as the play asks, once its card is in the state
    /// the cue waits for, tells the play through `typed` when it is fully
    /// typed, and hides the last at the end. Says when each is shown and
    /// typed, and how long the one before was held once typed (`started`
    /// is the start key).
    async fn direct(
        &self,
        mut directions: UnboundedReceiver<Direction>,
        typed: &tokio::sync::watch::Sender<Typed>,
        started: Instant,
    ) -> Result<()> {
        let mut last: Option<Instant> = None;
        while let Some(direction) = directions.recv().await {
            match direction {
                Direction::Cue(n) => {
                    let shown = Instant::now();
                    if let Some(at) = last {
                        say(&format!(
                            "cue {} held {:.1} s once typed",
                            n - 1,
                            shown.duration_since(at).as_secs_f64()
                        ))?;
                    }
                    let done = self.cue(n, started).await?;
                    last = Some(done);
                    // The play may have ended on an error: then no one waits.
                    let _ = typed.send((n, done));
                    self.shot(&format!("cue-{n}")).await?;
                }
                Direction::End => {
                    self.shot("end").await?;
                    self.session.run("JoeDocs.caption.hide();", &[]).await?;
                }
            }
        }
        Ok(())
    }

    /// Cue `n` (from 1): waits up to 5 s for its card, shows its caption,
    /// typed, says which cards it covers, if any, and returns when it is
    /// fully typed.
    async fn cue(&self, n: usize, started: Instant) -> Result<Instant> {
        let cue = CUES.get(n - 1).ok_or_else(|| format!("no cue {n}"))?;
        let ready = format!(
            "const c = document.getElementById('card-{}'); return !!c && ({});",
            cue.card, cue.ready
        );
        if self
            .session
            .wait_for(&format!("cue {n}'s card"), &ready, Duration::from_secs(5))
            .await
            .is_err()
        {
            say(&format!(
                "cue {n}: {} was not ready after 5 s; shown anyway",
                cue.card
            ))?;
        }
        let out = self
            .session
            .run(
                "const before = document.querySelector('.caption-rest');
                 const cut = before ? before.textContent.length : 0;
                 const typing = JoeDocs.caption.show(arguments[0], { at: '#card-' + arguments[1], placement: arguments[2], type: arguments[3] });
                 // Measured once typed: the new caption is placed only
                 // after the old one has faded out.
                 return typing.then(() => {
                   const b = document.querySelector('.caption').getBoundingClientRect();
                   const covered = [...document.querySelectorAll('.bcard')].filter((c) => {
                     const r = c.getBoundingClientRect();
                     return r.left < b.right && b.left < r.right && r.top < b.bottom && b.top < r.bottom;
                   }).map((c) => c.dataset.id);
                   return { covered, cut };
                 });",
                &[json!(cue.text), json!(cue.card), json!(cue.placement), json!(TYPE_MS)],
            )
            .await?;
        let done = Instant::now();
        say(&format!(
            "cue {n} typed at {:.1} s ({} characters)",
            done.duration_since(started).as_secs_f64(),
            cue.text.chars().count()
        ))?;
        if out["cut"].as_u64().is_some_and(|cut| cut > 0) {
            say(&format!(
                "cue {n} replaced cue {} before it was fully typed ({} characters left)",
                n - 1,
                out["cut"]
            ))?;
        }
        let covered = &out["covered"];
        if covered.as_array().is_some_and(|ids| !ids.is_empty()) {
            say(&format!("cue {n}'s caption covers {covered}"))?;
        }
        Ok(done)
    }

    /// With `SHOWCASE_SCREENSHOTS`, the page a second after now, as
    /// `<dir>/<name>-<browser>.png`.
    async fn shot(&self, name: &str) -> Result<()> {
        let Some(dir) = &self.shots else {
            return Ok(());
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        let path = dir.join(format!("{name}-{}.png", self.browser));
        self.session.screenshot(&path).await?;
        say(&format!("saved {}", path.display()))
    }

    /// Says whether every card fits the page with no scrolling (D-08).
    async fn check_in_view(&self) -> Result<()> {
        let out = self
            .session
            .run(
                "return [...document.querySelectorAll('.bcard')].filter((c) => {
                   const r = c.getBoundingClientRect();
                   return r.top < 0 || r.left < 0 || r.bottom > innerHeight || r.right > innerWidth;
                 }).map((c) => c.dataset.id);",
                &[],
            )
            .await?;
        if out.as_array().is_some_and(Vec::is_empty) {
            say("every card is in view, with no scrolling")
        } else {
            say(&format!("cards out of view at the end: {out}"))
        }
    }
}

/// The columns of `users`, as `src/db/migrations/0007_users.sql` creates
/// them and `0010_web_ui_config.sql` adds to them. A store whose table has
/// other columns is not copied from or into: the copy would not know what
/// the new ones mean.
const USER_COLUMNS: [&str; 17] = [
    "id",
    "name",
    "password_hash",
    "must_change_password",
    "initial_password_until",
    "totp_secret",
    "totp_enrolled_at",
    "totp_pending_secret",
    "totp_pending_until",
    "setup_ticket_sha256",
    "last_totp_step",
    "created_at",
    "updated_at",
    "last_login_at",
    "disabled_at",
    "removed_at",
    "web_ui_config",
];

/// The column names of `table` in `schema` (`main` or an attached name),
/// sorted.
fn columns(conn: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut statement = conn.prepare(&format!("PRAGMA {schema}.table_info({table})"))?;
    let mut names = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    names.sort();
    Ok(names)
}

/// The columns `found` lacks and has beyond `known`, both sorted, as
/// `missing a, b; extra c` (JD-135: only the ones that differ).
fn differing(known: &[String], found: &[String]) -> String {
    let missing: Vec<&str> = known
        .iter()
        .filter(|c| !found.contains(c))
        .map(String::as_str)
        .collect();
    let extra: Vec<&str> = found
        .iter()
        .filter(|c| !known.contains(c))
        .map(String::as_str)
        .collect();
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("missing {}", missing.join(", ")));
    }
    if !extra.is_empty() {
        parts.push(format!("extra {}", extra.join(", ")));
    }
    parts.join("; ")
}

/// Copies `dev` from the database at `old` into the one at `new`, which
/// must not have a `dev` yet. Returns `kept`, or the reason it did not copy
/// (`no dev user`, `not enrolled`, `users table differs: ...`); an error
/// for a database it cannot read or write.
fn copy_user(old: &Path, new: &Path) -> Result<String> {
    let mut known: Vec<String> = USER_COLUMNS.iter().map(|c| (*c).to_owned()).collect();
    known.sort();
    let conn = Connection::open_with_flags(new, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let old_text = old.to_str().ok_or("the old database path is not UTF-8")?;
    conn.execute("ATTACH DATABASE ?1 AS old", [old_text])?;
    for schema in ["old", "main"] {
        let found = columns(&conn, schema, "users")?;
        if found != known {
            let store = if schema == "old" { "old" } else { "new" };
            return Ok(format!(
                "users table differs in the {store} store: {}",
                differing(&known, &found)
            ));
        }
    }
    let state: Option<(i64, bool)> = conn
        .query_row(
            "SELECT must_change_password, totp_secret IS NOT NULL AND totp_enrolled_at IS NOT NULL
             FROM old.users WHERE name = 'dev' AND removed_at IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match state {
        None => return Ok("no dev user".to_owned()),
        Some((must_change, enrolled)) if must_change != 0 || !enrolled => {
            return Ok("not enrolled".to_owned());
        }
        Some(_) => {}
    }
    let existing: i64 = conn.query_row(
        "SELECT count(*) FROM main.users WHERE name = 'dev'",
        [],
        |row| row.get(0),
    )?;
    if existing != 0 {
        return Err("the new store already has a user dev".into());
    }
    let list = USER_COLUMNS.join(", ");
    conn.execute_batch(&format!(
        "BEGIN; INSERT INTO main.users ({list}) SELECT {list} FROM old.users WHERE name = 'dev'; COMMIT;"
    ))?;
    conn.execute("DETACH DATABASE old", [])?;
    Ok("kept".to_owned())
}

/// One line of progress on standard error.
fn say(message: &str) -> Result<()> {
    writeln!(std::io::stderr(), "board-drive-showcase: {message}")?;
    Ok(())
}

/// A background document: project, type, status, title and body.
type Background = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

/// The background of `project-b` (PB-1 to PB-3), by `laptop-opencode`.
const PROJECT_B: [Background; 3] = [
    (
        "project-b",
        "specs",
        "review",
        "Sync API specification",
        "# Sync API specification\n\nThe endpoints the field notes app uses to push and pull changes.\n\n## Endpoints\n\n| Method | Path | Purpose |\n|---|---|---|\n| `POST` | `/sync/push` | Send local changes since the last sync |\n| `GET` | `/sync/pull?since=<cursor>` | Fetch changes made elsewhere |\n\n## Open questions\n\n- How long a cursor stays valid.\n",
    ),
    (
        "project-b",
        "issues",
        "draft",
        "Issue - Sync retries flood the log",
        "# Issue - Sync retries flood the log\n\n> [!bug] `bug`, severity `low`, status `draft`\n> A device offline for a day writes one warning per retry.\n\n## Steps to reproduce\n\n1. Turn off the network on a device.\n2. Edit a note and wait an hour.\n\n## Actual behaviour\n\nAbout 700 identical warnings.\n",
    ),
    (
        "project-b",
        "notes",
        "approved",
        "Release checklist for the sync service",
        "# Release checklist for the sync service\n\n- [ ] Database backup taken\n- [ ] Canary on one region for an hour\n- [ ] Error rate under 0.1%\n- [ ] Changelog published\n",
    ),
];

/// The background of `project-c` (PC-1 to PC-3), by `mac-codex`.
const PROJECT_C: [Background; 3] = [
    (
        "project-c",
        "research",
        "draft",
        "Research - Conflict resolution strategies",
        "# Research - Conflict resolution strategies\n\nLast writer wins, three-way merge, or CRDTs for notes edited on two devices.\n\n| Strategy | Data loss | Effort |\n|---|---|---|\n| Last writer wins | Possible | Low |\n| Three-way merge | Rare | Medium |\n| CRDT | None | High |\n",
    ),
    (
        "project-c",
        "reviews",
        "review",
        "Review - Field notes editor PR 41",
        "# Review - Field notes editor PR 41\n\n> [!abstract] Verdict: `approve-with-comments`\n> One Medium finding: the autosave timer is not cancelled when the editor closes.\n",
    ),
    (
        "project-c",
        "ideas",
        "parked",
        "Shared field notes between teams",
        "# Shared field notes between teams\n\n> [!abstract] Recommendation: `park`\n> Worth doing after offline sync ships; sharing needs the same conflict handling.\n",
    ),
];

/// Writes the background documents of a fresh store.
async fn seed(url: &str) -> Result<()> {
    for (agent, documents) in [(LAPTOP_OPENCODE, &PROJECT_B), (MAC_CODEX, &PROJECT_C)] {
        let client = agent.connect(url).await?;
        for (project, doc_type, status, title, content) in documents {
            let id = drive::create(
                &client,
                json!({
                    "project": project, "type": doc_type, "status": status,
                    "title": title, "content": content,
                    "summary": "Showcase background",
                }),
            )
            .await?;
            say(&format!(
                "[{}] {id} {doc_type} ({status}): {title}",
                agent.key
            ))?;
        }
        client.cancel().await?;
    }
    Ok(())
}

/// The idea (1) `mac-claude` drafts in `project-a`.
const IDEA_TITLE: &str = "Offline sync for field notes";
const IDEA_BODY: &str = "# Offline sync for field notes\n\n> [!abstract] Recommendation: `proceed-to-experiment`\n> Field teams lose notes written without a signal. Queue edits on the device and sync them when it is back online.\n\n## Problem\n\nA third of field visits have no signal for part of the day, and notes written then are lost when the app closes.\n\n## Proposed concept\n\n- Keep every edit in a local queue.\n- Push the queue when the device is online again.\n- Show which notes are waiting to sync.\n\n## Next experiment\n\nTen field workers use a build with the queue for a week; success is no lost note.\n";

/// The plan (2) `laptop-claude` writes from the idea.
const PLAN_TITLE: &str = "Delivery plan - Offline sync for field notes";
const PLAN_BODY: &str = "# Delivery plan - Offline sync for field notes\n\n> [!abstract] Plan status: `draft`\n> Queue edits on the device and sync them when it is back online (idea PA-1).\n\n## Steps\n\n| Step | Title |\n|---|---|\n| STEP-01 | Local queue for edits |\n| STEP-02 | Push the queue when back online |\n| STEP-03 | Pull changes made elsewhere |\n| STEP-04 | Waiting-to-sync badge on notes |\n| STEP-05 | Field test build |\n\n## Builder work log\n\n| Step | Status |\n|---|---|\n";

/// The plan (3) `mac-codex` drafts in `project-b`, which is not taken up.
const OTHER_PLAN_TITLE: &str = "Delivery plan - Rate limits for the sync API";
const OTHER_PLAN_BODY: &str = "# Delivery plan - Rate limits for the sync API\n\n> [!abstract] Plan status: `draft`\n> Limit each device to 60 sync requests a minute, with `429` and `Retry-After` above that.\n\n## Steps\n\n| Step | Title |\n|---|---|\n| STEP-01 | Token bucket per device |\n| STEP-02 | `429` replies with `Retry-After` |\n| STEP-03 | Dashboards and alerts |\n";

/// Amendment 01 of plan (2), which `laptop-claude` adds after the build.
const AMENDMENT_FILE: &str = "amendments/01-retry-on-flaky-network";
const AMENDMENT_BODY: &str = "# Amendment 01 - Retry on a flaky network\n\n> [!abstract] Amendment status: `draft`\n> The field test found pushes that fail half-way on a weak signal. Retry them with a growing delay, and keep the queue until the server confirms.\n\n## Steps\n\n| Step | Title |\n|---|---|\n| AMD01-01 | Retry failed pushes with backoff |\n";

/// The titles of the five steps of plan (2), for its work log.
const STEPS: [&str; 5] = [
    "Local queue for edits",
    "Push the queue when back online",
    "Pull changes made elsewhere",
    "Waiting-to-sync badge on notes",
    "Field test build",
];

/// One run of the feature flow: the four agents, their logs, the pause,
/// and where its cues go.
struct Play {
    agents: Vec<(Agent, Client)>,
    logs: PathBuf,
    pause: Pause,
    started: Instant,
    /// Seconds east of UTC for the logs' time of day.
    offset: i64,
    cues: UnboundedSender<Direction>,
    /// The last caption fully typed, from the stage.
    typed: tokio::sync::watch::Receiver<Typed>,
}

/// Seconds east of UTC from `SHOWCASE_UTC_OFFSET`, as `date +%z` prints it
/// (`+1100`, `-0700`); `None` unless it is a sign and four digits.
fn parse_offset(raw: &str) -> Option<i64> {
    let (sign, digits) = match raw.as_bytes().first()? {
        b'+' => (1, &raw[1..]),
        b'-' => (-1, &raw[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = digits[2..].parse().ok()?;
    (hours <= 23 && minutes <= 59).then_some(sign * (hours * 3600 + minutes * 60))
}

/// The offset for the logs, or 0 (UTC) with a warning when it is missing
/// or malformed.
fn utc_offset() -> Result<i64> {
    let raw = std::env::var("SHOWCASE_UTC_OFFSET").unwrap_or_default();
    if let Some(offset) = parse_offset(&raw) {
        return Ok(offset);
    }
    writeln!(
        std::io::stderr(),
        "board-drive-showcase: SHOWCASE_UTC_OFFSET {raw:?} is not +HHMM or -HHMM; the agents' logs use UTC"
    )?;
    Ok(0)
}

impl Play {
    /// Connects the four agents and empties their logs.
    async fn new(
        url: &str,
        cues: UnboundedSender<Direction>,
        typed: tokio::sync::watch::Receiver<Typed>,
    ) -> Result<Self> {
        let logs = PathBuf::from(
            std::env::var("SHOWCASE_LOG_DIR").map_err(|_| "SHOWCASE_LOG_DIR is not set")?,
        );
        let mut agents = Vec::new();
        for agent in [LAPTOP_CLAUDE, LAPTOP_OPENCODE, MAC_CLAUDE, MAC_CODEX] {
            File::create(logs.join(format!("{}.log", agent.key)))?;
            agents.push((agent, agent.connect(url).await?));
        }
        Ok(Self {
            agents,
            logs,
            pause: Pause::from_env(),
            started: Instant::now(),
            offset: utc_offset()?,
            cues,
            typed,
        })
    }

    /// Waits until caption `n` is fully typed and has stayed `hold` since:
    /// before the beat of cue `n + 1` (D-02), and at the end.
    async fn read(&self, n: usize, hold: Duration) -> Result<()> {
        let mut typed = self.typed.clone();
        let at = typed
            .wait_for(|(m, _)| *m >= n)
            .await
            .map_err(|_| "the browser stopped showing cues")?
            .1;
        tokio::time::sleep_until((at + hold).into()).await;
        Ok(())
    }

    /// Cue `n` (from 1) of [`CUES`], shown as soon as its card is ready.
    fn cue(&self, n: usize) -> Result<()> {
        self.cues
            .send(Direction::Cue(n))
            .map_err(|_| "the browser stopped taking cues".into())
    }

    fn client(&self, agent: Agent) -> Result<&Client> {
        self.agents
            .iter()
            .find(|(a, _)| a.key == agent.key)
            .map(|(_, c)| c)
            .ok_or_else(|| format!("{} is not connected", agent.key).into())
    }

    /// One beat by `agent`: a line on standard error, with the time since
    /// the start, and in the agent's log, with the local time of day.
    fn beat(&self, agent: Agent, what: &str) -> Result<()> {
        writeln!(
            std::io::stderr(),
            "board-drive-showcase {:>6.1}s: [{}] {what}",
            self.started.elapsed().as_secs_f64(),
            agent.key
        )?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let day = (now + self.offset).rem_euclid(86_400);
        let mut log = OpenOptions::new()
            .append(true)
            .open(self.logs.join(format!("{}.log", agent.key)))?;
        writeln!(
            log,
            "{:02}:{:02}:{:02} [{}] {what}",
            day / 3600,
            day / 60 % 60,
            day % 60,
            agent.key
        )?;
        Ok(())
    }

    async fn create(&self, agent: Agent, args: Value) -> Result<String> {
        drive::create(self.client(agent)?, args).await
    }

    /// Sets and removes front matter keys on `id`, with no status change.
    async fn front(&self, agent: Agent, id: &str, set: Value, remove: &[&str]) -> Result<()> {
        drive::front(self.client(agent)?, id, set, remove).await
    }

    /// As [`Play::front`], for a write that changes the status: `summary`
    /// is its reason, which the status workflow needs.
    async fn status(
        &self,
        agent: Agent,
        id: &str,
        set: Value,
        remove: &[&str],
        summary: &str,
    ) -> Result<()> {
        drive::front_with(self.client(agent)?, id, set, remove, Some(summary)).await
    }

    async fn append(&self, agent: Agent, id: &str, content: &str) -> Result<()> {
        drive::call(
            self.client(agent)?,
            "append_to_document",
            json!({"document_id": id, "content": content, "summary": "Showcase"}),
        )
        .await?;
        Ok(())
    }

    /// The beats B01 to B20, with three background beats by
    /// `laptop-opencode` after B04, B09 and B12. Every status change gives
    /// its reason, as the status workflow the showcase serves with needs,
    /// and the plan moves as the 0.7.1 builder and planner skills move it.
    async fn run(self) -> Result<()> {
        let idea = self.idea().await?;
        let (plan, other) = self.plan(&idea).await?;
        self.other_plan(&other).await?;
        self.build(&plan).await?;
        self.amend(&plan).await?;
        self.close(&idea, &plan, &other).await?;
        self.read(CUES.len(), HOLD).await?;
        self.cues
            .send(Direction::End)
            .map_err(|_| "the browser stopped taking cues")?;
        for (_, client) in self.agents {
            client.cancel().await?;
        }
        Ok(())
    }

    /// B01 to B03: the idea is drafted, put to you, and accepted.
    async fn idea(&self) -> Result<String> {
        let idea = self
            .create(
                MAC_CLAUDE,
                json!({
                    "project": "project-a", "type": "ideas", "status": "draft",
                    "title": IDEA_TITLE, "content": IDEA_BODY, "summary": "Idea draft",
                    "front_matter": {"architect_model": "claude opus 5.5/high"},
                }),
            )
            .await?;
        self.beat(MAC_CLAUDE, &format!("{idea} idea drafted: {IDEA_TITLE}"))?;
        self.cue(1)?;
        self.pause
            .wait(&format!("{idea} goes to review, waiting for your decision"))
            .await?;
        self.status(
            MAC_CLAUDE,
            &idea,
            json!({"status": "review", "attention": "Waiting for your decision"}),
            &[],
            "Put to you",
        )
        .await?;
        self.beat(
            MAC_CLAUDE,
            &format!("{idea} draft -> review, waiting for your decision"),
        )?;
        self.pause.wait(&format!("you accept {idea}")).await?;
        self.status(
            MAC_CLAUDE,
            &idea,
            json!({"status": "approved"}),
            &["attention"],
            "Accepted by you",
        )
        .await?;
        self.beat(MAC_CLAUDE, &format!("{idea} accepted: review -> approved"))?;
        self.pause.wait("laptop-claude plans it").await?;
        Ok(idea)
    }

    /// B04 to B07, with background after B04: the plan is drafted from the
    /// idea, put to you, and approved, while `mac-codex` drafts plan (3).
    /// Returns the two plans' IDs.
    async fn plan(&self, idea: &str) -> Result<(String, String)> {
        self.read(1, READ).await?;
        let plan = self
            .create(
                LAPTOP_CLAUDE,
                json!({
                    "project": "project-a", "type": "plans", "status": "draft",
                    "title": PLAN_TITLE, "content": PLAN_BODY,
                    "front_matter": {"source_ideas": [idea], "implementation_status": "not-started",
                                     "planner_model": "claude opus 5.5/high"},
                    "summary": "Draft delivery plan",
                }),
            )
            .await?;
        self.beat(
            LAPTOP_CLAUDE,
            &format!("{plan} plan drafted from {idea}: {PLAN_TITLE}"),
        )?;
        self.cue(2)?;
        self.pause
            .half("laptop-opencode updates the sync API spec")
            .await?;
        self.append(
            LAPTOP_OPENCODE,
            "PB-1",
            "\n## Cursor expiry\n\nA cursor stays valid for seven days; after that the device pulls everything again.\n",
        )
        .await?;
        self.beat(LAPTOP_OPENCODE, "PB-1 sync API spec: cursor expiry added")?;
        self.pause
            .half(&format!("{plan} goes to review, waiting for your approval"))
            .await?;
        self.status(
            LAPTOP_CLAUDE,
            &plan,
            json!({"status": "review", "attention": "Waiting for your approval"}),
            &[],
            "Put to you",
        )
        .await?;
        self.beat(
            LAPTOP_CLAUDE,
            &format!("{plan} draft -> review, waiting for your approval"),
        )?;
        self.pause
            .wait("mac-codex drafts a plan in project-b")
            .await?;
        self.read(2, READ).await?;
        let other = self
            .create(
                MAC_CODEX,
                json!({
                    "project": "project-b", "type": "plans", "status": "draft",
                    "title": OTHER_PLAN_TITLE, "content": OTHER_PLAN_BODY,
                    "front_matter": {"implementation_status": "not-started",
                                     "planner_model": "gpt 6.1 terra/low"},
                    "summary": "Draft delivery plan",
                }),
            )
            .await?;
        self.beat(
            MAC_CODEX,
            &format!("{other} plan drafted: {OTHER_PLAN_TITLE}"),
        )?;
        self.cue(3)?;
        self.pause.wait(&format!("you approve {plan}")).await?;
        self.status(
            LAPTOP_CLAUDE,
            &plan,
            json!({"status": "approved", "build_ready": true}),
            &["attention"],
            "Approved by you",
        )
        .await?;
        self.beat(
            LAPTOP_CLAUDE,
            &format!("{plan} approved: review -> approved"),
        )?;
        self.pause.wait(&format!("{other} goes to review")).await?;
        Ok((plan, other))
    }

    /// B08: plan (3) is put to you, and stays lit while plan (2) is built.
    async fn other_plan(&self, other: &str) -> Result<()> {
        self.status(
            MAC_CODEX,
            other,
            json!({"status": "review", "attention": "Waiting for your approval"}),
            &[],
            "Put to you",
        )
        .await?;
        self.beat(
            MAC_CODEX,
            &format!("{other} draft -> review, waiting for your approval"),
        )?;
        self.pause.wait("mac-claude starts building").await?;
        Ok(())
    }

    /// B09 to B14, with background after B09 and B12: the plan goes In
    /// Progress, is built from STEP-01 to STEP-05, and waits in Review.
    async fn build(&self, plan: &str) -> Result<()> {
        self.read(3, READ).await?;
        self.status(
            MAC_CLAUDE,
            plan,
            json!({
                "status": "in-progress",
                "implementation_status": "in-progress", "current_step": "STEP-01",
                "execution_branch": "feature/pa-2-offline-sync-for-field-notes",
            }),
            &[],
            "Start the build",
        )
        .await?;
        self.beat(
            MAC_CLAUDE,
            &format!(
                "{plan} build started: approved -> in-progress, STEP-01 {}",
                STEPS[0]
            ),
        )?;
        self.cue(4)?;
        self.pause
            .half("laptop-opencode picks up the retry issue")
            .await?;
        self.status(
            LAPTOP_OPENCODE,
            "PB-2",
            json!({"status": "review"}),
            &[],
            "Investigating",
        )
        .await?;
        self.beat(
            LAPTOP_OPENCODE,
            "PB-2 retry issue: draft -> review (investigating)",
        )?;
        for (n, title) in STEPS.iter().enumerate().skip(1) {
            self.pause.half(&format!("{plan} STEP-0{}", n + 1)).await?;
            self.append(MAC_CLAUDE, plan, &format!("| STEP-0{n} | completed |\n"))
                .await?;
            self.front(
                MAC_CLAUDE,
                plan,
                json!({"current_step": format!("STEP-0{}", n + 1)}),
                &[],
            )
            .await?;
            self.beat(
                MAC_CLAUDE,
                &format!("{plan} STEP-0{n} done, now STEP-0{}: {title}", n + 1),
            )?;
            if n + 1 == 4 {
                self.pause
                    .half("laptop-opencode updates the release checklist")
                    .await?;
                self.append(LAPTOP_OPENCODE, "PB-3", "- [ ] Rollback rehearsed\n")
                    .await?;
                self.beat(
                    LAPTOP_OPENCODE,
                    "PB-3 release checklist: rollback step added",
                )?;
            }
        }
        self.pause.wait(&format!("{plan} build completes")).await?;
        self.read(4, READ).await?;
        self.append(MAC_CLAUDE, plan, "| STEP-05 | completed |\n")
            .await?;
        self.status(
            MAC_CLAUDE,
            plan,
            json!({
                "status": "review", "implementation_status": "completed",
                "attention": "Build complete: waiting for your review",
            }),
            &["current_step"],
            "Build complete",
        )
        .await?;
        self.beat(
            MAC_CLAUDE,
            &format!("{plan} build complete: in-progress -> review, waiting for your review"),
        )?;
        self.cue(5)?;
        self.pause.wait("laptop-claude drafts amendment 01").await?;
        Ok(())
    }

    /// B15 to B18: you ask for one more change. `laptop-claude` drafts
    /// amendment 01 and you approve it, so the plan goes back to approved;
    /// `mac-claude` builds it (In Progress, fixing (01)) and the plan waits
    /// in Review again, built (01).
    async fn amend(&self, plan: &str) -> Result<()> {
        self.read(5, READ).await?;
        drive::call(
            self.client(LAPTOP_CLAUDE)?,
            "new_document_file",
            json!({
                "document_id": plan, "file": AMENDMENT_FILE, "content": AMENDMENT_BODY,
                "front_matter": {"status": "draft", "amendment": 1, "planner_model": "claude opus 5.5/high"},
                "summary": "Draft amendment 01",
            }),
        )
        .await?;
        self.front(
            LAPTOP_CLAUDE,
            plan,
            json!({"attention": "Amendment 01 waiting for your approval"}),
            &[],
        )
        .await?;
        self.beat(
            LAPTOP_CLAUDE,
            &format!("{plan} amendment 01 drafted: {AMENDMENT_FILE}, waiting for your approval"),
        )?;
        self.cue(6)?;
        self.pause.wait("you approve amendment 01").await?;
        drive::call(
            self.client(LAPTOP_CLAUDE)?,
            "change_document_front_matter",
            json!({
                "document_id": plan, "file": AMENDMENT_FILE,
                "set": {"status": "approved", "build_ready": true},
                "summary": "Amendment 01 approved by you",
            }),
        )
        .await?;
        self.status(
            LAPTOP_CLAUDE,
            plan,
            json!({"status": "approved"}),
            &["attention"],
            "Amendment 01 approved by you",
        )
        .await?;
        self.beat(
            LAPTOP_CLAUDE,
            &format!("{plan} amendment 01 approved: review -> approved"),
        )?;
        self.pause.wait("mac-claude builds amendment 01").await?;
        self.read(6, READ).await?;
        self.status(
            MAC_CLAUDE,
            plan,
            json!({
                "status": "in-progress", "implementation_status": "fixing",
                "amendment": 1, "current_step": "AMD01-01",
            }),
            &[],
            "Start amendment 01",
        )
        .await?;
        self.beat(
            MAC_CLAUDE,
            &format!("{plan} amendment 01 started: approved -> in-progress, fixing (01)"),
        )?;
        self.cue(7)?;
        self.pause.wait("amendment 01 is built").await?;
        self.read(7, READ).await?;
        self.status(
            MAC_CLAUDE,
            plan,
            json!({
                "status": "review", "implementation_status": "completed",
                "attention": "Amendment 01 built: waiting for your sign-off",
            }),
            &["current_step"],
            "Amendment 01 built",
        )
        .await?;
        self.beat(
            MAC_CLAUDE,
            &format!("{plan} amendment 01 built: in-progress -> review, waiting for your sign-off"),
        )?;
        self.cue(8)?;
        self.pause.wait("you sign it off").await?;
        Ok(())
    }

    /// B19 and B20: plan (2) and the idea are done; plan (3) is rejected.
    async fn close(&self, idea: &str, plan: &str, other: &str) -> Result<()> {
        self.read(8, READ).await?;
        self.status(
            LAPTOP_CLAUDE,
            plan,
            json!({"status": "done", "signed_off_by": "Joe Lee"}),
            &["attention"],
            "Signed off by you",
        )
        .await?;
        self.status(
            LAPTOP_CLAUDE,
            idea,
            json!({"status": "done"}),
            &[],
            "Signed off by you",
        )
        .await?;
        self.beat(
            LAPTOP_CLAUDE,
            &format!("{plan} signed off: review -> done, and {idea} done"),
        )?;
        self.cue(9)?;
        self.pause.wait(&format!("you reject {other}")).await?;
        self.status(
            MAC_CODEX,
            other,
            json!({"status": "rejected"}),
            &["attention"],
            "Rejected by you",
        )
        .await?;
        self.beat(MAC_CODEX, &format!("{other} rejected: review -> rejected"))?;
        Ok(())
    }
}
