//! Restore on the History tab, for a file that has another name now
//! (JD-179 D-23): the dialog says so, and the file gets its old name back.

use serde_json::json;

use super::common::TestResult;
use super::webdriver::Browser;
use super::{Page, WAIT, ensure, in_browser};

async fn a_renamed_file_gets_its_old_name_back(page: &Page) -> TestResult<()> {
    let server = &page.server;
    server
        .mcp(
            "new_document",
            json!({
                "project": "demo", "type": "notes", "status": "draft",
                "title": "Folder", "content": "Text.\n",
            }),
        )
        .await?;
    for (tool, arguments) in [
        (
            "new_document_file",
            json!({ "document_id": "DEMO-1", "file": "first", "content": "First text.\n" }),
        ),
        (
            "archive_document_file",
            json!({ "document_id": "DEMO-1", "file": "first" }),
        ),
    ] {
        server.mcp(tool, arguments).await?;
    }
    let s = &page.session;
    let history = "/admin/documents/DEMO-1/history?file=";
    // Back from the archive, with the page itself, then renamed.
    s.goto(&server.url(&format!("{history}first"))).await?;
    s.click(&s.find("button[commandfor=\"restore-2\"]").await?)
        .await?;
    s.click(&s.find("#restore-2 button[type=submit]").await?)
        .await?;
    s.wait_across_pages(
        "the file to be back",
        "return location.search.includes('done=restored') && document.body.textContent.includes('First text.');",
        WAIT,
    )
    .await?;
    server
        .mcp(
            "rename_document",
            json!({
                "document_id": "DEMO-1", "file": "first", "new_file": "second",
                "expected_revision": 4,
            }),
        )
        .await?;
    s.goto(&server.url(&format!("{history}second"))).await?;
    s.click(&s.find("button[commandfor=\"restore-2\"]").await?)
        .await?;
    let said = s
        .run(
            "const dialog = document.getElementById('restore-2');
             return dialog.matches(':modal') ? dialog.innerText : 'not open';",
            &[],
        )
        .await?;
    let said = said.as_str().unwrap_or_default();
    ensure(
        said.contains("This file is now called second. It gets its old name back: first."),
        || format!("the dialog says: {said}"),
    )?;
    s.click(&s.find("#restore-2 button[type=submit]").await?)
        .await?;
    s.wait_across_pages(
        "the file under its old name",
        "return location.search.includes('file=first')
           && document.body.textContent.includes('Restored first as it was at revision 2');",
        WAIT,
    )
    .await?;
    let files = server
        .mcp("list_document_files", json!({ "document_id": "DEMO-1" }))
        .await?;
    ensure(!files.to_string().contains("second"), || files.to_string())
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_a_renamed_file_gets_its_old_name_back() -> TestResult<()> {
    in_browser(
        Browser::Chrome,
        "restore-renamed",
        a_renamed_file_gets_its_old_name_back,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_a_renamed_file_gets_its_old_name_back() -> TestResult<()> {
    in_browser(
        Browser::Firefox,
        "restore-renamed",
        a_renamed_file_gets_its_old_name_back,
    )
    .await
}
