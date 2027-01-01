//! The Board's script (JD-179 STEP-12): a card lights up while questions
//! wait and goes out when they are answered elsewhere; a refresh keeps each
//! card, the focus and the folds; and the card's menu and preview.

use serde_json::{Value, json};

use super::answers::{NOW, TWO, in_both, text, wait_words, words};
use super::common::TestResult;
use super::webdriver::{ARROW_DOWN, ARROW_UP, Browser, ENTER, ESCAPE, Session};
use super::{Page, WAIT, ensure, in_browser, sign_in_as_a_user};

/// What the Board says of card `id` now.
async fn card(s: &Session, id: &str) -> TestResult<Value> {
    s.run(
        "const card = document.getElementById('card-' + arguments[0]);
         return card && {
           same: card.joedocsSame === true,
           classes: card.className.replace('bcard-flash', '').trim(),
           says: card.querySelector('.bcard-reason')?.textContent.trim() ?? '',
           status: card.dataset.status,
           rev: card.dataset.rev,
           lit: document.querySelector('[data-attention-count]').hidden ? '' : document.querySelector('[data-attention-count]').textContent,
         };",
        &[json!(id)],
    )
    .await
}

/// Waits until the Board says of card `id` what `like` holds.
async fn wait_card(s: &Session, id: &str, like: Value) -> TestResult<()> {
    let mut seen = Value::Null;
    let started = std::time::Instant::now();
    while started.elapsed() < WAIT {
        seen = card(s, id).await?;
        let wanted = like.as_object().into_iter().flatten();
        if seen.is_object() && wanted.clone().all(|(key, value)| seen[key] == *value) {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err(format!("{id} never was {like}, but {seen}").into())
}

/// Marks card `id`, so that a copy of it can be told from it.
async fn mark(s: &Session, id: &str) -> TestResult<()> {
    let script = "document.getElementById('card-' + arguments[0]).joedocsSame = true;";
    s.run(script, &[json!(id)]).await?;
    Ok(())
}

/// Sends `path` of the answers to `id` with `fields`, as another window of
/// the same person does, and gives the reply's status.
async fn elsewhere(s: &Session, id: &str, path: &str, fields: Value) -> TestResult<Value> {
    s.run(
        "const [id, path, fields] = arguments;
         const csrf = document.querySelector('form[action=\"/admin/logout\"] [name=csrf]').value;
         const answers = `/admin/documents/${id}/answers`;
         return fetch(answers)
           .then((reply) => reply.json())
           .then((form) => fetch(answers + path, {
             method: 'POST',
             body: new URLSearchParams({ csrf, revision: form.revision, base: form.base, state: form.state, ...fields }),
           }))
           .then((reply) => reply.status);",
        &[json!(id), json!(path), fields],
    )
    .await
}

const ASKS: &str = "bcard bcard-attention bcard-questions";

/// AC-15: on an open Board the light goes out after a set is sent, comes
/// back after it is revoked, and says what feedback left open. The card's
/// revision never changes, and it stays the same element.
async fn the_light_follows_the_answers(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Choices", TWO).await?;
    sign_in_as_a_user(page).await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    let two = json!({ "classes": ASKS, "says": "? 2 questions for you", "lit": "1", "rev": "1" });
    wait_card(s, &id, two.clone()).await?;
    mark(s, &id).await?;

    let given = json!([{ "question": "D-2", "answer": "Tea", "comment": "", "at": NOW }]);
    let saved = elsewhere(s, &id, "", json!({ "answers": given.to_string() })).await?;
    ensure(saved == json!(200), || format!("the save: {saved}"))?;
    let sent = elsewhere(s, &id, "/submit", json!({})).await?;
    ensure(sent == json!(200), || format!("the submit: {sent}"))?;
    let dark = json!({ "classes": "bcard", "says": "", "lit": "", "rev": "1", "same": true });
    wait_card(s, &id, dark).await?;

    let revoked = elsewhere(s, &id, "/1/revoke", json!({})).await?;
    ensure(revoked == json!(200), || format!("the revoke: {revoked}"))?;
    wait_card(s, &id, two).await?;

    let none = json!([{ "question": "D-2", "answer": "", "comment": "Ask Sam.", "at": NOW }]);
    elsewhere(s, &id, "", json!({ "answers": none.to_string() })).await?;
    let sent = elsewhere(s, &id, "/feedback", json!({})).await?;
    ensure(sent == json!(200), || format!("the feedback: {sent}"))?;
    let open = json!({ "classes": ASKS, "says": "? 1 question still open", "same": true });
    wait_card(s, &id, open).await?;
    // An agent asks for an approval as well: the first reason's colour.
    let asks = json!({ "document_id": id, "set": { "approval_requested": "Approve it" } });
    page.server
        .mcp("change_document_front_matter", asks)
        .await?;
    let first = "\u{25c6} Approval requested: Approve it";
    let both = json!({ "classes": "bcard bcard-attention bcard-request", "says": first, "lit": "1", "same": true });
    wait_card(s, &id, both).await
}

/// JD-179 AMD01-AC-02: an agent accepts feedback that left a needed question
/// open. The light stays until the rest is sent.
async fn the_light_waits_for_the_rest(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Choices", TWO).await?;
    sign_in_as_a_user(page).await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    let given = |id: &str, answer: &str| {
        json!([{ "question": id, "answer": answer, "comment": "", "at": NOW }]).to_string()
    };
    elsewhere(s, &id, "", json!({ "answers": given("D-1", "Red") })).await?;
    let sent = elsewhere(s, &id, "/feedback", json!({})).await?;
    ensure(sent == json!(200), || format!("the feedback: {sent}"))?;
    let accept = |comment: &str| json!({ "comment_id": comment, "response": "accept" });
    let respond = "respond_to_answers";
    page.server.mcp(respond, accept(&format!("{id}-1"))).await?;
    let open = json!({ "classes": ASKS, "says": "? 1 question still open", "lit": "1" });
    page.goto("/admin/board").await?;
    wait_card(s, &id, open).await?;
    mark(s, &id).await?;

    elsewhere(s, &id, "", json!({ "answers": given("D-2", "Tea") })).await?;
    let sent = elsewhere(s, &id, "/submit", json!({})).await?;
    ensure(sent == json!(200), || format!("the submit: {sent}"))?;
    let dark = json!({ "classes": "bcard", "says": "", "lit": "", "same": true });
    wait_card(s, &id, dark.clone()).await?;
    page.server.mcp(respond, accept(&format!("{id}-2"))).await?;
    page.goto("/admin/board").await?;
    wait_card(s, &id, json!({ "classes": "bcard", "says": "" })).await
}

/// A refresh moves a card as the same element, which keeps the focus, says
/// what changed, and waits while the Board is paused.
async fn a_refresh_keeps_the_cards(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Moves", "Text.\n").await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    wait_words(s, "[data-board-live]", "Live").await?;
    mark(s, &id).await?;
    let link = format!("#card-{id} .bcard-link");
    let focus = "document.querySelector(arguments[0]).focus();";
    s.run(focus, &[json!(link)]).await?;
    let focused =
        "return document.activeElement.closest('.bcard')?.dataset.id || document.activeElement.id;";

    let to = |status: &str| json!({ "document_id": id, "set": { "status": status } });
    let change = "change_document_front_matter";
    page.server.mcp(change, to("review")).await?;
    wait_card(s, &id, json!({ "status": "review", "same": true })).await?;
    wait_words(s, "#live-region", "Board: 1 moved").await?;
    let column = format!(".board-cell-review #card-{id}");
    ensure(!words(s, &column).await?.is_empty(), || {
        "the card is not in the column of its status".to_owned()
    })?;
    let on = text(s, focused).await?;
    ensure(on == id, || format!("the focus went to {on:?}"))?;

    let other = page.server.new_document("Arrives", "Text.\n").await?;
    wait_words(s, "#live-region", "Board: 1 new").await?;
    ensure(card(s, &other).await?.is_object(), || {
        "the new document has no card".to_owned()
    })?;

    // Paused, a change waits, and Resume brings it.
    let pause = s.find("[data-board-pause]").await?;
    s.click(&pause).await?;
    wait_words(s, "[data-board-pause]", "Resume").await?;
    page.server.mcp(change, to("draft")).await?;
    wait_words(s, "[data-board-live]", "Paused, changes waiting").await?;
    let held = card(s, &id).await?;
    ensure(held["status"] == json!("review"), || {
        format!("a paused Board changed: {held}")
    })?;
    s.click(&pause).await?;
    wait_card(s, &id, json!({ "status": "draft", "same": true })).await?;

    // The focus goes to the Board when its card leaves.
    s.run(focus, &[json!(link)]).await?;
    let over = json!({ "document_id": id, "reason": "Over" });
    page.server.mcp("archive_document", over).await?;
    wait_words(s, "#live-region", "1 gone").await?;
    let on = text(s, focused).await?;
    ensure(on == "board", || format!("the focus went to {on:?}"))
}

/// A row folds to one line and stays folded through a refresh and a reload,
/// its lit cards still counted, and opens again by keyboard.
async fn a_folded_row_stays_folded(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Asks", TWO).await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    wait_card(s, &id, json!({ "lit": "1" })).await?;
    let fold = "[data-fold=\"notes\"]";
    s.click(&s.find(fold).await?).await?;
    let state = "const row = document.querySelector('[data-row-key=\"notes\"]');
         const button = row.querySelector('[data-fold]');
         return {
           folded: row.classList.contains('board-row-folded'),
           open: button.getAttribute('aria-expanded'),
           cards: row.querySelectorAll('.bcard').length,
           counts: [...row.querySelectorAll('.board-folded-count')].map((n) => n.textContent),
           lit: document.querySelector('[data-attention-count]').textContent,
           address: location.search,
           focus: document.activeElement === button,
         };";
    let wait = async |what: &str, like: Value| -> TestResult<()> {
        let script = format!(
            "const seen = (() => {{ {state} }})(); return Object.entries(arguments[0]).every(([key, value]) => JSON.stringify(seen[key]) === JSON.stringify(value));"
        );
        let started = std::time::Instant::now();
        while s.run(&script, std::slice::from_ref(&like)).await? != json!(true) {
            if started.elapsed() > WAIT {
                let seen = s.run(state, &[]).await?;
                return Err(format!("{what}: {seen}, not {like}").into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Ok(())
    };
    let folded = |count: &str, focus: bool| {
        json!({ "folded": true, "open": "false", "cards": 0, "counts": [count], "lit": "1",
                "address": "?collapse=notes", "focus": focus })
    };
    wait("the row folds", folded("1", true)).await?;
    page.server.new_document("Another", "Text.\n").await?;
    wait("a new card in the folded row", folded("2", true)).await?;
    page.goto("/admin/board?collapse=notes").await?;
    wait("the reload", folded("2", false)).await?;
    let focus = "document.querySelector(arguments[0]).focus();";
    s.run(focus, &[json!(fold)]).await?;
    s.press(ENTER).await?;
    let open = json!({ "folded": false, "open": "true", "cards": 2, "counts": [], "lit": "1",
                       "address": "", "focus": true });
    wait("the row opens", open).await
}

/// A card's menu by keyboard, and its preview, which says why it is lit.
async fn a_cards_menu_and_its_preview(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Asks", TWO).await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    s.run(
        "Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: (text) => { window.joedocsCopied = text; return Promise.resolve(); } } });",
        &[],
    )
    .await?;
    let button = format!("#card-{id} [data-card-menu]");
    let state = format!(
        "const menu = document.querySelector('[data-board-menu]');
         const button = document.querySelector({});
         const at = document.activeElement;
         return [menu.matches(':popover-open'), button.getAttribute('aria-expanded'), menu.contains(at) ? at.textContent : at === button ? 'the button' : at.tagName].join(' ');",
        json!(button)
    );
    let is = async |what: &str, wanted: &str| -> TestResult<()> {
        let script = format!("return (() => {{ {state} }})() === arguments[0];");
        let started = std::time::Instant::now();
        while s.run(&script, &[json!(wanted)]).await? != json!(true) {
            if started.elapsed() > WAIT {
                let seen = text(s, &state).await?;
                return Err(format!("{what}: {seen:?}, not {wanted:?}").into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Ok(())
    };
    let focus = "document.querySelector(arguments[0]).focus();";
    s.run(focus, &[json!(button)]).await?;
    s.press(ENTER).await?;
    is("the menu opens", "true true Open").await?;
    s.press(ARROW_UP).await?;
    is("up from the first", "true true Copy document link").await?;
    s.press(ARROW_DOWN).await?;
    s.press(ARROW_DOWN).await?;
    is("down twice", "true true Preview").await?;
    s.press(ESCAPE).await?;
    is("Escape", "false false the button").await?;

    // Copy document ID, the fourth item.
    s.press(ENTER).await?;
    for _ in 0..3 {
        s.press(ARROW_DOWN).await?;
    }
    is("the fourth item", "true true Copy document ID").await?;
    s.press(ENTER).await?;
    is("the choice", "false false the button").await?;
    wait_words(s, "#live-region", "Copied the document ID").await?;
    let copied = text(s, "return window.joedocsCopied;").await?;
    ensure(copied == id, || format!("copied {copied:?}"))?;

    // The preview, from the menu.
    s.press(ENTER).await?;
    s.press(ARROW_DOWN).await?;
    s.press(ENTER).await?;
    let shown = "[data-board-preview]:popover-open";
    let question = format!("{shown} .bcard-reason");
    wait_words(s, &question, "? 2 questions for you").await?;
    wait_words(s, &format!("{shown} .bcard-id"), &id).await?;
    let covers = s
        .run(
            "const box = document.querySelector('[data-board-preview]').getBoundingClientRect(); const card = document.getElementById('card-' + arguments[0]).getBoundingClientRect(); return box.left < card.right && box.right > card.left && box.top < card.bottom && box.bottom > card.top;",
            &[json!(id)],
        )
        .await?;
    ensure(covers == json!(false), || {
        "the preview covers its card".to_owned()
    })?;
    s.press(ESCAPE).await?;
    s.wait_for(
        "the preview to close",
        "return !document.querySelector('[data-board-preview]').matches(':popover-open');",
        WAIT,
    )
    .await?;
    // And by itself, when the pointer rests on the card.
    s.hover(&s.find(&format!("#card-{id}")).await?).await?;
    wait_words(s, &question, "? 2 questions for you").await
}

in_both!(
    chrome_the_light_waits_for_the_rest,
    firefox_the_light_waits_for_the_rest,
    "lights-rest",
    the_light_waits_for_the_rest
);
in_both!(
    chrome_the_light_follows_the_answers,
    firefox_the_light_follows_the_answers,
    "board-answers",
    the_light_follows_the_answers
);
in_both!(
    chrome_a_board_refresh_keeps_the_cards,
    firefox_a_board_refresh_keeps_the_cards,
    "board-refresh",
    a_refresh_keeps_the_cards
);
in_both!(
    chrome_a_folded_row_stays_folded,
    firefox_a_folded_row_stays_folded,
    "board-fold",
    a_folded_row_stays_folded
);
in_both!(
    chrome_a_cards_menu_and_its_preview,
    firefox_a_cards_menu_and_its_preview,
    "board-menu",
    a_cards_menu_and_its_preview
);
