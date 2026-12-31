//! Sets of answers on the Comments tab (JD-179 STEP-11): a link opens an
//! accepted one where it is pinned, and Revoke and amend leads to the panel
//! with the answers filled in.

use serde_json::json;

use super::answers::{
    NOW, PHONE, TWO, WIDE, in_both, last_sent, open_document, point, tab_to, text, wait_open,
    wait_words, words,
};
use super::common::TestResult;
use super::webdriver::{Browser, ENTER, ESCAPE};
use super::{Page, WAIT, ensure, in_browser, sign_in_as_a_user};

/// Answers both questions of `id` and submits them as the page does, and
/// returns the comment's ID.
async fn submit(page: &Page, id: &str) -> TestResult<String> {
    let s = &page.session;
    open_document(page, id).await?;
    let answers = json!([
        { "question": "D-1", "answer": "Red", "comment": "Not too bright.", "at": NOW },
        { "question": "D-2", "answer": "Tea", "comment": "", "at": NOW },
    ]);
    s.run(
        "const [answers] = arguments;
         const { csrf, document: id } = document.querySelector('[data-ua-parts]').dataset;
         const post = async (path, fields) => {
           const reply = await fetch(`/admin/documents/${id}/answers${path}`, { method: 'POST', body: new URLSearchParams({ csrf, file: '', revision: '1', ...fields }) });
           return reply.json();
         };
         post('', { base: '0', answers }).then(({ state }) => post('/submit', { state })).then((sent) => { window.joedocsSent = sent.comment_id; });",
        &[json!(answers.to_string())],
    )
    .await?;
    s.wait_for(
        "the answers to be sent",
        "return !!window.joedocsSent;",
        WAIT,
    )
    .await?;
    text(s, "return window.joedocsSent;").await
}

/// Whether the pinned part is open, with the comment in the window, under
/// the top bar.
const IN_VIEW: &str = "
const pins = document.querySelector('.ua-pins');
const box = pins?.querySelector('.comment')?.getBoundingClientRect();
const bar = document.querySelector('.topbar').getBoundingClientRect().bottom;
return !!box && pins.open && box.top >= bar - 1 && box.top < innerHeight / 2;";

const FOLDED: &str = "return !document.querySelector('.ua-pins').open;";

/// Links to an accepted set open it where it is pinned: from another page,
/// from its old place, and while the part is folded, twice over.
async fn a_link_opens_a_pinned_comment(page: &Page, size: (u32, u32)) -> TestResult<()> {
    let s = &page.session;
    s.window_size(size.0, size.1).await?;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    let sent = submit(page, &id).await?;
    // Enough of a talk that the top is out of the window.
    for _ in 0..12 {
        page.server
            .mcp(
                "add_comment",
                json!({ "document_id": id, "content": "One line.\n\nAnother line.\n\nThe last line." }),
            )
            .await?;
    }
    page.server
        .mcp(
            "respond_to_answers",
            json!({ "comment_id": sent, "response": "accept" }),
        )
        .await?;

    page.goto(&format!("/admin/documents/{id}/comments#c1"))
        .await?;
    s.wait_for("the pinned comment in view", IN_VIEW, WAIT)
        .await?;
    wait_words(s, ".ua-pins", "Accepted answers (1)").await?;
    let fits = s
        .run(
            "return document.documentElement.scrollWidth <= document.documentElement.clientWidth;",
            &[],
        )
        .await?;
    ensure(fits == json!(true), || {
        "the tab scrolls sideways".to_owned()
    })?;
    for round in ["the first time", "again"] {
        s.run("window.scrollTo(0, 0);", &[]).await?;
        point(s, ".ua-pins > summary").await?;
        s.wait_for("the part to fold", FOLDED, WAIT).await?;
        s.run(
            "document.querySelector('.ua-pinned-from').scrollIntoView({ block: 'center', behavior: 'instant' });",
            &[],
        )
        .await?;
        point(s, ".ua-pinned-from a").await?;
        s.wait_for(
            &format!("the pinned comment from its place, {round}"),
            IN_VIEW,
            WAIT,
        )
        .await?;
    }
    // An ordinary comment's address still leads to it.
    page.goto(&format!("/admin/documents/{id}/comments#c13"))
        .await?;
    s.wait_for(
        "the last comment in view",
        "const box = document.getElementById('c13').getBoundingClientRect(); return box.top > 0 && box.bottom <= innerHeight + 1;",
        WAIT,
    )
    .await?;
    Ok(())
}

/// JD-179 AMD01-AC-08 and AC-09: what a person types in the panel stands on
/// the tab as they typed it, pinned or not, and its question's link leads
/// there after its file was renamed.
async fn the_tab_shows_what_was_typed(page: &Page) -> TestResult<()> {
    const TYPED: &str =
        "Use %%draft%% only, see [[a link]]:\n\n- <b>one</b>\n    - *two* & `three`\n\nThen stop.";
    let s = &page.session;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", "The text.\n").await?;
    let asks = "What else? <!-- ua:D-1 -->\n";
    let file = json!({ "document_id": id, "expected_revision": 1, "file": "one", "content": asks });
    page.server.mcp("new_document_file", file).await?;
    page.goto(&format!("/admin/documents/{id}?file=one"))
        .await?;
    point(s, ".markdown [data-ua=\"D-1\"]").await?;
    wait_open(s, "D-1").await?;
    s.run(
        "const field = document.querySelector('[data-ua-form]:not([hidden]) [name=text]');
         field.value = arguments[0];
         field.dispatchEvent(new InputEvent('input', { bubbles: true }));",
        &[json!(TYPED)],
    )
    .await?;
    point(s, "[data-ua-form]:not([hidden]) [type=submit]").await?;
    s.wait_for(
        "the check before sending",
        "return document.querySelector('[data-ua-check]').open;",
        WAIT,
    )
    .await?;
    point(s, "[data-ua-check] [type=submit]").await?;
    wait_words(s, "[data-ua-top]", "You submitted your answers as").await?;
    let shown = &format!(
        "const read = document.querySelector('#c1 .comment-body').innerText; return read.includes({0}) ? {0} : read;",
        json!(TYPED)
    );
    let tab = format!("/admin/documents/{id}/comments");
    page.goto(&tab).await?;
    let read = text(s, shown).await?;
    ensure(read == TYPED, || format!("the tab shows {read:?}"))?;
    let accept = json!({ "comment_id": format!("{id}-1"), "response": "accept" });
    page.server.mcp("respond_to_answers", accept).await?;
    page.goto(&tab).await?;
    wait_words(s, ".ua-pins", "Accepted answers (1)").await?;
    let read = text(s, shown).await?;
    ensure(read == TYPED, || format!("pinned it shows {read:?}"))?;

    let renamed =
        json!({ "document_id": id, "expected_revision": 2, "file": "one", "new_file": "two" });
    page.server.mcp("rename_document", renamed).await?;
    let other =
        json!({ "document_id": id, "expected_revision": 3, "file": "one", "content": asks });
    page.server.mcp("new_document_file", other).await?;
    page.goto(&tab).await?;
    point(s, "#c1 .comment-body a").await?;
    s.wait_across_pages(
        "the question in its file",
        "return location.search === '?file=two' && location.hash === '#q-D-1' && !!document.querySelector('.markdown [data-ua=\"D-1\"]');",
        WAIT,
    )
    .await?;
    Ok(())
}

in_both!(
    chrome_the_tab_shows_what_was_typed,
    firefox_the_tab_shows_what_was_typed,
    "answer-cards-typed",
    the_tab_shows_what_was_typed
);

/// Revoke and amend, by keyboard: Escape gives the focus back, and Enter
/// leads to the panel, open at the first question, with the answers in it.
async fn revoke_and_amend(page: &Page, size: (u32, u32)) -> TestResult<()> {
    let s = &page.session;
    s.window_size(size.0, size.1).await?;
    sign_in_as_a_user(page).await?;
    let id = page.server.new_document("Asks", TWO).await?;
    submit(page, &id).await?;
    page.goto(&format!("/admin/documents/{id}/comments"))
        .await?;
    let button = "[commandfor=\"revoke-c1\"][command=\"show-modal\"]";
    tab_to(s, button).await?;
    s.press(ENTER).await?;
    let open = "return document.querySelector('#revoke-c1').open;";
    s.wait_for("the dialog", open, WAIT).await?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "the focus back on the button",
        &format!(
            "return !document.querySelector('#revoke-c1').open && document.activeElement.matches({});",
            json!(button)
        ),
        WAIT,
    )
    .await?;
    let sent = last_sent(page, &id).await?;
    ensure(sent["answers"]["status"] == "submitted", || {
        format!("after Escape: {sent}")
    })?;
    s.press(ENTER).await?;
    s.wait_for("the dialog again", open, WAIT).await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the document",
        &format!("return location.pathname === '/admin/documents/{id}';"),
        WAIT,
    )
    .await?;
    wait_open(s, "D-1").await?;
    let filled = text(
        s,
        "const form = document.querySelector('[data-ua-form]:not([hidden])');
         return `${form.querySelector(':checked')?.value}, ${form.querySelector('textarea')?.value}`;",
    )
    .await?;
    ensure(filled == "Red, Not too bright.", || {
        format!("the panel holds {filled}")
    })?;
    let said = words(s, ".markdown [data-ua=\"D-2\"]").await?;
    ensure(said.contains("Tea"), || format!("D-2 says {said}"))?;
    let sent = last_sent(page, &id).await?;
    ensure(sent["answers"]["status"] == "revoked", || {
        format!("after Enter: {sent}")
    })
}

in_both!(
    chrome_a_link_opens_a_pinned_comment,
    firefox_a_link_opens_a_pinned_comment,
    "answers-pinned",
    async |page: &Page| a_link_opens_a_pinned_comment(page, WIDE).await
);
in_both!(
    chrome_a_link_opens_a_pinned_comment_on_a_narrow_window,
    firefox_a_link_opens_a_pinned_comment_on_a_narrow_window,
    "answers-pinned-narrow",
    async |page: &Page| a_link_opens_a_pinned_comment(page, PHONE).await
);
in_both!(
    chrome_revoke_and_amend_opens_the_panel,
    firefox_revoke_and_amend_opens_the_panel,
    "answers-revoke",
    async |page: &Page| revoke_and_amend(page, WIDE).await
);
in_both!(
    chrome_revoke_and_amend_opens_the_panel_on_a_narrow_window,
    firefox_revoke_and_amend_opens_the_panel_on_a_narrow_window,
    "answers-revoke-narrow",
    async |page: &Page| revoke_and_amend(page, PHONE).await
);
