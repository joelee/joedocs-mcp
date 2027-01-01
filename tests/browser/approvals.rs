//! Requests for approval answered in a browser (JD-173 STEP-05): by
//! keyboard, with a code, with feedback, and withdrawn.

use super::*;

const ASKED: &str = "Approve <option> A?";

/// A document that asks for an approval, and the user alice signed in with
/// her authenticator's secret, on the document's page.
async fn asking(page: &Page) -> TestResult<(String, Vec<u8>)> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    ask(page, &id, ASKED).await?;
    let secret = sign_in_with_secret(page, "alice").await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    Ok((id, secret))
}

async fn ask(page: &Page, id: &str, text: &str) -> TestResult<()> {
    page.server
        .mcp(
            "change_document_front_matter",
            json!({ "document_id": id, "set": { "approval_requested": text } }),
        )
        .await?;
    Ok(())
}

/// The code after the one the sign-in used, which the server takes as an
/// authenticator's clock may be a step ahead.
fn next_code(secret: &[u8]) -> TestResult<String> {
    Ok(joedocs::totp::code(
        secret,
        joedocs::totp::step_at(now()?) + 1,
    ))
}

fn now() -> TestResult<i64> {
    let since = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(i64::try_from(since.as_secs())?)
}

/// Opens the approval page with the notice's link and Enter.
async fn open_from_the_notice(page: &Page) -> TestResult<()> {
    let s = &page.session;
    s.run(
        "document.querySelector('.approval-notice p + p a').focus();",
        &[],
    )
    .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the approval page",
        "return location.pathname.endsWith('/approvals/new') && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    editor_ready(page).await
}

const FOCUSED: &str =
    "return document.activeElement?.id || document.activeElement?.textContent.trim();";

/// From the notice to the tab without a pointer: Tab goes from the note to
/// the code to the button, Enter in the code sends, a wrong code keeps the
/// note, empties the code and has the focus, and the right one approves.
async fn approve_by_keyboard(page: &Page) -> TestResult<()> {
    let (id, secret) = asking(page).await?;
    let s = &page.session;
    open_from_the_notice(page).await?;
    // Nothing has the focus at first, so nothing hides what is asked.
    let focus = s.run("return document.activeElement === document.body;", &[]);
    ensure(focus.await? == json!(true), || {
        "a field has the focus".into()
    })?;
    s.type_into(&s.find("#approval-note").await?, "Go *ahead*.")
        .await?;
    s.press(TAB).await?;
    let focus = s.run(FOCUSED, &[]).await?;
    ensure(focus == json!("approval-code"), || format!("Tab: {focus}"))?;
    let wrong = crate::codes::wrong_code(&secret, now()?);
    s.type_into(&s.find("#approval-code").await?, &wrong)
        .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the page again, the note kept, the code empty and focused",
        "const code = document.getElementById('approval-code'); return !!document.getElementById('approval-code-error') && document.getElementById('approval-note').value === 'Go *ahead*.' && code.value === '' && document.activeElement === code;",
        WAIT,
    )
    .await?;
    s.type_into(&s.find("#approval-code").await?, &next_code(&secret)?)
        .await?;
    s.press(TAB).await?;
    let focus = s.run(FOCUSED, &[]).await?;
    ensure(focus == json!("Approve revision 2"), || {
        format!("Tab: {focus}")
    })?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the Approvals tab at the approval",
        "return location.hash === '#a1' && document.querySelector('#a1.approval-user strong')?.textContent === 'Approved by alice' && document.querySelector('#a1 .comment-body em')?.textContent === 'ahead';",
        WAIT,
    )
    .await?;
    page.goto(&format!("/admin/documents/{id}")).await?;
    let left = s
        .run(
            "return document.querySelectorAll('.approval-notice, [href*=\"/approvals/new\"]').length;",
            &[],
        )
        .await?;
    ensure(left == json!(0), || format!("{left} signs of the request"))?;
    // Its ID, typed as a quick link in the top bar in any case, opens the
    // record, in view (JD-173 AMD01-REQ-12).
    let typed = format!("(({}-a1))", id.to_lowercase());
    s.type_into(&s.find("#global-search").await?, &typed)
        .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the approval its quick link names",
        &format!(
            "if (location.pathname !== '/admin/documents/{id}/approvals' || location.hash !== '#a1' || document.readyState !== 'complete') return false; const at = document.getElementById('a1').getBoundingClientRect(); return at.top >= 0 && at.top < window.innerHeight;"
        ),
        WAIT,
    )
    .await?;
    Ok(())
}

/// Feedback is written in the editor, with its preview and its draft, from
/// the button beside Actions. When the file changed meanwhile, the page
/// comes back with the text and what changed; the draft goes with the
/// comment.
async fn send_feedback(page: &Page) -> TestResult<()> {
    let (id, _) = asking(page).await?;
    let s = &page.session;
    // It is the next stop after the breadcrumb, and Actions follows it.
    s.run(
        "document.querySelector('.doc-crumbline .crumbs a').focus();",
        &[],
    )
    .await?;
    s.press(TAB).await?;
    let focus = s.run(FOCUSED, &[]).await?;
    ensure(
        focus == json!("Approve or send feedback on the main file"),
        || format!("Tab: {focus}"),
    )?;
    s.press(TAB).await?;
    let focus = s.run(FOCUSED, &[]).await?;
    ensure(focus == json!("doc-actions-button"), || {
        format!("Tab: {focus}")
    })?;
    s.run("document.querySelector('.doc-answer').focus();", &[])
        .await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the approval page",
        "return location.pathname.endsWith('/approvals/new') && document.readyState === 'complete';",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    s.type_into(&s.find("#feedback-text").await?, "Not **yet**.")
        .await?;
    // The draft is there after a reload, and the other part is untouched.
    page.goto(&format!("/admin/documents/{id}/approvals/new"))
        .await?;
    editor_ready(page).await?;
    s.wait_for(
        "the draft to come back",
        "return document.getElementById('feedback-text').value === 'Not **yet**.' && document.getElementById('approval-note').value === '';",
        WAIT,
    )
    .await?;
    choose_view(page, "preview").await?;
    s.wait_for(
        "the preview",
        "return document.querySelector('[data-preview] strong')?.textContent === 'yet';",
        WAIT,
    )
    .await?;
    let more = json!({ "document_id": id, "content": "More words." });
    page.server.mcp("append_to_document", more).await?;
    s.click(&s.find(".comment-form .form-actions button").await?)
        .await?;
    s.wait_across_pages(
        "the page again, with the text and what changed",
        "return document.querySelector('.notice.error a[href*=\"/diff?from=2&to=3\"]') && document.getElementById('feedback-text')?.value === 'Not **yet**.';",
        WAIT,
    )
    .await?;
    editor_ready(page).await?;
    let kept = s.run(
        "return document.getElementById('feedback-text').value === 'Not **yet**.';",
        &[],
    );
    ensure(kept.await? == json!(true), || "the text is gone".into())?;
    s.click(&s.find(".comment-form .form-actions button").await?)
        .await?;
    s.wait_across_pages(
        "the Comments tab at the feedback, marked",
        "return location.hash === '#c1' && document.querySelector('#c1 .comment-resolved')?.textContent.trim() === 'Feedback on the request: Approve <option> A?' && document.querySelector('#c1 .comment-body strong')?.textContent === 'yet';",
        WAIT,
    )
    .await?;
    let drafts = s
        .run(
            "return Object.keys(localStorage).filter(k => k.includes('/approvals/')).length;",
            &[],
        )
        .await?;
    ensure(drafts == json!(0), || format!("{drafts} drafts are left"))?;
    page.goto(&format!("/admin/documents/{id}/approvals"))
        .await?;
    let shown = s
        .run(
            "return document.querySelector('.empty')?.textContent ?? '';",
            &[],
        )
        .await?;
    ensure(
        shown
            .as_str()
            .is_some_and(|t| t.starts_with("No approvals yet")),
        || format!("the tab says {shown}"),
    )
}

/// Withdrawing asks for a reason, not only spaces, and shows it on the
/// tab. The server asks for no code here: a second one would take half a
/// minute to come.
async fn withdraw(page: &Page) -> TestResult<()> {
    asking(page).await?;
    let s = &page.session;
    open_from_the_notice(page).await?;
    s.click(&s.find(".approval-form button").await?).await?;
    s.wait_across_pages(
        "the approval",
        "return location.hash === '#a1' && !!document.getElementById('a1');",
        WAIT,
    )
    .await?;
    s.click(&s.find("#a1 .comment-actions a").await?).await?;
    s.wait_across_pages(
        "the withdraw page, its reason focused",
        "return document.activeElement?.id === 'withdraw-reason';",
        WAIT,
    )
    .await?;
    let reason = s.find("#withdraw-reason").await?;
    s.type_into(&reason, "  ").await?;
    s.press(ENTER).await?;
    s.wait_for(
        "spaces to be refused in the page",
        "return document.getElementById('withdraw-reason').validationMessage.includes('not only spaces');",
        WAIT,
    )
    .await?;
    s.type_into(&reason, "Wrong revision").await?;
    s.press(ENTER).await?;
    s.wait_across_pages(
        "the tab, the approval withdrawn",
        "return location.hash === '#a2' && document.querySelector('#a1 #a2')?.textContent.includes('Wrong revision') && document.querySelector('#a1 .badge')?.textContent === 'Withdrawn' && document.querySelector('.tabs [aria-current]').textContent === 'Approvals (0)';",
        WAIT,
    )
    .await?;
    Ok(())
}

/// The approval page, the tab, the withdraw page and the document fit a
/// narrow window, with a long word in the request and a long file name;
/// each part's button is inside its own card, under its own field.
async fn the_pages_fit_a_narrow_window(page: &Page) -> TestResult<()> {
    let (id, _) = asking(page).await?;
    let long = format!("Approve {} now", "x".repeat(120));
    ask(page, &id, &long).await?;
    let file = format!("amendments/01-{}", "long-".repeat(12));
    page.server
        .mcp(
            "new_document_file",
            json!({ "document_id": id, "file": file, "content": "More.\n",
                    "front_matter": { "approved_by": "Joe Lee", "approval_requested": long } }),
        )
        .await?;
    let s = &page.session;
    s.window_size(390, 900).await?;
    let base = format!("/admin/documents/{id}");
    for path in [
        base.clone(),
        format!("{base}?file={file}"),
        format!("{base}/approvals"),
        format!("{base}/approvals/new"),
        format!("{base}/approvals/new?file={file}"),
        format!("{base}/approvals/1/withdraw"),
    ] {
        fits_narrow(page, &path).await?;
    }
    page.goto(&format!("{base}/approvals/new")).await?;
    let parts = s
        .run(
            "return [...document.querySelectorAll('.card form')].map((form) => {
               const card = form.closest('.card').getBoundingClientRect();
               const field = form.querySelector('textarea').getBoundingClientRect();
               const button = form.querySelector('button[type=submit]').getBoundingClientRect();
               return { button: button.top >= field.bottom && button.bottom <= card.bottom, tall: button.height, top: card.top, bottom: card.bottom };
             });",
            &[],
        )
        .await?;
    let cards = parts.as_array().ok_or("no cards")?;
    ensure(cards.len() == 2, || format!("two parts: {parts}"))?;
    ensure(
        cards.iter().all(|card| card["button"] == json!(true)),
        || format!("a button is not under its field, in its card: {parts}"),
    )?;
    ensure(
        cards[0]["bottom"].as_f64() < cards[1]["top"].as_f64(),
        || format!("the parts touch: {parts}"),
    )
}

/// What each lit card of `arguments[0]` shows: its edge, its glow and its
/// lines' marks and words.
const LIGHTS: &str = "
const text = getComputedStyle(document.body).color;
return arguments[0].map((id) => {
  const card = document.getElementById('card-' + id);
  const style = getComputedStyle(card);
  const lines = [...card.querySelectorAll('.bcard-reason')].map((line) => {
    const mark = line.querySelector('[aria-hidden]');
    return { mark: mark.textContent, colour: getComputedStyle(mark).color, plain: getComputedStyle(line).color === text };
  });
  return { edge: style.borderTopColor, glow: style.boxShadow, moves: style.animationName, lines };
});
";

/// JD-173 AMD01-REQ-10 and JD-179 REQ-09: a card that asks for an approval
/// is orange and one with questions blue-green, whatever else it says; one
/// with only a flag is neither, in both modes. The words of a request and
/// of questions keep the text's colour. `moves` is the glow's animation.
async fn the_lights_can_be_told_apart(page: &Page, moves: &str) -> TestResult<()> {
    let (flag, asks, waits) = ("\u{2691}", "\u{25c6}", "?");
    let question = "Go on? <!-- ua:Q-1 yesno -->\n";
    let request = json!({ "approval_requested": "Approve it" });
    let every = json!({ "attention": "Decide", "approval_requested": "Approve it" });
    let mut cards = Vec::new();
    for (title, text, keys, marks) in [
        (
            "Flag",
            "Text.\n",
            json!({ "attention": "Decide" }),
            vec![flag],
        ),
        ("Asks", "Text.\n", request.clone(), vec![asks]),
        ("Both", "Text.\n", every.clone(), vec![asks, flag]),
        ("Questions", question, json!({}), vec![waits]),
        (
            "Questions and a flag",
            question,
            json!({ "attention": "Decide" }),
            vec![waits, flag],
        ),
        ("Every", question, every, vec![asks, waits, flag]),
    ] {
        let id = page
            .server
            .new_document_with(json!({ "title": title, "content": text, "front_matter": keys }))
            .await?;
        cards.push((id, marks));
    }
    let ids: Vec<&String> = cards.iter().map(|(id, _)| id).collect();
    let s = &page.session;
    for (theme, orange, teal) in [
        ("light", "rgb(230, 81, 0)", "rgb(0, 124, 145)"),
        ("dark", "rgb(255, 122, 0)", "rgb(47, 212, 240)"),
    ] {
        let remember = "localStorage.setItem('joedocs-theme', arguments[0]);";
        s.run(remember, &[json!(theme)]).await?;
        page.goto("/admin/board").await?;
        // The stored theme is set once the page has loaded, and the colours
        // follow with the next frame, under reduced motion too.
        s.wait_for(
            "the theme's colours",
            "return !document.getAnimations().some((moving) => moving instanceof CSSTransition);",
            WAIT,
        )
        .await?;
        let seen = s.run(LIGHTS, &[json!(ids)]).await?;
        // The colour of a flag is the theme's own: neither of the others.
        let in_colour = |colour: &Value, mark: &str| {
            [(asks, orange), (waits, teal)]
                .into_iter()
                .all(|(of, wanted)| (colour == wanted) == (mark == of))
        };
        for (shown, (id, marks)) in seen.as_array().ok_or("no cards")?.iter().zip(&cards) {
            let lines = shown["lines"].as_array().ok_or("no lines")?;
            let told = lines.iter().zip(marks).all(|(line, mark)| {
                line["mark"] == *mark
                    && in_colour(&line["colour"], mark)
                    && line["plain"] == json!(*mark != flag)
            });
            let glow = shown["glow"].as_str().unwrap_or_default();
            ensure(
                in_colour(&shown["edge"], marks[0])
                    && glow.contains(orange) == (marks[0] == asks)
                    && glow.contains(teal) == (marks[0] == waits)
                    && shown["moves"] == moves
                    && lines.len() == marks.len()
                    && told,
                || format!("{theme}, card {id}: {shown}"),
            )?;
        }
    }
    Ok(())
}

async fn the_lights_glow(page: &Page) -> TestResult<()> {
    the_lights_can_be_told_apart(page, "bcard-glow").await
}

async fn the_lights_keep_still(page: &Page) -> TestResult<()> {
    the_lights_can_be_told_apart(page, "none").await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_lights_can_be_told_apart() -> TestResult<()> {
    in_browser(Browser::Chrome, "lights", the_lights_glow).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_lights_can_be_told_apart() -> TestResult<()> {
    in_browser(Browser::Firefox, "lights", the_lights_glow).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_lights_keep_still_under_reduced_motion() -> TestResult<()> {
    let still = the_lights_keep_still;
    in_browser_motion(Browser::Chrome, "lights-reduced", &[], true, still).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_lights_keep_still_under_reduced_motion() -> TestResult<()> {
    let still = the_lights_keep_still;
    in_browser_motion(Browser::Firefox, "lights-reduced", &[], true, still).await
}

/// AC-01 (STEP-06): on an open Board a card lights up when one of its
/// document's files asks for an approval, and goes out when the request is
/// answered elsewhere.
async fn an_open_board_lights_and_goes_out(page: &Page) -> TestResult<()> {
    let id = page.server.new_document("Rollout", "# Rollout\n").await?;
    sign_in_as_a_user(page).await?;
    page.goto("/admin/board").await?;
    let s = &page.session;
    let reason = |text: &str| {
        format!(
            "const card = document.getElementById('card-{id}'); return !!card && (card.querySelector('.bcard-reason')?.textContent.trim() ?? '') === {text:?};"
        )
    };
    s.wait_for("the card, not lit", &reason(""), WAIT).await?;
    page.server
        .mcp(
            "new_document_file",
            json!({ "document_id": id, "file": "notes/one", "content": "One.\n",
                    "front_matter": { "approval_requested": "Approve note one" } }),
        )
        .await?;
    s.wait_for(
        "the card to light up",
        &reason("\u{25c6} Approval requested: Approve note one"),
        WAIT,
    )
    .await?;
    // Another tab approves: its form, sent by this page.
    let sent = s
        .run(
            &format!(
                "return fetch('/admin/documents/{id}/approvals/new?file=notes/one')
                   .then((reply) => reply.text())
                   .then((text) => {{
                     const form = new DOMParser().parseFromString(text, 'text/html').querySelector('.approval-form');
                     return fetch(form.getAttribute('action'), {{ method: 'POST', body: new URLSearchParams(new FormData(form)) }});
                   }})
                   .then((reply) => reply.status + ' ' + new URL(reply.url).search);"
            ),
            &[],
        )
        .await?;
    ensure(sent == json!("200 ?done=approved&approval=1"), || {
        format!("the approval: {sent}")
    })?;
    s.wait_for("the light to go out", &reason(""), WAIT).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_an_open_board_lights_and_goes_out() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "approval-board",
        NO_CODES,
        an_open_board_lights_and_goes_out,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_an_open_board_lights_and_goes_out() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "approval-board",
        NO_CODES,
        an_open_board_lights_and_goes_out,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_approve_by_keyboard() -> TestResult<()> {
    in_browser(Browser::Chrome, "approve-by-keyboard", approve_by_keyboard).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_approve_by_keyboard() -> TestResult<()> {
    in_browser(Browser::Firefox, "approve-by-keyboard", approve_by_keyboard).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_send_feedback() -> TestResult<()> {
    in_browser(Browser::Chrome, "approval-feedback", send_feedback).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_send_feedback() -> TestResult<()> {
    in_browser(Browser::Firefox, "approval-feedback", send_feedback).await
}

/// The server's setting with no codes asked for.
const NO_CODES: &[(&str, &str)] = &[("JOEDOCS__APPROVALS__REQUIRE_TOTP", "false")];

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_withdraw_an_approval() -> TestResult<()> {
    in_browser_with(Browser::Chrome, "approval-withdraw", NO_CODES, withdraw).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_withdraw_an_approval() -> TestResult<()> {
    in_browser_with(Browser::Firefox, "approval-withdraw", NO_CODES, withdraw).await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_approval_pages_fit_a_narrow_window() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "approvals-narrow",
        the_pages_fit_a_narrow_window,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_approval_pages_fit_a_narrow_window() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "approvals-narrow",
        the_pages_fit_a_narrow_window,
    )
    .await
}
