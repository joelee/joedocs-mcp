//! Back and Forward on the pages that keep their filters in the address
//! (JD-178): the page shows what its address says, however early the button
//! is pressed.

use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use super::common::TestResult;
use super::webdriver::{Browser, Session};
use super::{Page, WAIT, ensure, in_browser, in_unwaited_browser};

/// The last bytes of a page that [`SlowServer`] can hold back.
const TAIL: usize = 12;

/// The server behind a connection that can turn slow: while it holds, a
/// page comes without its last bytes, so it shows but its deferred scripts
/// wait. One request a connection.
struct SlowServer {
    base: String,
    holds: watch::Sender<bool>,
}

impl SlowServer {
    async fn start(server: &str) -> TestResult<Self> {
        let behind = server.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let (holds, held) = watch::channel(false);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (behind, held) = (behind.clone(), held.clone());
                tokio::spawn(async move {
                    // A browser that goes away in the middle is no error.
                    let _ = pass_on(client, &behind, held).await;
                });
            }
        });
        Ok(Self { base, holds })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn hold(&self, on: bool) {
        self.holds.send_replace(on);
    }
}

/// Passes one GET request to `behind` and its reply back.
async fn pass_on(
    mut client: TcpStream,
    behind: &str,
    mut held: watch::Receiver<bool>,
) -> std::io::Result<()> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if client.read(&mut byte).await? == 0 {
            return Ok(());
        }
        request.push(byte[0]);
    }
    let request_lines: String = String::from_utf8_lossy(&request)
        .lines()
        .filter(|line| !line.is_empty() && !line.to_ascii_lowercase().starts_with("connection:"))
        .fold(String::new(), |lines, line| lines + line + "\r\n");
    let mut server = TcpStream::connect(behind).await?;
    server
        .write_all(format!("{request_lines}Connection: close\r\n\r\n").as_bytes())
        .await?;
    let mut reply = Vec::new();
    server.read_to_end(&mut reply).await?;
    let page = reply.trim_ascii_end().ends_with(b"</html>");
    let shown = if page {
        reply.len() - TAIL
    } else {
        reply.len()
    };
    client.write_all(&reply[..shown]).await?;
    client.flush().await?;
    if page {
        let _ = held.wait_for(|on| !on).await;
        client.write_all(&reply[shown..]).await?;
    }
    client.shutdown().await
}

/// A page with filters: its address, the control that changes one filter,
/// how it is used, and a script telling which of the two it shows.
struct FilterPage {
    /// The address opened: the first view.
    first: &'static str,
    /// What the second view's address holds.
    second: &'static str,
    /// Clicked for the second view, or typed into when `typed` is given.
    control: &'static str,
    typed: Option<&'static str>,
    /// Returns `first` or `second` by the filters, their chips and the
    /// results, all of them; anything else is a page in between.
    shows: &'static str,
}

/// Pills of the types: which are lit, their chip and the results.
macro_rules! typed_pills {
    ($prefix:literal, $rows:literal) => {
        concat!(
            "const lit = [...document.querySelectorAll('input[id^=\"",
            $prefix,
            "-type-\"]:checked')].map((i) => i.value).join();
             const chip = document.querySelector('[data-filter-chips] .fchip-text')?.textContent;
             const rows = document.querySelectorAll('",
            $rows,
            "').length;
             if (lit === 'notes' && chip === 'Types:notes' && rows === 1) { return 'first'; }
             return lit === 'specs,notes' && chip === 'Types:specs, notes' && rows === 2 ? 'second' : `${lit} ${chip} ${rows}`;"
        )
    };
}

const FILTER_PAGES: [FilterPage; 4] = [
    FilterPage {
        first: "/admin/search?type=notes&q=text",
        second: "type=specs,notes",
        control: "label[for=\"sf-type-specs\"]",
        typed: None,
        shows: typed_pills!("sf", "#results .hit-head"),
    },
    FilterPage {
        first: "/admin/documents?type=notes",
        second: "type=specs,notes",
        control: "label[for=\"df-type-specs\"]",
        typed: None,
        shows: typed_pills!("df", "#results tbody tr"),
    },
    FilterPage {
        first: "/admin/archive?type=notes",
        second: "type=specs,notes",
        control: "label[for=\"af-type-specs\"]",
        typed: None,
        shows: typed_pills!("af", "#results tbody tr"),
    },
    FilterPage {
        first: "/admin/audit?tool=new_document",
        second: "outcome=nothing",
        control: "#a-outcome",
        typed: Some("nothing"),
        shows: "const typed = document.getElementById('a-outcome').value;
                const rows = document.querySelectorAll('#results tbody tr').length;
                if (typed === '' && rows === 4) { return 'first'; }
                return typed === 'nothing' && rows === 0 ? 'second' : `${typed} ${rows}`;",
    },
];

/// A live and an archived document of two types.
async fn documents_of_two_types(page: &Page) -> TestResult<()> {
    for doc_type in ["notes", "specs"] {
        for title in ["Live", "Archived"] {
            page.server
                .mcp(
                    "new_document",
                    json!({
                        "project": "demo", "type": doc_type, "status": "draft",
                        "title": format!("{title} {doc_type}"), "content": "Text.\n",
                    }),
                )
                .await?;
        }
    }
    for id in ["DEMO-2", "DEMO-4"] {
        page.server
            .mcp(
                "archive_document",
                json!({ "document_id": id, "reason": "Old" }),
            )
            .await?;
    }
    Ok(())
}

/// Waits until the page shows `view` at the address of that view.
async fn shows(s: &Session, page: &FilterPage, view: &str, what: &str) -> TestResult<()> {
    let at_second = if view == "second" { "" } else { "!" };
    let script = format!(
        "if (!({at_second}decodeURIComponent(location.search).includes('{}'))) {{ return false; }}
         return (() => {{ {} }})() === '{view}';",
        page.second, page.shows
    );
    let shown = s
        .wait_across_pages(&format!("{} to show {what}", page.first), &script, WAIT)
        .await;
    if let Err(error) = shown {
        let place = s.run("return location.href;", &[]).await?;
        return Err(format!("{error}, at {place}").into());
    }
    Ok(())
}

/// Opens the first view and filters to the second.
async fn to_the_second_view(s: &Session, base: &str, page: &FilterPage) -> TestResult<()> {
    s.goto(&format!("{base}{}", page.first)).await?;
    shows(s, page, "first", "the first view").await?;
    // htmx listens a moment after the scripts have run.
    s.wait_across_pages(
        "htmx",
        "return document.readyState === 'complete' && document.querySelector('#results') !== null;",
        WAIT,
    )
    .await?;
    let control = s.find(page.control).await?;
    match page.typed {
        Some(text) => s.type_into(&control, text).await?,
        None => s.click(&control).await?,
    }
    shows(s, page, "second", "the second view").await
}

/// Back, Forward and a reload bring each filter page's view back.
async fn back_forward_and_a_reload(page: &Page) -> TestResult<()> {
    documents_of_two_types(page).await?;
    let s = &page.session;
    for filtered in &FILTER_PAGES {
        to_the_second_view(s, &page.server.url(""), filtered).await?;
        s.run("history.back();", &[]).await?;
        shows(s, filtered, "first", "the first view after Back").await?;
        s.run("history.forward();", &[]).await?;
        shows(s, filtered, "second", "the second view after Forward").await?;
        // Back during a reload is the browser's to settle (Firefox may keep
        // the reload), so this waits for the new page.
        s.run("window.before = true; location.reload();", &[])
            .await?;
        s.wait_across_pages(
            "the page to load again",
            "return window.before === undefined && document.readyState === 'complete';",
            WAIT,
        )
        .await?;
        shows(s, filtered, "second", "the second view after a reload").await?;
        s.run("history.back();", &[]).await?;
        shows(s, filtered, "first", "the first view after Back again").await?;
    }
    Ok(())
}

/// JD-178: Forward pressed while the page Back brought has not run its
/// scripts yet. Nothing listens then, and only the address changes; the
/// page must still come to show what its address says.
async fn forward_before_the_scripts_run(page: &Page) -> TestResult<()> {
    documents_of_two_types(page).await?;
    let slow = SlowServer::start(&page.server.url("")).await?;
    let s = &page.session;
    for filtered in &FILTER_PAGES {
        to_the_second_view(s, &slow.url(""), filtered).await?;
        slow.hold(true);
        s.run("history.back();", &[]).await?;
        let waiting = format!(
            "return document.readyState === 'loading'
               && document.querySelector('#results') !== null
               && !decodeURIComponent(location.search).includes('{}');",
            filtered.second
        );
        s.wait_across_pages("the first view without its scripts", &waiting, WAIT)
            .await?;
        s.run("history.forward();", &[]).await?;
        s.wait_across_pages(
            "the second view's address",
            &format!(
                "return decodeURIComponent(location.search).includes('{}');",
                filtered.second
            ),
            WAIT,
        )
        .await?;
        let state = s.run("return document.readyState;", &[]).await?;
        ensure(state == json!("loading"), || {
            format!("{}: Forward came too late, at {state}", filtered.first)
        })?;
        // A person's pause, then the rest of the page.
        tokio::time::sleep(Duration::from_millis(100)).await;
        slow.hold(false);
        shows(s, filtered, "second", "the second view, scripts late").await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_back_forward_and_a_reload_bring_the_filters_back() -> TestResult<()> {
    in_browser(Browser::Chrome, "back-filters", back_forward_and_a_reload).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_back_forward_and_a_reload_bring_the_filters_back() -> TestResult<()> {
    in_browser(Browser::Firefox, "back-filters", back_forward_and_a_reload).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_forward_before_the_scripts_run_still_shows_its_page() -> TestResult<()> {
    in_unwaited_browser(
        Browser::Chrome,
        "back-early",
        forward_before_the_scripts_run,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_forward_before_the_scripts_run_still_shows_its_page() -> TestResult<()> {
    in_unwaited_browser(
        Browser::Firefox,
        "back-early",
        forward_before_the_scripts_run,
    )
    .await
}
