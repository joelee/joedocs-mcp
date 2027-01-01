//! Answering a document's questions on its page (JD-179 STEP-10): by
//! keyboard and by pointer, on a computer's width and a phone's, in one
//! browser and the next, with the connection gone, and while the document
//! changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::common::TestResult;
use super::webdriver::{
    ARROW_DOWN, ARROW_LEFT, Browser, CONTROL, Driver, ENTER, ESCAPE, SHIFT, SPACE, Session,
};
use super::{Page, TAB, WAIT, ensure, in_browser, sign_in_as_a_user, sign_in_with_secret};

/// The questions of the mock-up's sample, without its mistakes.
fn sample() -> &'static str {
    let sample = include_str!("../fixtures/questions/sample.md");
    let end = sample.find("## What a mistake looks like");
    &sample[..end.unwrap_or(sample.len())]
}

pub(super) const WIDE: (u32, u32) = (1280, 1000);
pub(super) const PHONE: (u32, u32) = (390, 844);

/// A time an answer was given that is later than any, which counts as now.
pub(super) const NOW: i64 = 9_000_000_000_000;

/// A document of two questions, the second needed.
pub(super) const TWO: &str = "Which one? <!-- ua:D-1 select:Red,Green default:Green -->\n\nWhat else? <!-- ua:D-2 required -->\n";

pub(super) async fn open_document(page: &Page, id: &str) -> TestResult<()> {
    page.goto(&format!("/admin/documents/{id}")).await
}

/// The ID of the question the panel shows, or an empty string.
const OPEN: &str = "const p = document.querySelector('[data-ua-panel]'); return p && !p.hidden ? p.querySelector('[data-ua-form]:not([hidden])').dataset.uaForm : '';";

pub(super) async fn text(s: &Session, script: &str) -> TestResult<String> {
    let value = s.run(script, &[]).await?;
    Ok(value.as_str().unwrap_or_default().to_owned())
}

/// The words of the first element that matches `css`, or an empty string.
pub(super) async fn words(s: &Session, css: &str) -> TestResult<String> {
    text(
        s,
        &format!(
            "return (document.querySelector({}) || {{ textContent: '' }}).textContent.replace(/\\s+/g, ' ').trim();",
            json!(css)
        ),
    )
    .await
}

/// Waits until the words of the first `css` hold `said`.
pub(super) async fn wait_words(s: &Session, css: &str, said: &str) -> TestResult<()> {
    let script = format!(
        "return (document.querySelector({})?.textContent || '').replace(/\\s+/g, ' ').includes({});",
        json!(css),
        json!(said)
    );
    match s.wait_for(said, &script, WAIT).await {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("{error}; {css} says {:?}", words(s, css).await?).into()),
    }
}

pub(super) async fn wait_open(s: &Session, id: &str) -> TestResult<()> {
    let is = OPEN.replace("return ", "const open = ") + &format!(" return open === '{id}';");
    s.wait_for(&format!("question {id} in the panel"), &is, WAIT)
        .await?;
    Ok(())
}

async fn write(s: &Session, text: &str) -> TestResult<()> {
    for key in text.chars() {
        s.press(&key.to_string()).await?;
    }
    Ok(())
}

/// Until the server has every answer.
async fn wait_saved(s: &Session) -> TestResult<()> {
    s.wait_for(
        "every answer to be saved",
        "return !Object.keys(localStorage).some((key) => key.startsWith('joedocs-answers:'));",
        WAIT,
    )
    .await?;
    Ok(())
}

/// The answers of the last comment on `id`, by question.
pub(super) async fn last_sent(page: &Page, id: &str) -> TestResult<Value> {
    let listed = page
        .server
        .mcp("list_comments", json!({ "document_id": id }))
        .await?;
    listed["comments"]
        .as_array()
        .and_then(|comments| comments.last())
        .cloned()
        .ok_or_else(|| format!("no comment in {listed}").into())
}

/// Presses Tab until the focus is on an element that matches `css`.
pub(super) async fn tab_to(s: &Session, css: &str) -> TestResult<()> {
    let there = format!("return document.activeElement.matches({});", json!(css));
    for _ in 0..80 {
        if s.run(&there, &[]).await? == json!(true) {
            return Ok(());
        }
        s.press(TAB).await?;
    }
    Err(format!("Tab never came to {css}").into())
}

/// How the keyboard answers each question of the sample, before Next.
enum Keys {
    /// The suggestion, as it is.
    Next,
    /// These keys.
    Press(&'static [&'static str]),
    /// This text, in a field of several lines.
    Write(&'static str),
    /// Other, the choice before the first, with this text.
    Other(&'static str),
}

const BY_KEYBOARD: [(&str, Keys, &str); 19] = [
    ("D-01", Keys::Next, "Blue"),
    ("D-02", Keys::Press(&[SPACE, ARROW_DOWN]), "Monthly"),
    ("D-03", Keys::Press(&[SPACE]), "yes"),
    ("D-04", Keys::Next, "yes"),
    ("D-05", Keys::Write("JoeDocs"), "JoeDocs"),
    ("D-06", Keys::Next, "30"),
    ("D-07", Keys::Press(&[ARROW_DOWN]), "Loud"),
    ("D-08", Keys::Press(&[SPACE]), "On the icon"),
    ("D-09", Keys::Write(""), "09:00"),
    ("D-10", Keys::Press(&[SPACE]), "yes"),
    ("D-11", Keys::Press(&[SPACE, ARROW_DOWN]), "no"),
    ("D-12", Keys::Next, "yes"),
    ("D-13", Keys::Next, "Weekly"),
    ("D-14", Keys::Other("Mine"), "Mine"),
    ("D-15", Keys::Press(&["2"]), "162"),
    ("D-16", Keys::Next, "The short one"),
    ("D-17", Keys::Press(&[SPACE]), "yes"),
    ("D-18", Keys::Press(&[SPACE, ARROW_DOWN]), "/guide"),
    ("D-19", Keys::Write("Nothing."), "Nothing."),
];

/// The keyboard alone answers all nineteen questions and submits them.
async fn answer_by_keyboard(page: &Page, size: (u32, u32)) -> TestResult<()> {
    let s = &page.session;
    s.window_size(size.0, size.1).await?;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", sample()).await?;
    open_document(page, &id).await?;
    wait_words(s, "[data-ua-top]", "19 questions for you.").await?;
    tab_to(s, "[data-ua-top] [data-ua-act]").await?;
    s.press(ENTER).await?;
    for (question, keys, _) in &BY_KEYBOARD {
        wait_open(s, question).await?;
        let several = match keys {
            Keys::Next => false,
            Keys::Press(keys) => {
                for key in *keys {
                    if *key == "2" {
                        s.press(super::webdriver::END).await?;
                    }
                    s.press(key).await?;
                }
                false
            }
            Keys::Write(text) => {
                write(s, text).await?;
                true
            }
            Keys::Other(text) => {
                s.press(ARROW_LEFT).await?;
                s.wait_for(
                    "the field of Other to have the focus",
                    "return document.activeElement.name === 'own';",
                    WAIT,
                )
                .await?;
                write(s, text).await?;
                false
            }
        };
        if several {
            s.press_with(CONTROL, ENTER).await?;
        } else {
            s.press(ENTER).await?;
        }
    }
    // Finish opened the check, with its one button to send in focus.
    s.wait_for(
        "the check before sending",
        "return document.querySelector('[data-ua-check]').open && document.activeElement.type === 'submit';",
        WAIT,
    )
    .await?;
    let check = words(s, "[data-ua-check]").await?;
    ensure(
        check.contains("Your answers (19)") && !check.contains("Suggestions you have not"),
        || format!("the check says {check}"),
    )?;
    s.press(ENTER).await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let focus = text(s, "return document.activeElement.textContent;").await?;
    ensure(focus == format!("{id}-1"), || {
        format!("after sending, the focus is on {focus:?}")
    })?;
    let sent = last_sent(page, &id).await?;
    for (question, _, answer) in &BY_KEYBOARD {
        let said = sent["answers"]["questions"]
            .as_array()
            .and_then(|all| all.iter().find(|one| one["id"] == *question));
        ensure(said.is_some_and(|one| one["answer"] == *answer), || {
            format!("{question}: {answer:?} is not in {sent}")
        })?;
    }
    Ok(())
}

/// Clicks the first `css` with the pointer.
pub(super) async fn point(s: &Session, css: &str) -> TestResult<()> {
    s.run(
        "document.querySelector(arguments[0]).scrollIntoView({ block: 'nearest', behavior: 'instant' });",
        &[json!(css)],
    )
    .await?;
    s.pointer_click(&s.find(css).await?).await
}

/// In the open form.
fn in_form(css: &str) -> String {
    format!("[data-ua-form]:not([hidden]) {css}")
}

async fn choose(s: &Session, value: &str) -> TestResult<()> {
    point(
        s,
        &in_form(&format!(".ua-choice:has([value=\"{value}\"]) span")),
    )
    .await
}

async fn next(s: &Session) -> TestResult<()> {
    point(s, &in_form("[type=submit]")).await
}

/// Clicks the control behind question `id`, and checks that the panel does
/// not cover the question.
async fn open_by_pointer(s: &Session, id: &str) -> TestResult<()> {
    s.run(
        "document.querySelector(`.markdown [data-ua=\"${arguments[0]}\"]`).scrollIntoView({ block: 'center', behavior: 'instant' });",
        &[json!(id)],
    )
    .await?;
    // The panel of another question may be over this one's control.
    if !text(s, OPEN).await?.is_empty() {
        s.press(ESCAPE).await?;
        wait_open(s, "").await?;
    }
    s.pointer_click(&s.find(&format!(".markdown [data-ua=\"{id}\"]")).await?)
        .await?;
    wait_open(s, id).await?;
    let covered = s
        .run(
            "const panel = document.querySelector('[data-ua-panel]').getBoundingClientRect();
             const asked = [...document.querySelectorAll('.markdown .ua-now')];
             const seen = asked.map((el) => el.getBoundingClientRect());
             const over = (r) => r.right > panel.left + 1 && r.left < panel.right - 1 && r.bottom > panel.top + 1 && r.top < panel.bottom - 1;
             const top = document.querySelector('.topbar').getBoundingClientRect().bottom;
             return !asked.length || over(seen[0]) || seen[0].top < top - 5 ? JSON.stringify({ panel, seen, top }) : '';",
            &[],
        )
        .await?;
    ensure(covered == json!(""), || {
        format!("the panel covers {id}: {covered}")
    })?;
    // Nothing lies over Next.
    let over = text(
        s,
        "const next = document.querySelector('[data-ua-form]:not([hidden]) [type=submit]');
         const box = next.getBoundingClientRect();
         const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
         return next.contains(hit) ? '' : hit?.outerHTML.slice(0, 200) || 'outside the window';",
    )
    .await?;
    ensure(over.is_empty(), || format!("over Next of {id}: {over}"))
}

/// The pointer answers some of the questions in any order; what is sent as
/// feedback is what the check showed, in its groups.
async fn answer_by_pointer(page: &Page, size: (u32, u32)) -> TestResult<()> {
    let s = &page.session;
    s.window_size(size.0, size.1).await?;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", sample()).await?;
    open_document(page, &id).await?;
    // Every question opens from its own control, and stays in sight.
    for n in 1..=19 {
        open_by_pointer(s, &format!("D-{n:02}")).await?;
    }
    ensure(
        text(
            s,
            "return String(document.querySelector('[data-ua-bar]').hidden);",
        )
        .await?
            == "true",
        || "looking at the questions answered one".to_owned(),
    )?;
    // A choice, then Next.
    open_by_pointer(s, "D-02").await?;
    choose(s, "Never").await?;
    wait_words(s, ".markdown [data-ua=\"D-02\"]", "✓ Never").await?;
    wait_words(s, "[data-ua-tally]", "1 of 19").await?;
    next(s).await?;
    wait_open(s, "D-03").await?;
    // A tap on the suggestion, selected already, is a choice.
    open_by_pointer(s, "D-01").await?;
    choose(s, "Blue").await?;
    wait_words(s, ".markdown [data-ua=\"D-01\"]", "✓ Blue").await?;
    // Other, and a comment.
    open_by_pointer(s, "D-08").await?;
    point(s, &in_form("[data-ua-other]")).await?;
    write(s, "On the <b>roof</b>").await?;
    point(s, &in_form(".ua-note summary")).await?;
    point(s, &in_form("[name=comment]")).await?;
    write(s, "Ask Ada.").await?;
    wait_words(s, ".markdown [data-ua=\"D-08\"]", "✓ On the <b>roof</b>").await?;
    wait_saved(s).await?;
    point(s, &in_form(".ua-close")).await?;
    wait_open(s, "").await?;
    let focus = text(s, "return document.activeElement.dataset.ua || '';").await?;
    ensure(focus == "D-08", || format!("the focus went to {focus:?}"))?;

    // The bar goes on to what is open; Submit shows what is missing.
    point(s, "[data-ua-act=unanswered]").await?;
    wait_open(s, "D-03").await?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    s.wait_for(
        "the check before sending",
        "return document.querySelector('[data-ua-check]').open;",
        WAIT,
    )
    .await?;
    let check = words(s, "[data-ua-check]").await?;
    for said in [
        "Your answers (3)",
        "Suggestions you have not confirmed (8)",
        "Left without an answer (8)",
        "Still needed: D-03, D-18.",
        "On the <b>roof</b>",
        "Comment: Ask Ada.",
    ] {
        ensure(check.contains(said), || format!("no {said:?} in {check}"))?;
    }
    // From the check to a question, and back.
    point(s, "[data-ua-check] .dialog-actions [data-ua-act=change]").await?;
    wait_open(s, "D-03").await?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    s.wait_for(
        "the check again",
        "return document.querySelector('[data-ua-check]').open;",
        WAIT,
    )
    .await?;
    point(s, "[data-ua-check] [data-ua-act=feedback]").await?;
    wait_words(s, "[data-ua-top]", "You sent feedback as").await?;
    let sent = last_sent(page, &id).await?;
    ensure(sent["answers"]["status"] == "feedback", || {
        format!("sent as {sent}")
    })?;
    // The comments' tab counts it.
    let tab = words(s, "nav.tabs a[href$=\"/comments\"]").await?;
    ensure(tab == "Comments (1)", || format!("the tab says {tab}"))
}

/// Half the answers in one browser, the rest in another of the same person.
async fn go_on_in_another_browser(page: &Page, browser: Browser) -> TestResult<()> {
    let s = &page.session;
    let secret = sign_in_with_secret(page, "alice").await?;
    let id = page.server.new_document("Asks", sample()).await?;
    open_document(page, &id).await?;
    for n in 1..=9 {
        s.run(
            "document.querySelector(`.markdown [data-ua=\"${arguments[0]}\"]`).click();",
            &[json!(format!("D-{n:02}"))],
        )
        .await?;
        s.run(
            "const form = document.querySelector('[data-ua-form]:not([hidden])');
             const choice = form.querySelector('[name=answer]');
             if (choice) { choice.click(); } else {
               const field = form.querySelector('[name=text]');
               field.value ||= '7';
               field.dispatchEvent(new Event('input', { bubbles: true }));
             }",
            &[],
        )
        .await?;
    }
    wait_saved(s).await?;

    let driver = Driver::start(browser).await?;
    let other = driver.session().await?;
    other.window_size(PHONE.0, PHONE.1).await?;
    other.goto(&page.server.url("/admin/login")).await?;
    other
        .type_into(&other.find("#user").await?, "alice")
        .await?;
    other
        .type_into(
            &other.find("#password").await?,
            "correct horse battery staple",
        )
        .await?;
    // The code after the one that signed in the first browser.
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let code = joedocs::totp::code(&secret, joedocs::totp::step_at(now) + 1);
    other
        .type_into(&other.find("#user-code").await?, &code)
        .await?;
    other.press(ENTER).await?;
    other
        .wait_across_pages(
            "the Overview in the second browser",
            "return location.pathname === '/admin/' && document.readyState === 'complete';",
            WAIT,
        )
        .await?;
    other
        .goto(&page.server.url(&format!("/admin/documents/{id}")))
        .await?;
    wait_words(&other, "[data-ua-tally]", "9 of 19").await?;
    wait_words(&other, ".markdown [data-ua=\"D-02\"]", "✓ Weekly").await?;
    // A newer answer there, and the rest.
    other
        .run(
            "for (const form of document.querySelectorAll('[data-ua-form]')) {
               const place = Number(form.dataset.uaForm.slice(2));
               if (place === 2) { form.querySelector('[value=Never]').click(); }
               if (place > 9) {
                 const choice = form.querySelector('[name=answer]');
                 if (choice) { choice.click(); } else {
                   const field = form.querySelector('[name=text]');
                   field.value ||= '7';
                   field.dispatchEvent(new Event('input', { bubbles: true }));
                 }
               }
             }",
            &[],
        )
        .await?;
    wait_words(&other, "[data-ua-tally]", "19 of 19").await?;
    wait_saved(&other).await?;

    // The first browser sees them once it is looked at again.
    s.run("window.dispatchEvent(new Event('focus'));", &[])
        .await?;
    wait_words(s, "[data-ua-tally]", "19 of 19").await?;
    wait_words(s, ".markdown [data-ua=\"D-02\"]", "✓ Never").await?;
    s.run(
        "document.querySelector('[data-ua-bar] [data-ua-act=check]').click();",
        &[],
    )
    .await?;
    wait_words(s, "[data-ua-check]", "Your answers (19)").await?;
    s.run(
        "document.querySelector('[data-ua-check] [type=submit]').click();",
        &[],
    )
    .await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    // And the second one that they are sent.
    other
        .run("window.dispatchEvent(new Event('focus'));", &[])
        .await?;
    wait_words(&other, "[data-ua-top]", "You submitted your answers as").await
}

/// Refuses every request to the answers as a lost connection does, until
/// `window.joedocsOnline()`.
const OFFLINE: &str = "
const real = window.fetch;
window.joedocsOnline = () => { window.fetch = real; };
window.fetch = (...args) => (String(args[0]).includes('/answers') ? Promise.reject(new TypeError('offline')) : real(...args));
";

/// Without a connection the browser keeps the answers and says so; nothing
/// is sent; and they are saved when it is back, after a reload too.
async fn answer_without_a_connection(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    open_document(page, &id).await?;
    s.run(OFFLINE, &[]).await?;
    s.click(&s.find(".markdown [data-ua=\"D-1\"]").await?)
        .await?;
    choose(s, "Red").await?;
    wait_words(
        s,
        &in_form("[data-ua-saved]"),
        "Not saved yet, trying again",
    )
    .await?;
    ensure(
        words(s, "[data-ua-unsaved]:not([hidden])").await? == "not saved",
        || "the bar does not say it".to_owned(),
    )?;
    ensure(
        words(s, "#live-region").await? == "Not saved yet, trying again",
        || "a screen reader is not told".to_owned(),
    )?;
    next(s).await?;
    wait_open(s, "D-2").await?;
    write(s, "Tea").await?;
    s.press_with(CONTROL, ENTER).await?;
    wait_words(
        s,
        "[data-ua-alert]:not([hidden])",
        "Not sent: the server does not answer.",
    )
    .await?;
    s.press(ESCAPE).await?;

    // Back while the page is open: it tries again by itself.
    s.run("window.joedocsOnline();", &[]).await?;
    wait_saved(s).await?;
    s.wait_for(
        "the bar to have nothing unsaved",
        "return document.querySelector('[data-ua-unsaved]').hidden;",
        WAIT,
    )
    .await?;

    // Gone again, and the page is left: the next one has what it kept.
    s.run(OFFLINE, &[]).await?;
    s.click(&s.find(".markdown [data-ua=\"D-2\"]").await?)
        .await?;
    write(s, " and cake").await?;
    wait_words(s, &in_form("[data-ua-saved]"), "Not saved yet").await?;
    open_document(page, &id).await?;
    wait_saved(s).await?;
    wait_words(s, "[data-ua-side]", "D-2 Tea and cake").await?;
    wait_words(s, "[data-ua-side]", "D-1 Red").await?;

    // Signing out leaves nothing of them in the browser.
    s.run(OFFLINE, &[]).await?;
    s.click(&s.find(".markdown [data-ua=\"D-2\"]").await?)
        .await?;
    write(s, "!").await?;
    wait_words(s, &in_form("[data-ua-saved]"), "Not saved yet").await?;
    s.run(
        "document.querySelector('form[action=\"/admin/logout\"] button').click();",
        &[],
    )
    .await?;
    s.wait_across_pages(
        "nothing kept after signing out",
        "return location.pathname === '/admin/login' && !Object.keys(localStorage).some((key) => key.startsWith('joedocs-answers:'));",
        WAIT,
    )
    .await?;
    Ok(())
}

/// The question of a file, and of another one that takes its path.
const SHIP: &str = "Ship it? <!-- ua:S-1 select:Yes,No required -->\n";

/// A document whose file `item` asks [`SHIP`], open at that file.
async fn asks_in_a_file(page: &Page) -> TestResult<String> {
    let id = page.server.new_document("Files", "Nothing here.\n").await?;
    let item =
        json!({ "document_id": id, "expected_revision": 1, "file": "item", "content": SHIP });
    page.server.mcp("new_document_file", item).await?;
    open_file(page, &id, "item").await?;
    page.session.run(COUNT_SWAPS, &[]).await?;
    Ok(id)
}

async fn open_file(page: &Page, id: &str, file: &str) -> TestResult<()> {
    page.goto(&format!("/admin/documents/{id}?file={file}"))
        .await
}

/// `item` is `first` from now on.
async fn rename_item(page: &Page, id: &str) -> TestResult<()> {
    let renamed =
        json!({ "document_id": id, "expected_revision": 2, "file": "item", "new_file": "first" });
    page.server.mcp("rename_document", renamed).await?;
    Ok(())
}

/// Another `item`, which asks the same.
async fn another_item(page: &Page, id: &str) -> TestResult<()> {
    let item =
        json!({ "document_id": id, "expected_revision": 3, "file": "item", "content": SHIP });
    page.server.mcp("new_document_file", item).await?;
    Ok(())
}

/// Answers S-1 of the page with `answer`.
async fn ship(s: &Session, answer: &str) -> TestResult<()> {
    let click = "document.querySelector(`[data-ua-form=\"S-1\"] [value=${arguments[0]}]`).click();";
    s.run(click, &[json!(answer)]).await?;
    Ok(())
}

/// What the server has for S-1 in `first` and in `item`.
async fn shipped(s: &Session, id: &str) -> TestResult<Value> {
    let read = "const [id] = arguments; const of = (file) => fetch(`/admin/documents/${id}/answers?file=${file}`).then((reply) => reply.json()).then((form) => form.questions[0].answer); return Promise.all(['first', 'item'].map(of));";
    s.run(read, &[json!(id)]).await
}

/// Waits until the server has those two answers to S-1.
async fn wait_shipped(s: &Session, id: &str, both: [&str; 2]) -> TestResult<()> {
    let mut has = json!(null);
    for _ in 0..50 {
        has = shipped(s, id).await?;
        if has == json!(both) {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(format!("the server has {has} in first and item, not {both:?}").into())
}

const SHIP_BUTTON: &str = ".markdown [data-ua=\"S-1\"]";

/// JD-179 AMD02-AC-01: an answer kept without a connection is for the file
/// it was given to, when that moved away and another one took its path.
async fn a_draft_waits_for_its_file(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = asks_in_a_file(page).await?;
    s.run(OFFLINE, &[]).await?;
    ship(s, "Yes").await?;
    wait_words(s, "[data-ua-unsaved]", "not saved").await?;
    open_document(page, &id).await?;
    rename_item(page, &id).await?;
    another_item(page, &id).await?;

    open_file(page, &id, "item").await?;
    let says = words(s, SHIP_BUTTON).await?;
    ensure(says == "Answer", || format!("the new file says {says:?}"))?;
    ship(s, "No").await?;
    wait_shipped(s, &id, ["", "No"]).await?;

    open_file(page, &id, "first").await?;
    wait_words(s, SHIP_BUTTON, "✓ Yes").await?;
    wait_saved(s).await?;
    wait_shipped(s, &id, ["Yes", "No"]).await?;
    for (file, says) in [("item", "✓ No"), ("first", "✓ Yes")] {
        open_file(page, &id, file).await?;
        wait_words(s, SHIP_BUTTON, says).await?;
    }
    Ok(())
}

/// The same, with the page open all the while: it comes to show the new
/// file, and nothing of the old one stays in it.
async fn an_open_page_comes_to_show_another_file(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = asks_in_a_file(page).await?;
    s.run(OFFLINE, &[]).await?;
    ship(s, "Yes").await?;
    wait_words(s, "[data-ua-unsaved]", "not saved").await?;
    // The page waits with the update, so that it never sees the file gone.
    s.run(SELECT, &[]).await?;
    rename_item(page, &id).await?;
    another_item(page, &id).await?;
    s.run(UNSELECT, &[]).await?;
    wait_swaps(s, 1).await?;
    wait_words(s, SHIP_BUTTON, "Answer").await?;
    wait_words(s, ".doc-head [role=status]", "S-1").await?;
    s.run("window.joedocsOnline();", &[]).await?;
    ship(s, "No").await?;
    wait_shipped(s, &id, ["", "No"]).await?;
    wait_words(s, SHIP_BUTTON, "✓ No").await?;

    open_file(page, &id, "first").await?;
    wait_words(s, SHIP_BUTTON, "✓ Yes").await?;
    wait_saved(s).await?;
    wait_shipped(s, &id, ["Yes", "No"]).await
}

const SELECT: &str = "getSelection().selectAllChildren(document.querySelector('.markdown'));";
const UNSELECT: &str = "getSelection().removeAllRanges();";

/// Holds the first save, and then the reply to it, until
/// `window.joedocsStep()`; `window.joedocsAt` says where it is.
const IN_STEPS: &str = "
const real = window.fetch;
let go = null;
window.joedocsStep = () => go();
window.fetch = async (...args) => {
  if (args[1]?.method !== 'POST' || window.joedocsAt) { return real(...args); }
  window.joedocsAt = 'asked';
  await new Promise((next) => { go = next; });
  const reply = await real(...args);
  window.joedocsAt = 'replied';
  await new Promise((next) => { go = next; });
  window.joedocsAt = 'done';
  return reply;
};";

async fn wait_at(s: &Session, at: &str) -> TestResult<()> {
    let is = format!("return window.joedocsAt === '{at}';");
    s.wait_for(&format!("the save to be {at}"), &is, WAIT)
        .await?;
    Ok(())
}

/// JD-179 AMD02-AC-02: the reply about a file that was renamed arrives when
/// the page shows the new one at its path.
async fn a_reply_about_another_file_changes_nothing(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = asks_in_a_file(page).await?;
    s.run(IN_STEPS, &[]).await?;
    ship(s, "Yes").await?;
    wait_at(s, "asked").await?;
    s.run(SELECT, &[]).await?;
    rename_item(page, &id).await?;
    another_item(page, &id).await?;
    s.run("window.joedocsStep();", &[]).await?;
    wait_at(s, "replied").await?;
    s.run(UNSELECT, &[]).await?;
    wait_swaps(s, 1).await?;
    s.run("window.joedocsStep();", &[]).await?;
    wait_at(s, "done").await?;
    wait_shipped(s, &id, ["Yes", ""]).await?;
    let says = words(s, SHIP_BUTTON).await?;
    ensure(says == "Answer", || format!("the new file says {says:?}"))?;
    ship(s, "No").await?;
    wait_shipped(s, &id, ["Yes", "No"]).await?;
    let file = text(
        s,
        "return document.querySelector('[data-ua-parts]').dataset.file;",
    )
    .await?;
    ensure(file == "item", || format!("the panel is for {file:?}"))?;
    // The browser keeps nothing that the server has.
    wait_saved(s).await
}

/// A page that saw its file go away still shows that file, and is about it
/// under its new name, whatever else comes to its path; the check before
/// sending too.
async fn a_page_left_behind_answers_its_own_file(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = asks_in_a_file(page).await?;
    ship(s, "Yes").await?;
    wait_saved(s).await?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    wait_words(s, "[data-ua-check][open]", "Your answers (1)").await?;
    rename_item(page, &id).await?;
    another_item(page, &id).await?;
    s.run(
        "window.joedocsLooked = 0;
         new PerformanceObserver((seen) => { window.joedocsLooked += seen.getEntries().filter((one) => one.name.includes('/answers')).length; }).observe({ type: 'resource' });
         window.dispatchEvent(new Event('focus'));",
        &[],
    )
    .await?;
    s.wait_for("the form", "return window.joedocsLooked > 0;", WAIT)
        .await?;
    // It was checked under the old name.
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(
        s,
        "[data-ua-alert]:not([hidden])",
        "a question or an answer changed since you checked them",
    )
    .await?;
    point(s, "[data-ua-check] [type=submit]").await?;
    // What the page says at the top goes at once: with the check closed, it
    // takes in the revision that waited, and shows the other file.
    wait_words(s, "nav.tabs", "Comments (1)").await?;
    let sent = last_sent(page, &id).await?;
    ensure(sent["answers"]["file"] == "first", || {
        format!("sent {sent}")
    })
}

/// JD-179 AMD02-AC-03: a link that leads somewhere since the question was
/// answered, with the answer still in the browser, asks for another look,
/// after a reload and in a page that stayed open; Next keeps the answer.
async fn a_link_leads_elsewhere_before_the_first_save(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    for (guide, reload) in [("First guide", false), ("Second guide", true)] {
        let asks = format!(
            "Follow [[{guide}]]? <!-- ua:D-1 select:Red,Green -->\n\nWhat else? <!-- ua:D-2 -->\n"
        );
        let id = page.server.new_document("Asks", &asks).await?;
        open_document(page, &id).await?;
        s.run(OFFLINE, &[]).await?;
        s.click(&s.find(".markdown [data-ua=\"D-1\"]").await?)
            .await?;
        choose(s, "Red").await?;
        wait_words(s, &in_form("[data-ua-saved]"), "Not saved yet").await?;
        page.server.new_document(guide, "Text.\n").await?;
        if reload {
            open_document(page, &id).await?;
        } else {
            s.run("window.joedocsOnline();", &[]).await?;
        }
        wait_words(s, ".markdown [data-ua=\"D-1\"]", "Look again: Red").await?;
        wait_saved(s).await?;
        if reload {
            s.click(&s.find(".markdown [data-ua=\"D-1\"]").await?)
                .await?;
        }
        wait_words(s, &in_form(".ua-stale"), "This question changed").await?;
        let link = "return document.querySelector('[data-ua-form=\"D-1\"] .ua-question a')?.textContent || '';";
        s.wait_for(
            "the link as it is now",
            &format!("{} === {};", link.trim_end_matches(';'), json!(guide)),
            WAIT,
        )
        .await?;
        next(s).await?;
        wait_words(s, ".markdown [data-ua=\"D-1\"]", "✓ Red").await?;
        wait_saved(s).await?;
        open_document(page, &id).await?;
        wait_words(s, ".markdown [data-ua=\"D-1\"]", "✓ Red").await?;
    }
    Ok(())
}

/// Empties the field of question `id` as a person does.
async fn empty(s: &Session, id: &str) -> TestResult<()> {
    s.run(
        "const field = document.querySelector(`[data-ua-form=\"${arguments[0]}\"] [name=text]`);
         field.value = '';
         field.dispatchEvent(new Event('input', { bubbles: true }));",
        &[json!(id)],
    )
    .await?;
    Ok(())
}

/// JD-179 AMD03-AC-02: a suggestion emptied in the browser before its
/// question's link led elsewhere stays away, in a page that stayed open and
/// after a reload: the question asks for another look, and can be left
/// without an answer.
async fn an_emptied_suggestion_stays_away(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let button = ".markdown [data-ua=\"D-1\"]";
    for (guide, reload) in [("First guide", false), ("Second guide", true)] {
        let asks = format!(
            "How long, by [[{guide}]]? <!-- ua:D-1 default:Long -->\n\nWhat else? <!-- ua:D-2 -->\n"
        );
        let id = page.server.new_document("Asks", &asks).await?;
        open_document(page, &id).await?;
        s.run(OFFLINE, &[]).await?;
        open_by_pointer(s, "D-1").await?;
        empty(s, "D-1").await?;
        wait_words(s, &in_form("[data-ua-saved]"), "Not saved yet").await?;
        page.server.new_document(guide, "Text.\n").await?;
        if reload {
            open_document(page, &id).await?;
        } else {
            s.run("window.joedocsOnline();", &[]).await?;
        }
        wait_words(s, button, "Look again").await?;
        wait_saved(s).await?;
        if reload {
            open_by_pointer(s, "D-1").await?;
        }
        let stale = "This question changed after you left it without an answer";
        wait_words(s, &in_form(".ua-stale"), stale).await?;
        let holds = format!(
            "return document.querySelector({}).value;",
            json!(in_form("[name=text]"))
        );
        let value = text(s, &holds).await?;
        ensure(value.is_empty(), || {
            format!("reload {reload}: the field holds {value:?}")
        })?;
        let beside = words(s, &in_form(".ua-suggest")).await?;
        ensure(beside == "Suggested: Long", || {
            format!("beside it: {beside:?}")
        })?;
        point(s, "[data-ua-bar] [data-ua-act=check]").await?;
        wait_words(
            s,
            "[data-ua-check][open]",
            "Changed since you left it without an answer",
        )
        .await?;
        s.press(ESCAPE).await?;
        open_by_pointer(s, "D-1").await?;
        point(s, &in_form(".ua-stale [data-ua-act=leave]")).await?;
        wait_open(s, "D-2").await?;
        wait_saved(s).await?;
        open_document(page, &id).await?;
        let says = words(s, button).await?;
        ensure(says == "Answer", || format!("D-1 says {says:?}"))?;
        open_by_pointer(s, "D-1").await?;
        let value = text(s, &holds).await?;
        ensure(value.is_empty(), || format!("then it holds {value:?}"))?;
        let asks = words(s, &in_form(".ua-stale")).await?;
        ensure(asks.is_empty(), || format!("it asks again: {asks}"))?;
    }
    Ok(())
}

/// JD-179 AMD03-AC-04: whoever only takes a suggestion away can send that:
/// the bar stays after the save and a reload, and Finish leads on. Where a
/// blank takes nothing away there is nothing to send.
async fn an_emptied_suggestion_is_sent(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let bar = async |shown: bool, when: &str| {
        let is = "return String(!document.querySelector('[data-ua-bar]').hidden);";
        let is = text(s, is).await?;
        ensure(is == shown.to_string(), || {
            format!("{when}, the bar shows: {is}")
        })
    };
    sign_in_as_a_user(page).await?;
    let asks = "Which one? <!-- ua:D-1 required -->\n\nHow long? <!-- ua:D-2 default:Long -->\n";
    let id = page.server.new_document("Asks", asks).await?;
    open_document(page, &id).await?;
    bar(false, "before anything").await?;
    open_by_pointer(s, "D-2").await?;
    empty(s, "D-2").await?;
    wait_saved(s).await?;
    bar(true, "after the save").await?;
    next(s).await?;
    wait_open(s, "D-1").await?;
    open_document(page, &id).await?;
    bar(true, "after a reload").await?;
    wait_words(s, "[data-ua-top]", "Continue").await?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    wait_words(s, "[data-ua-check][open]", "Left without an answer (2)").await?;
    point(s, "[data-ua-check] [data-ua-act=feedback]").await?;
    wait_words(s, "[data-ua-top]", "You sent feedback as").await?;
    let sent = last_sent(page, &id).await?;
    let said = &sent["answers"]["questions"][1];
    ensure(
        said["id"] == "D-2" && said["confirmed"] == json!(true) && said.get("answer").is_none(),
        || format!("sent {sent}"),
    )?;

    // With nothing needed, Finish leads to the check, and it is submitted.
    let asks = "How long? <!-- ua:D-1 default:Long -->\n";
    let id = page.server.new_document("Asks", asks).await?;
    open_document(page, &id).await?;
    open_by_pointer(s, "D-1").await?;
    empty(s, "D-1").await?;
    next(s).await?;
    wait_words(s, "[data-ua-check][open]", "Left without an answer (1)").await?;
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;

    // Typed and taken out again, where nothing is suggested.
    let asks = "Which one? <!-- ua:D-1 required -->\n\nHow long? <!-- ua:D-2 -->\n";
    let id = page.server.new_document("Asks", asks).await?;
    open_document(page, &id).await?;
    open_by_pointer(s, "D-2").await?;
    write(s, "L").await?;
    wait_saved(s).await?;
    bar(true, "with an answer").await?;
    empty(s, "D-2").await?;
    wait_saved(s).await?;
    bar(false, "with a blank that takes nothing away").await?;
    next(s).await?;
    ensure(text(s, OPEN).await?.is_empty(), || {
        "Finish leads on with nothing to send".to_owned()
    })?;
    // A comment can be sent.
    open_by_pointer(s, "D-2").await?;
    point(s, &in_form(".ua-note summary")).await?;
    point(s, &in_form("[name=comment]")).await?;
    write(s, "Later").await?;
    wait_saved(s).await?;
    bar(true, "with a comment").await?;
    next(s).await?;
    wait_open(s, "D-1").await
}

const COUNT_SWAPS: &str = "window.joedocsSwaps = 0; document.addEventListener('joedocs:swapped', () => { window.joedocsSwaps += 1; });";

async fn wait_swaps(s: &Session, count: u64) -> TestResult<()> {
    s.wait_for(
        &format!("live update {count}"),
        &format!("return window.joedocsSwaps >= {count};"),
        WAIT,
    )
    .await?;
    Ok(())
}

/// A revision that arrives while the panel is open: what is being typed and
/// the cursor stay, a question that changed says so, and one that is gone
/// closes the panel.
async fn a_revision_arrives_while_answering(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    open_document(page, &id).await?;
    s.run(COUNT_SWAPS, &[]).await?;
    s.click(&s.find(".markdown [data-ua=\"D-2\"]").await?)
        .await?;
    write(s, "Tea cake").await?;
    for _ in 0..4 {
        s.press(ARROW_LEFT).await?;
    }
    // Something else changed, and a question came before it.
    let more = format!("New? <!-- ua:D-0 yesno -->\n\n{TWO}");
    page.server.update_document(&id, 1, &more).await?;
    wait_swaps(s, 1).await?;
    wait_words(s, &in_form(".ua-count"), "Question 3 of 3 D-2").await?;
    write(s, "and ").await?;
    let typed = "return document.activeElement.name === 'text' ? document.activeElement.value : 'no focus';";
    let value = text(s, typed).await?;
    ensure(value == "Tea and cake", || {
        format!("the field holds {value:?}")
    })?;
    wait_saved(s).await?;

    // The question itself changed: its answer is there to look at again.
    let other = more.replace("What else?", "What else, to drink?");
    page.server.update_document(&id, 2, &other).await?;
    wait_swaps(s, 2).await?;
    wait_words(s, &in_form(".ua-stale"), "It was: What else?").await?;
    let value = text(s, typed).await?;
    ensure(value == "Tea and cake", || {
        format!("after the change the field holds {value:?}")
    })?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "Look again: Tea and cake").await?;
    wait_words(s, "#live-region", "1 question you answered changed: D-2").await?;
    // Next keeps it.
    s.press_with(CONTROL, ENTER).await?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "✓ Tea and cake").await?;
    wait_saved(s).await?;

    // It was the last one, so the check is open.
    wait_words(s, "[data-ua-check][open]", "Your answers (1)").await?;
    s.press(ESCAPE).await?;

    // Typed, and the question changes before the server has it.
    s.run(OFFLINE, &[]).await?;
    s.click(&s.find(".markdown [data-ua=\"D-2\"]").await?)
        .await?;
    s.press_with(CONTROL, super::webdriver::END).await?;
    write(s, "!").await?;
    wait_words(s, &in_form("[data-ua-saved]"), "Not saved yet").await?;
    let third = other.replace("to drink?", "to eat?");
    page.server.update_document(&id, 3, &third).await?;
    wait_swaps(s, 3).await?;
    let value = text(s, typed).await?;
    ensure(value == "Tea and cake!", || {
        format!("with nothing saved the field holds {value:?}")
    })?;
    s.run("window.joedocsOnline();", &[]).await?;
    wait_words(s, &in_form(".ua-stale"), "What else, to drink?").await?;

    let gone = third.replace("What else, to eat? <!-- ua:D-2 required -->", "No more.");
    page.server.update_document(&id, 4, &gone).await?;
    wait_open(s, "").await?;
    wait_words(s, "#live-region", "D-2 is no longer asked").await
}

/// Four questions, answered before [`CHANGED`] takes their place.
const NUMBERS: &str = "How many? <!-- ua:D-1 type:number -->\n\nWhat for? <!-- ua:D-2 -->\n\nWhat else? <!-- ua:D-3 -->\n\nHow often? <!-- ua:D-4 type:number -->\n";
const CHANGED: &str = "Any at all? <!-- ua:D-1 yesno default:yes -->\n\nWhat for, this time? <!-- ua:D-2 -->\n\nWhat else? <!-- ua:D-3 -->\n\nEver? <!-- ua:D-4 yesno required -->\n";

/// JD-179 AMD01-AC-07: a changed question that need not be answered can be
/// left without an answer, by pointer and by keyboard; a needed one cannot.
async fn a_changed_question_is_left_unanswered(page: &Page) -> TestResult<()> {
    let s = &page.session;
    let leave = in_form(".ua-stale [data-ua-act=leave]");
    let check = async || {
        s.wait_for(
            "the check before sending",
            "return document.querySelector('[data-ua-check]').open;",
            WAIT,
        )
        .await?;
        words(s, "[data-ua-check]").await
    };
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Changes", NUMBERS).await?;
    open_document(page, &id).await?;
    for (question, answer) in [("D-1", "3"), ("D-2", "Lunch"), ("D-3", "Tea"), ("D-4", "4")] {
        open_by_pointer(s, question).await?;
        point(s, &in_form("[name=text]")).await?;
        write(s, answer).await?;
        if question == "D-1" {
            point(s, &in_form(".ua-note summary")).await?;
            point(s, &in_form("[name=comment]")).await?;
            write(s, "Or so").await?;
        }
    }
    wait_saved(s).await?;
    page.server.update_document(&id, 1, CHANGED).await?;
    open_document(page, &id).await?;

    // One that does not fit any more, and one that does.
    open_by_pointer(s, "D-1").await?;
    wait_words(s, &in_form(".ua-stale"), "You answered: 3").await?;
    point(s, &leave).await?;
    wait_open(s, "D-2").await?;
    wait_words(s, ".markdown [data-ua=\"D-1\"]", "Answer").await?;
    wait_words(s, &in_form(".ua-stale"), "Lunch, is filled in").await?;
    s.press_with(SHIFT, TAB).await?;
    let focus = text(s, "return document.activeElement.dataset.uaAct || '';").await?;
    ensure(focus == "leave", || format!("the focus went to {focus:?}"))?;
    s.press(ENTER).await?;
    wait_open(s, "D-3").await?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "Answer").await?;
    wait_saved(s).await?;

    // The needed one must be answered.
    open_by_pointer(s, "D-4").await?;
    wait_words(s, &in_form(".ua-stale"), "You answered: 4").await?;
    let buttons = s
        .run(
            "return document.querySelectorAll(arguments[0]).length;",
            &[json!(leave)],
        )
        .await?;
    ensure(buttons == json!(0), || format!("D-4 has {buttons} buttons"))?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    let shown = check().await?;
    for said in [
        "Your answers (1)",
        "Left without an answer (3)",
        "Still needed: D-4.",
    ] {
        ensure(shown.contains(said), || format!("no {said:?} in {shown}"))?;
    }
    let submit = text(
        s,
        "return document.querySelector('[data-ua-check] [type=submit]') ? 'there' : '';",
    )
    .await?;
    ensure(submit.is_empty(), || "Submit is there".to_owned())?;
    s.press(ESCAPE).await?;

    // They are still left when the page is opened again, and are sent so.
    open_document(page, &id).await?;
    open_by_pointer(s, "D-1").await?;
    let left = text(
        s,
        "const form = document.querySelector('[data-ua-form]:not([hidden])');
         return form.querySelector('.ua-stale, input:checked') ? 'asks again' : form.querySelector('[name=comment]').value;",
    )
    .await?;
    ensure(left == "Or so", || format!("D-1 opens with {left:?}"))?;
    open_by_pointer(s, "D-4").await?;
    choose(s, "no").await?;
    next(s).await?;
    check().await?;
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let sent = last_sent(page, &id).await?;
    let said = &sent["answers"]["questions"];
    ensure(
        said[0].get("answer").is_none_or(Value::is_null)
            && said[0]["comment"] == "Or so"
            && said[1].get("answer").is_none_or(Value::is_null)
            && said[2]["answer"] == "Tea"
            && said[3]["answer"] == "no",
        || format!("sent {sent}"),
    )
}

/// Another tab of the same person: its answers show here, and what it sent
/// is never undone from here.
async fn another_tab_answers_and_sends(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    open_document(page, &id).await?;
    // What another tab's own page sends.
    s.run(
        "window.joedocsTab = async (path, fields) => {
           const { csrf, document: id } = document.querySelector('[data-ua-parts]').dataset;
           const reply = await fetch(`/admin/documents/${id}/answers${path}`, { method: 'POST', body: new URLSearchParams({ csrf, file: '', revision: '1', ...fields }) });
           window.joedocsReply = await reply.json();
         };",
        &[],
    )
    .await?;
    let answers = json!([
        { "question": "D-1", "answer": "Red", "comment": "", "at": NOW },
        { "question": "D-2", "answer": "Tea", "comment": "", "at": NOW },
    ]);
    s.run(
        "window.joedocsTab('', { base: '0', answers: arguments[0] });",
        &[json!(answers.to_string())],
    )
    .await?;
    s.wait_for(
        "the other tab's save",
        "return !!window.joedocsReply;",
        WAIT,
    )
    .await?;
    s.click(&s.find(".markdown [data-ua=\"D-2\"]").await?)
        .await?;
    s.run("window.dispatchEvent(new Event('focus'));", &[])
        .await?;
    wait_words(s, ".markdown [data-ua=\"D-1\"]", "✓ Red").await?;
    let value = text(s, "return document.activeElement.value;").await?;
    ensure(value == "Tea", || format!("the open field holds {value:?}"))?;

    // It sends them; this page still shows them open, and answers.
    s.run(
        "const { state } = window.joedocsReply; window.joedocsReply = null; window.joedocsTab('/submit', { state });",
        &[],
    )
    .await?;
    s.wait_for(
        "the other tab to send",
        "return !!window.joedocsReply?.comment_id;",
        WAIT,
    )
    .await?;
    write(s, "!").await?;
    // It learns so from the refused save, without being looked at again.
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    wait_words(s, ".doc-head [role=status]", "sent from another window").await?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "Sent: Tea").await?;
    let sent = last_sent(page, &id).await?;
    ensure(sent["answers"]["questions"][1]["answer"] == "Tea", || {
        format!("sent {sent}")
    })?;
    // Said once: this browser no longer keeps what was left out.
    open_document(page, &id).await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let again = words(s, ".doc-head [role=status]").await?;
    ensure(again.is_empty(), || format!("after a reload: {again}"))
}

/// Three questions, the second needed.
const THREE: &str = "Which one? <!-- ua:D-1 select:Red,Green default:Green -->\n\nWhat else? <!-- ua:D-2 required -->\n\nWhere? <!-- ua:D-3 -->\n";

/// Opens a new document, sends Red for `D-1` as feedback, and has an agent
/// accept it, of which the open page does not know. Gives the document's ID.
async fn accepted_behind_the_page(page: &Page) -> TestResult<String> {
    let s = &page.session;
    let id = page.server.new_document("Asks", THREE).await?;
    open_document(page, &id).await?;
    open_by_pointer(s, "D-1").await?;
    choose(s, "Red").await?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    wait_words(s, "[data-ua-check]", "Your answers (1)").await?;
    point(s, "[data-ua-check] [data-ua-act=feedback]").await?;
    wait_words(s, "[data-ua-top]", "You sent feedback as").await?;
    page.server
        .mcp(
            "respond_to_answers",
            json!({ "comment_id": format!("{id}-1"), "response": "accept" }),
        )
        .await?;
    Ok(id)
}

/// Changes `D-1` to Green, and gives `D-2`, in one go.
const CHANGE_BOTH: &str = "
document.querySelector('[data-ua-form=\"D-1\"] [value=Green]').click();
const field = document.querySelector('[data-ua-form=\"D-2\"] [name=text]');
field.value = 'Tea';
field.dispatchEvent(new Event('input', { bubbles: true }));";

/// JD-179 AMD01-AC-02 and AC-03: an agent accepts feedback while the page
/// is open. The accepted answer stays, a change to it is left out and said
/// so, and the rest is saved, answered and sent. So after a reload.
async fn accepted_answers_stay_and_the_rest_goes_on(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let notice = "An agent accepted your answer to D-1 before a change to it was saved";
    let id = accepted_behind_the_page(page).await?;
    s.run(CHANGE_BOTH, &[]).await?;
    wait_words(s, ".doc-head [role=status]", notice).await?;
    wait_words(s, ".markdown [data-ua=\"D-1\"]", "Accepted: Red").await?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "✓ Tea").await?;
    wait_saved(s).await?;
    wait_words(s, "[data-ua-tally]", "2 of 3").await?;
    wait_words(s, "[data-ua-top]", "nothing needed is open any more").await?;

    // The panel shows it without a field, and goes on past it.
    open_by_pointer(s, "D-1").await?;
    let shown = words(s, &in_form(".ua-sealed")).await?;
    ensure(
        shown.starts_with(&format!("Accepted in {id}-1 Red")),
        || format!("the panel says {shown:?}"),
    )?;
    next(s).await?;
    wait_open(s, "D-2").await?;
    point(s, "[data-ua-bar] [data-ua-act=back]").await?;
    wait_open(s, "D-2").await?;
    point(s, "[data-ua-act=unanswered]").await?;
    wait_open(s, "D-3").await?;
    next(s).await?;
    s.wait_for(
        "the check before sending",
        "return document.querySelector('[data-ua-check]').open;",
        WAIT,
    )
    .await?;
    let check = words(s, "[data-ua-check]").await?;
    for said in [
        "Your answers (1)",
        "Left without an answer (1)",
        "Accepted already (1)",
    ] {
        ensure(check.contains(said), || format!("no {said:?} in {check}"))?;
    }
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let sent = last_sent(page, &id).await?;
    let said = &sent["answers"]["questions"];
    ensure(
        said[0]["answer"] == "Red"
            && said[0]["accepted_in"] == json!(format!("{id}-1"))
            && said[1]["answer"] == "Tea"
            && said[1].get("accepted_in").is_none(),
        || format!("sent {sent}"),
    )?;

    // What the browser kept for an accepted answer while the server was
    // away does not come back with the page.
    let id = accepted_behind_the_page(page).await?;
    s.run(OFFLINE, &[]).await?;
    s.run(CHANGE_BOTH, &[]).await?;
    wait_words(s, "[data-ua-unsaved]", "not saved").await?;
    open_document(page, &id).await?;
    wait_words(s, ".doc-head [role=status]", notice).await?;
    wait_words(s, ".markdown [data-ua=\"D-1\"]", "Accepted: Red").await?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "✓ Tea").await?;
    wait_saved(s).await
}

/// Sets the page's clock `arguments[0]` milliseconds off, and holds what it
/// saves on its way until `window.joedocsRelease()`. What another browser
/// saves, `window.joedocsElsewhere()`, goes through.
const HOLD: &str = "
const [off] = arguments;
const clock = window.Date.now.bind(window.Date);
const real = window.fetch;
const held = [];
let hold = true;
window.Date.now = () => clock() + off;
window.joedocsLoads = 0;
window.joedocsHeld = () => held.length;
window.fetch = async (...args) => {
  if (args[1]?.method === 'POST') {
    if (hold) { await new Promise((go) => held.push(go)); }
    return real(...args);
  }
  const reply = await real(...args);
  window.joedocsLoads += 1;
  return reply;
};
window.joedocsRelease = () => { hold = false; held.forEach((go) => go()); };
window.joedocsElsewhere = (question, answer) => {
  const { csrf, document: id, base, revision } = document.querySelector('[data-ua-parts]').dataset;
  const answers = JSON.stringify([{ question, answer, comment: '', at: clock() }]);
  return real(`/admin/documents/${id}/answers`, { method: 'POST', body: new URLSearchParams({ csrf, file: '', revision, base, answers }) }).then((reply) => reply.status);
};";

/// JD-179 AMD01-AC-04: this page's save is on its way while another browser
/// saves a newer answer, which stays, however wrong this device's clock is;
/// and what only this page answered is kept too. With `reload`, the page is
/// opened again before the server had anything of it, its clock right again.
async fn a_held_save_undoes_nothing_newer(page: &Page, off: i64, reload: bool) -> TestResult<()> {
    let s = &page.session;
    let id = page.server.new_document("Asks", TWO).await?;
    open_document(page, &id).await?;
    s.run(HOLD, &[json!(off)]).await?;
    // The page reads the form again, twice, one after the other.
    let look = "window.dispatchEvent(new Event('focus'));";
    s.run(&format!("{look} {look}"), &[]).await?;
    s.wait_for("the form", "return window.joedocsLoads >= 2;", WAIT)
        .await?;
    s.run(
        "document.querySelector('[data-ua-form=\"D-1\"] [value=Red]').click();
         const field = document.querySelector('[data-ua-form=\"D-2\"] [name=text]');
         field.value = 'Tea';
         field.dispatchEvent(new Event('input', { bubbles: true }));",
        &[],
    )
    .await?;
    s.wait_for(
        "the save on its way",
        "return window.joedocsHeld() > 0;",
        WAIT,
    )
    .await?;
    let newer = s
        .run("return window.joedocsElsewhere('D-1', 'Green');", &[])
        .await?;
    ensure(newer == json!(200), || format!("the newer save: {newer}"))?;
    // Longer than the page waits before it saves.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    if reload {
        open_document(page, &id).await?;
    } else {
        s.run("window.joedocsRelease();", &[]).await?;
    }
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "✓ Tea").await?;
    wait_saved(s).await?;
    open_document(page, &id).await?;
    let says = words(s, ".markdown [data-ua=\"D-1\"]").await?;
    ensure(says == "✓ Green", || {
        format!("{off} ms off, reload {reload}: D-1 says {says:?}")
    })?;
    wait_words(s, ".markdown [data-ua=\"D-2\"]", "✓ Tea").await
}

/// The same, with a clock that is right, an hour ahead and an hour behind.
async fn held_saves(page: &Page) -> TestResult<()> {
    const HOUR: i64 = 3_600_000;
    sign_in_as_a_user(page).await?;
    for (off, reload) in [
        (0, false),
        (HOUR, false),
        (-HOUR, false),
        (HOUR, true),
        (-HOUR, true),
    ] {
        a_held_save_undoes_nothing_newer(page, off, reload).await?;
    }
    Ok(())
}

/// An address that leads to the page's server. What the browser asks gets
/// there at once, and everything it gets back, pages too, arrives `late`
/// milliseconds after the server sent it.
async fn late_replies(page: &Page, late: &Arc<AtomicU64>) -> TestResult<String> {
    let to = page.server.base.trim_start_matches("http://").to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let late = Arc::clone(late);
    tokio::spawn(async move {
        while let Ok((browser, _)) = listener.accept().await {
            let (to, late) = (to.clone(), Arc::clone(&late));
            tokio::spawn(async move { relay_late(browser, &to, late).await });
        }
    });
    Ok(base)
}

async fn relay_late(browser: TcpStream, to: &str, late: Arc<AtomicU64>) -> std::io::Result<()> {
    let (mut asks, mut shows) = browser.into_split();
    let (mut replies, mut server) = TcpStream::connect(to).await?.into_split();
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut asks, &mut server).await;
        let _ = server.shutdown().await;
    });
    let (later, mut held) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut bytes = vec![0; 16 * 1024];
        while let Ok(n @ 1..) = replies.read(&mut bytes).await {
            let late = Duration::from_millis(late.load(Ordering::SeqCst));
            let due = tokio::time::Instant::now() + late;
            if later.send((due, bytes[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    while let Some((due, bytes)) = held.recv().await {
        tokio::time::sleep_until(due).await;
        shows.write_all(&bytes).await?;
    }
    shows.shutdown().await
}

/// Whether the page and its scripts are there.
const READY: &str = "return document.readyState === 'complete' && document.documentElement.classList.contains('js');";

/// JD-179 AMD02-AC-07: an answer replaces the one its page showed, although
/// every reply arrives two seconds late and the page so takes the server's
/// clock to be two seconds behind. Another window's answer is shown by the
/// page as it loads, and by one that is open.
async fn an_answer_replaces_the_one_shown(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    let late = Arc::new(AtomicU64::new(2000));
    let slow = format!("{}/admin/documents/{id}", late_replies(page, &late).await?);
    let d1 = ".markdown [data-ua=\"D-1\"]";
    // Its scripts are in the browser's cache from here on.
    s.goto(&slow).await?;
    s.wait_for("the slow page", READY, WAIT).await?;
    let late = "const [visit] = performance.getEntriesByType('navigation'); return visit.responseStart - visit.requestStart;";
    let took = page.number(late).await?;
    ensure(took >= 1900.0, || format!("a page took {took} ms"))?;
    for loads in [true, false] {
        // What another window's page sends, dated right.
        s.run(
            "const { csrf, document: id, base, revision } = document.querySelector('[data-ua-parts]').dataset;
             const answers = JSON.stringify([{ question: 'D-1', answer: 'Red', comment: '', at: Date.now() }]);
             fetch(`/admin/documents/${id}/answers`, { method: 'POST', body: new URLSearchParams({ csrf, file: '', revision, base, answers }) });",
            &[],
        )
        .await?;
        // It reaches the server long before its reply is back.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        if loads {
            s.goto(&slow).await?;
            s.wait_for("the slow page again", READY, WAIT).await?;
        } else {
            s.run("window.dispatchEvent(new Event('focus'));", &[])
                .await?;
        }
        wait_words(s, d1, "✓ Red").await?;
        s.run(
            "document.querySelector('[data-ua-form=\"D-1\"] [value=Green]').click();",
            &[],
        )
        .await?;
        wait_saved(s).await?;
        // What the server has, by the page's own address.
        let has = s
            .run(
                "return fetch(`/admin/documents/${arguments[0]}/answers?file=`).then((reply) => reply.json()).then((form) => form.questions[0].answer);",
                &[json!(id)],
            )
            .await?;
        ensure(has == json!("Green"), || {
            format!("page loaded: {loads}. The server has {has}, not Green")
        })?;
        wait_words(s, d1, "✓ Green").await?;
    }
    open_document(page, &id).await?;
    wait_words(s, d1, "✓ Green").await
}

/// Holds every form the page reads by itself until `window.joedocsGo()`.
/// `window.joedocsRed()` saves Red for `D-1` as another window does.
const HOLD_READS: &str = "
const real = window.fetch;
const held = [];
let hold = true;
window.joedocsHeld = () => held.length;
window.joedocsGo = () => { hold = false; held.forEach((go) => go()); };
window.fetch = async (...args) => {
  if (hold && args[1]?.method === 'GET') { await new Promise((go) => held.push(go)); }
  return real(...args);
};
window.joedocsRed = () => {
  const { csrf, document: id, base, revision } = document.querySelector('[data-ua-parts]').dataset;
  const answers = JSON.stringify([{ question: 'D-1', answer: 'Red', comment: '', at: Date.now() }]);
  return real(`/admin/documents/${id}/answers`, { method: 'POST', body: new URLSearchParams({ csrf, file: '', revision, base, answers }) }).then((reply) => reply.status);
};";

/// JD-179 AMD03-AC-01: an answer replaces the one that a live update showed,
/// before the page has read the form by itself, although the page arrived
/// late and so takes the server's clock to be far behind.
async fn an_answer_replaces_the_one_an_update_showed(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let late = Arc::new(AtomicU64::new(0));
    let base = late_replies(page, &late).await?;
    let d1 = ".markdown [data-ua=\"D-1\"]";
    for ms in [0, 5000] {
        let id = page.server.new_document("Asks", TWO).await?;
        late.store(ms, Ordering::SeqCst);
        s.goto(&format!("{base}/admin/documents/{id}")).await?;
        s.wait_for("the page", READY, WAIT).await?;
        s.run(HOLD_READS, &[]).await?;
        late.store(0, Ordering::SeqCst);
        // What it asked as it loaded is still late.
        tokio::time::sleep(Duration::from_millis(ms + 500)).await;
        let red = s.run("return window.joedocsRed();", &[]).await?;
        ensure(red == json!(200), || format!("the other window: {red}"))?;
        let more = format!("More.\n\n{TWO}");
        page.server.update_document(&id, 1, &more).await?;
        wait_words(s, d1, "✓ Red").await?;
        s.wait_for("its own read", "return window.joedocsHeld() > 0;", WAIT)
            .await?;
        s.run(
            "document.querySelector('[data-ua-form=\"D-1\"] [value=Green]').click();",
            &[],
        )
        .await?;
        wait_words(s, d1, "✓ Green").await?;
        s.run("window.joedocsGo();", &[]).await?;
        wait_saved(s).await?;
        open_document(page, &id).await?;
        let says = words(s, d1).await?;
        ensure(says == "✓ Green", || {
            format!("the page {ms} ms late: D-1 says {says:?}")
        })?;
    }
    Ok(())
}

/// The same for an answer that the page found in this browser, where
/// another tab kept it while this page was on its way.
async fn an_answer_replaces_the_one_another_tab_kept(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let late = Arc::new(AtomicU64::new(0));
    let base = late_replies(page, &late).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    let slow = format!("{base}/admin/documents/{id}");
    s.goto(&slow).await?;
    s.wait_for("the page", READY, WAIT).await?;
    late.store(5000, Ordering::SeqCst);
    // What the other tab keeps four seconds from now, by the right time.
    s.run(
        "const { user, document: id, fileId, base, file, revision } = document.querySelector('[data-ua-parts]').dataset;
         const red = { answer: 'Red', comment: '', at: Date.now() + 4000, file, revision };
         localStorage.setItem(`joedocs-answers:${user}:${id}:${fileId}`, JSON.stringify({ base, answers: [['D-1', red]] }));",
        &[],
    )
    .await?;
    s.goto(&slow).await?;
    s.wait_for("the slow page", READY, WAIT).await?;
    let d1 = ".markdown [data-ua=\"D-1\"]";
    wait_words(s, d1, "✓ Red").await?;
    s.run(
        "document.querySelector('[data-ua-form=\"D-1\"] [value=Green]').click();",
        &[],
    )
    .await?;
    wait_words(s, d1, "✓ Green").await?;
    wait_saved(s).await?;
    open_document(page, &id).await?;
    let says = words(s, d1).await?;
    ensure(says == "✓ Green", || format!("D-1 says {says:?}"))
}

/// JD-179 AMD01-REQ-12: names that mean something else in a script's
/// objects are IDs like any other: saved, kept without a connection, shown
/// after a reload, and sent.
async fn every_allowed_id(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let asked = "One? <!-- ua:__proto__ required -->\n\nTwo? <!-- ua:constructor yesno -->\n\nThree? <!-- ua:toString -->\n";
    let id = page.server.new_document("Asks", asked).await?;
    open_document(page, &id).await?;
    let give = "
        const [first, last] = arguments;
        for (const [id, said] of [['__proto__', first], ['toString', last]]) {
          const field = document.querySelector(`[data-ua-form=\"${id}\"] [name=text]`);
          field.value = said;
          field.dispatchEvent(new Event('input', { bubbles: true }));
        }";
    s.run(give, &[json!("Tea"), json!("Milk")]).await?;
    s.run(
        "document.querySelector('[data-ua-form=constructor] [value=no]').click();",
        &[],
    )
    .await?;
    wait_words(s, "[data-ua-tally]", "3 of 3").await?;
    wait_saved(s).await?;
    open_document(page, &id).await?;
    for (id, says) in [
        ("__proto__", "✓ Tea"),
        ("constructor", "✓ No"),
        ("toString", "✓ Milk"),
    ] {
        wait_words(s, &format!(".markdown [data-ua=\"{id}\"]"), says).await?;
    }

    s.run(OFFLINE, &[]).await?;
    s.run(give, &[json!("Coffee"), json!("Cream")]).await?;
    wait_words(s, "[data-ua-unsaved]", "not saved").await?;
    open_document(page, &id).await?;
    wait_words(s, ".markdown [data-ua=\"__proto__\"]", "✓ Coffee").await?;
    wait_saved(s).await?;
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    wait_words(s, "[data-ua-check][open]", "Your answers (3)").await?;
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let sent = last_sent(page, &id).await?;
    let said: Vec<&Value> = (0..3)
        .map(|n| &sent["answers"]["questions"][n]["answer"])
        .collect();
    ensure(
        said == [&json!("Coffee"), &json!("no"), &json!("Cream")],
        || format!("sent {sent}"),
    )
}

/// Answers the next request that saves with a refusal of answer `D-2`.
const REFUSE: &str = "
const real = window.fetch;
window.fetch = (...args) => {
  const body = args[1]?.body;
  return args[1]?.method === 'POST' && String(args[0]).endsWith('/answers') && body.get('answers').includes('D-2')
    ? Promise.resolve(new Response(JSON.stringify({ error: { code: 'invalid', message: 'answers: no such choice' } }), { status: 400, headers: { 'Content-Type': 'application/json' } }))
    : real(...args);
};
";

/// An answer the server will not have: the others are saved, the check says
/// which one it is, and it holds nothing up once its question is gone. A
/// reply from before a new revision does not bring the old questions back.
async fn a_refused_answer_and_a_late_reply(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    open_document(page, &id).await?;
    s.run(COUNT_SWAPS, &[]).await?;
    s.run(REFUSE, &[]).await?;
    s.click(&s.find(".markdown [data-ua=\"D-1\"]").await?)
        .await?;
    s.run(
        "for (const [id, css, value] of [['D-1', '[value=Red]'], ['D-2', '[name=text]', 'Tea']]) {
           const field = document.querySelector(`[data-ua-form=${id}] ${css}`);
           if (value) { field.value = value; field.dispatchEvent(new Event('input', { bubbles: true })); } else { field.click(); }
         }",
        &[],
    )
    .await?;
    next(s).await?;
    wait_open(s, "D-2").await?;
    wait_words(
        s,
        &in_form("[data-ua-saved]"),
        "Not saved: answers: no such choice",
    )
    .await?;
    s.press_with(CONTROL, ENTER).await?;
    wait_words(
        s,
        "[data-ua-check][open] [data-ua-alert]",
        "Not sent: the answer to D-2 is not saved: answers: no such choice.",
    )
    .await?;
    s.press(ESCAPE).await?;

    // A reply that was on its way when the new revision came.
    s.run(
        "const real = window.fetch;
         window.joedocsLate = 0;
         window.fetch = async (...args) => {
           const reply = await real(...args);
           if (!window.joedocsLate && args[1]?.method === 'GET' && String(args[0]).includes('/answers?')) {
             window.joedocsLate = 1;
             await new Promise((go) => { window.joedocsGo = go; });
           }
           return reply;
         };
         window.dispatchEvent(new Event('focus'));",
        &[],
    )
    .await?;
    s.wait_for("a reply held back", "return !!window.joedocsGo;", WAIT)
        .await?;
    let gone = TWO.replace("What else? <!-- ua:D-2 required -->", "No more.");
    page.server.update_document(&id, 1, &gone).await?;
    wait_swaps(s, 1).await?;
    wait_words(s, "[data-ua-tally]", "1 of 1").await?;
    let shown = s
        .run(
            "window.joedocsBack = 0;
             new MutationObserver(() => { window.joedocsBack += document.querySelector('[data-ua-form=D-2]') ? 1 : 0; })
               .observe(document.querySelector('[data-ua-parts]'), { childList: true, subtree: true, attributes: true });
             window.joedocsGo();
             return !!document.querySelector('[data-ua-form=D-2]');",
            &[],
        )
        .await?;
    ensure(shown == json!(false), || "D-2 is still there".to_owned())?;
    // The check waits for the reply, and nothing holds up what is left.
    point(s, "[data-ua-bar] [data-ua-act=check]").await?;
    wait_words(s, "[data-ua-check][open]", "Your answers (1)").await?;
    let back = s.run("return window.joedocsBack;", &[]).await?;
    ensure(back == json!(0), || "D-2 came back".to_owned())?;
    s.press(ENTER).await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    wait_saved(s).await
}

/// The document changes between the check and Submit: nothing is sent, and
/// the check shows what is there now.
async fn what_is_sent_is_what_the_check_showed(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    open_document(page, &id).await?;
    s.click(&s.find(".markdown [data-ua=\"D-1\"]").await?)
        .await?;
    choose(s, "Red").await?;
    next(s).await?;
    write(s, "Tea").await?;
    s.press_with(CONTROL, ENTER).await?;
    wait_words(s, "[data-ua-check][open]", "Your answers (2)").await?;
    // Another answer, given in another window meanwhile.
    s.run(
        "const { csrf, document: id } = document.querySelector('[data-ua-parts]').dataset;
         const answers = JSON.stringify([{ question: 'D-1', answer: 'Green', comment: '', at: Date.now() }]);
         fetch(`/admin/documents/${id}/answers`, { method: 'POST', body: new URLSearchParams({ csrf, file: '', revision: '1', base: '0', answers }) })
           .then(() => window.dispatchEvent(new Event('focus')));",
        &[],
    )
    .await?;
    wait_words(s, ".markdown [data-ua=\"D-1\"]", "✓ Green").await?;
    let check = words(s, "[data-ua-check][open]").await?;
    ensure(check.contains("Red"), || format!("the check says {check}"))?;
    s.press(ENTER).await?;
    wait_words(s, "[data-ua-check][open] [data-ua-alert]", "Not sent: ").await?;
    wait_words(s, "[data-ua-check][open]", "Green").await?;

    let changed = TWO.replace("Which one?", "Which other one?");
    page.server.update_document(&id, 1, &changed).await?;
    // The page learns of it, while the check stays as the person reads it.
    s.run("window.dispatchEvent(new Event('focus'));", &[])
        .await?;
    s.wait_for(
        "the page to have the new questions",
        "return document.querySelector('[data-ua-parts]').dataset.revision === '2';",
        WAIT,
    )
    .await?;
    wait_words(s, "[data-ua-check][open]", "Your answers (2)").await?;
    s.press(ENTER).await?;
    wait_words(s, "[data-ua-check][open] [data-ua-alert]", "Not sent: ").await?;
    wait_words(
        s,
        "[data-ua-check]",
        "Your answers from before the question changed (1)",
    )
    .await?;
    let none = page
        .server
        .mcp("list_comments", json!({ "document_id": id }))
        .await?;
    ensure(none["comments"] == json!([]), || format!("sent {none}"))?;
    // Keep makes it theirs, and it can be sent.
    point(s, "[data-ua-check] [data-ua-act=keep]").await?;
    wait_words(s, "[data-ua-check][open]", "Your answers (2)").await?;
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;

    // Amend answers: revoked, and filled in at the question it was asked from.
    s.wait_for(
        "the page to show the new revision",
        "return document.querySelector('[data-doc-page]').dataset.revision === '2';",
        WAIT,
    )
    .await?;
    s.click(&s.find(".markdown [data-ua=\"D-2\"]").await?)
        .await?;
    wait_words(s, &in_form(".ua-given"), "Tea").await?;
    point(s, &in_form("[commandfor=ua-revoke]")).await?;
    s.wait_for(
        "the dialog to revoke",
        "return document.getElementById('ua-revoke').open;",
        WAIT,
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the page after revoking",
        &format!(
            "{} return open === 'D-2' && document.querySelector('[data-ua-top]').textContent.includes('You revoked') && !location.search.includes('done');",
            OPEN.replace("return ", "const open = ")
        ),
        WAIT,
    )
    .await?;
    let focus = text(
        s,
        "return document.activeElement.value ?? document.activeElement.outerHTML.slice(0, 200);",
    )
    .await?;
    ensure(focus == "Tea", || format!("the focus is on {focus:?}"))?;
    wait_words(s, "[data-ua-top]", "Revoked You revoked").await
}

/// No text of a question or an answer becomes markup or a script.
async fn nothing_typed_or_asked_becomes_markup(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let bad = "<img src=x onerror=\"window.joedocsBad=1\">";
    let id = page
        .server
        .new_document(
            "Asks",
            &format!("Which {bad} one? <!-- ua:D-1 select:\"<b>Red</b>\",Green -->\n\nWhat else? <!-- ua:D-2 -->\n"),
        )
        .await?;
    open_document(page, &id).await?;
    s.click(&s.find(".markdown [data-ua=\"D-1\"]").await?)
        .await?;
    choose(s, "<b>Red</b>").await?;
    wait_words(s, ".markdown [data-ua=\"D-1\"]", "✓ <b>Red</b>").await?;
    next(s).await?;
    write(s, bad).await?;
    s.press_with(CONTROL, ENTER).await?;
    wait_words(s, "[data-ua-check][open]", bad).await?;
    s.press(ENTER).await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let made = text(
        s,
        "return document.querySelector('[src=x], .ua b, [data-ua-form] b') ? 'markup' : window.joedocsBad ? 'a script ran' : '';",
    )
    .await?;
    ensure(made.is_empty(), || made)
}

/// A diagram and a code block in a question look in the panel as they do in
/// the document, also after a new revision.
async fn a_question_with_a_diagram_and_code(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let asked = "<!-- ua:D-1 yesno --> Is this right?\n\n```mermaid\nflowchart LR\n  first --> second\n```\n\n```rust\nfn main() {}\n```\n\n<!-- /ua:D-1 -->\n";
    let id = page.server.new_document("Asks", asked).await?;
    open_document(page, &id).await?;
    s.run(COUNT_SWAPS, &[]).await?;
    s.run(
        "document.querySelector('.markdown [data-ua=\"D-1\"]').click();",
        &[],
    )
    .await?;
    wait_open(s, "D-1").await?;
    let drawn = "const size = (root) => { const r = document.querySelector(`${root} .diagram.drawn .diagram-canvas svg`)?.getBoundingClientRect(); return !!r && r.width > 40 && r.height > 15; };
        const code = (root) => !!document.querySelector(`${root} pre code .hljs-keyword`);
        return size('.markdown') && size('[data-ua-panel]') && code('.markdown') && code('[data-ua-panel]');";
    s.wait_for("the diagram and the code in the panel", drawn, WAIT)
        .await?;
    page.server
        .update_document(&id, 1, &asked.replace("this right", "that right"))
        .await?;
    wait_swaps(s, 1).await?;
    wait_words(s, &in_form(".ua-question"), "Is that right?").await?;
    s.wait_for("both after the new revision", drawn, WAIT)
        .await?;
    Ok(())
}

/// `document.js`: an update waits while a dialog is open or text is
/// selected, then comes in by itself; and one that failed is tried again.
async fn an_update_waits_for_the_reader(page: &Page) -> TestResult<()> {
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Text", "One.\n").await?;
    open_document(page, &id).await?;
    s.run(COUNT_SWAPS, &[]).await?;
    let shown = "return document.querySelector('.markdown').textContent.trim();";
    let blocks = [
        (
            "a dialog is open",
            "document.getElementById('status-dialog').showModal();",
            "document.getElementById('status-dialog').close();",
        ),
        (
            "text is selected",
            "getSelection().selectAllChildren(document.querySelector('.markdown'));",
            "getSelection().removeAllRanges();",
        ),
    ];
    for (n, (why, begin, end)) in blocks.iter().enumerate() {
        let revision = u64::try_from(n)? + 1;
        s.run(begin, &[]).await?;
        page.server
            .update_document(&id, revision, &format!("Text {revision}.\n"))
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        let swaps = s.run("return window.joedocsSwaps;", &[]).await?;
        ensure(swaps == json!(revision - 1), || {
            format!("while {why}: {swaps} updates came in")
        })?;
        s.run(end, &[]).await?;
        wait_swaps(s, revision).await?;
        let text = text(s, shown).await?;
        ensure(text == format!("Text {revision}."), || {
            format!("after {why} the page says {text}")
        })?;
    }
    s.run(
        "const real = window.fetch; window.joedocsFailed = 0;
         window.fetch = (...args) => {
           if (window.joedocsFailed) return real(...args);
           window.joedocsFailed += 1;
           return Promise.resolve(new Response('', { status: 503 }));
         };",
        &[],
    )
    .await?;
    page.server.update_document(&id, 3, "Text 3.\n").await?;
    wait_swaps(s, 3).await?;
    let failed = s.run("return window.joedocsFailed;", &[]).await?;
    ensure(failed == json!(1), || format!("{failed} requests failed"))
}

/// One test in both browsers.
macro_rules! in_both {
    ($chrome:ident, $firefox:ident, $name:literal, $body:expr) => {
        #[tokio::test]
        #[ignore = "drives a real browser; run `just test-browser`"]
        async fn $chrome() -> TestResult<()> {
            in_browser(Browser::Chrome, $name, $body).await
        }

        #[tokio::test]
        #[ignore = "drives a real browser; run `just test-browser`"]
        async fn $firefox() -> TestResult<()> {
            in_browser(Browser::Firefox, $name, $body).await
        }
    };
}
pub(super) use in_both;

in_both!(
    chrome_the_keyboard_answers_every_question,
    firefox_the_keyboard_answers_every_question,
    "answers-keyboard",
    async |page: &Page| answer_by_keyboard(page, WIDE).await
);
in_both!(
    chrome_the_keyboard_answers_on_a_narrow_window,
    firefox_the_keyboard_answers_on_a_narrow_window,
    "answers-keyboard-narrow",
    async |page: &Page| answer_by_keyboard(page, PHONE).await
);
in_both!(
    chrome_the_pointer_answers_and_sends_feedback,
    firefox_the_pointer_answers_and_sends_feedback,
    "answers-pointer",
    async |page: &Page| answer_by_pointer(page, WIDE).await
);
in_both!(
    chrome_the_pointer_answers_on_a_narrow_window,
    firefox_the_pointer_answers_on_a_narrow_window,
    "answers-pointer-narrow",
    async |page: &Page| answer_by_pointer(page, PHONE).await
);
in_both!(
    chrome_answers_survive_a_lost_connection,
    firefox_answers_survive_a_lost_connection,
    "answers-offline",
    answer_without_a_connection
);
in_both!(
    chrome_a_link_leads_elsewhere_before_the_first_save,
    firefox_a_link_leads_elsewhere_before_the_first_save,
    "answers-link",
    a_link_leads_elsewhere_before_the_first_save
);
in_both!(
    chrome_an_emptied_suggestion_stays_away,
    firefox_an_emptied_suggestion_stays_away,
    "answers-emptied",
    an_emptied_suggestion_stays_away
);
in_both!(
    chrome_an_emptied_suggestion_is_sent,
    firefox_an_emptied_suggestion_is_sent,
    "answers-emptied-sent",
    an_emptied_suggestion_is_sent
);
in_both!(
    chrome_a_draft_waits_for_its_file,
    firefox_a_draft_waits_for_its_file,
    "answers-file-draft",
    a_draft_waits_for_its_file
);
in_both!(
    chrome_an_open_page_comes_to_show_another_file,
    firefox_an_open_page_comes_to_show_another_file,
    "answers-file-open",
    an_open_page_comes_to_show_another_file
);
in_both!(
    chrome_a_reply_about_another_file_changes_nothing,
    firefox_a_reply_about_another_file_changes_nothing,
    "answers-file-reply",
    a_reply_about_another_file_changes_nothing
);
in_both!(
    chrome_a_page_left_behind_answers_its_own_file,
    firefox_a_page_left_behind_answers_its_own_file,
    "answers-file-behind",
    a_page_left_behind_answers_its_own_file
);
in_both!(
    chrome_a_revision_arrives_while_answering,
    firefox_a_revision_arrives_while_answering,
    "answers-revision",
    a_revision_arrives_while_answering
);
in_both!(
    chrome_another_tab_answers_and_sends,
    firefox_another_tab_answers_and_sends,
    "answers-tabs",
    another_tab_answers_and_sends
);
in_both!(
    chrome_accepted_answers_stay_and_the_rest_goes_on,
    firefox_accepted_answers_stay_and_the_rest_goes_on,
    "answers-accepted",
    accepted_answers_stay_and_the_rest_goes_on
);
in_both!(
    chrome_a_held_save_undoes_nothing_newer,
    firefox_a_held_save_undoes_nothing_newer,
    "answers-held",
    held_saves
);
in_both!(
    chrome_an_answer_replaces_the_one_shown,
    firefox_an_answer_replaces_the_one_shown,
    "answers-late",
    an_answer_replaces_the_one_shown
);
in_both!(
    chrome_an_answer_replaces_the_one_an_update_showed,
    firefox_an_answer_replaces_the_one_an_update_showed,
    "answers-late-update",
    an_answer_replaces_the_one_an_update_showed
);
in_both!(
    chrome_an_answer_replaces_the_one_another_tab_kept,
    firefox_an_answer_replaces_the_one_another_tab_kept,
    "answers-late-tab",
    an_answer_replaces_the_one_another_tab_kept
);
in_both!(
    chrome_a_changed_question_is_left_unanswered,
    firefox_a_changed_question_is_left_unanswered,
    "answers-left",
    a_changed_question_is_left_unanswered
);
in_both!(
    chrome_every_allowed_id_is_answered,
    firefox_every_allowed_id_is_answered,
    "answers-ids",
    every_allowed_id
);
in_both!(
    chrome_a_refused_answer_and_a_late_reply,
    firefox_a_refused_answer_and_a_late_reply,
    "answers-refused",
    a_refused_answer_and_a_late_reply
);
in_both!(
    chrome_what_is_sent_is_what_the_check_showed,
    firefox_what_is_sent_is_what_the_check_showed,
    "answers-check",
    what_is_sent_is_what_the_check_showed
);
in_both!(
    chrome_nothing_typed_or_asked_becomes_markup,
    firefox_nothing_typed_or_asked_becomes_markup,
    "answers-markup",
    nothing_typed_or_asked_becomes_markup
);
in_both!(
    chrome_a_question_with_a_diagram_and_code,
    firefox_a_question_with_a_diagram_and_code,
    "answers-diagram",
    a_question_with_a_diagram_and_code
);
in_both!(
    chrome_an_update_waits_for_the_reader,
    firefox_an_update_waits_for_the_reader,
    "update-waits",
    an_update_waits_for_the_reader
);

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_answers_go_on_in_another_browser() -> TestResult<()> {
    in_browser(Browser::Chrome, "answers-two", async |page: &Page| {
        go_on_in_another_browser(page, Browser::Firefox).await
    })
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_answers_go_on_in_another_browser() -> TestResult<()> {
    in_browser(Browser::Firefox, "answers-two", async |page: &Page| {
        go_on_in_another_browser(page, Browser::Chrome).await
    })
    .await
}
