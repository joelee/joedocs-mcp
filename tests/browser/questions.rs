//! The questions of a document (JD-179): the mistake in a marker that the
//! editor's preview names before the text is saved (D-07).

use serde_json::json;

use super::common::TestResult;
use super::webdriver::Browser;
use super::{Page, WAIT, choose_view, editor_ready, ensure, in_browser, sign_in_as_a_user};

/// The mistake that the preview names, once it is `shown` or gone.
async fn the_mistake(page: &Page, shown: bool) -> TestResult<String> {
    let s = &page.session;
    s.wait_for(
        &format!("the preview, a mistake shown: {shown}"),
        &format!(
            "const p = document.querySelector('[data-preview]');
             return !p.hidden && p.getAttribute('aria-busy') === 'false'
               && (p.querySelector('.editor-mistake') !== null) === {shown};"
        ),
        WAIT,
    )
    .await?;
    let said = s
        .run(
            "return document.querySelector('.editor-mistake')?.innerText ?? '';",
            &[],
        )
        .await?;
    Ok(said.as_str().unwrap_or_default().to_owned())
}

async fn write(page: &Page, text: &str) -> TestResult<()> {
    page.session
        .run(
            "const area = document.querySelector('[data-editor] textarea');
             area.value = arguments[0];
             area.dispatchEvent(new Event('input', { bubbles: true }));",
            &[json!(text)],
        )
        .await?;
    Ok(())
}

async fn the_preview_names_a_mistake_in_a_marker(page: &Page) -> TestResult<()> {
    let server = &page.server;
    let text = "Now? <!-- ua:D-1 yesno -->\n";
    server
        .mcp(
            "new_document",
            json!({
                "project": "demo", "type": "notes", "status": "draft",
                "title": "Asks", "content": text,
            }),
        )
        .await?;
    server
        .mcp(
            "new_document_file",
            json!({ "document_id": "DEMO-1", "file": "item", "content": text }),
        )
        .await?;
    sign_in_as_a_user(page).await?;
    let long = "A line of the text.\n\n".repeat(200);
    let good = format!("{long}Now? <!-- ua:D-1 yesno -->\n");
    let bad = good.replace("yesno", "yes/no");
    for address in [
        "/admin/documents/new",
        "/admin/documents/DEMO-1/files/new",
        "/admin/documents/DEMO-1/edit",
        "/admin/documents/DEMO-1/edit?file=item",
    ] {
        page.goto(address).await?;
        editor_ready(page).await?;
        write(page, &bad).await?;
        choose_view(page, "preview").await?;
        let said = the_mistake(page, true).await?;
        ensure(
            said.starts_with(
                "Saving this text will be refused: line 401: <!-- ua:D-1 yes/no --> has the word \"yes/no\"",
            ),
            || format!("{address}: {said}"),
        )?;
        // Beside the text, it stays in view at the preview's end.
        choose_view(page, "side").await?;
        the_mistake(page, true).await?;
        let seen = page
            .session
            .run(
                "const p = document.querySelector('[data-preview]');
                 p.scrollTop = p.scrollHeight;
                 const pane = p.getBoundingClientRect();
                 const notice = p.querySelector('.editor-mistake').getBoundingClientRect();
                 return p.scrollTop > 0 && notice.top >= pane.top && notice.bottom <= pane.bottom;",
                &[],
            )
            .await?;
        ensure(seen == json!(true), || {
            format!("{address}: the mistake scrolled away")
        })?;
        write(page, &good).await?;
        the_mistake(page, false).await?;
    }
    // The last one saves.
    let s = &page.session;
    s.click(
        &s.find("form[action$=\"/edit\"] button[type=submit]")
            .await?,
    )
    .await?;
    s.wait_across_pages(
        "the file, saved",
        "return location.search.includes('done=edited') && document.body.textContent.includes('Now?');",
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_the_preview_names_a_mistake_in_a_marker() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "questions-preview",
        the_preview_names_a_mistake_in_a_marker,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_the_preview_names_a_mistake_in_a_marker() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "questions-preview",
        the_preview_names_a_mistake_in_a_marker,
    )
    .await
}
