//! "On this page" in a browser (JD-173 STEP-08): each level starts further
//! right than the one above it.

use super::*;

/// Where the text of the list's links starts, in pixels, in the page's
/// order.
const STARTS: &str = "return Array.from(document.querySelectorAll('.toc a'), (link) => {
  const range = document.createRange();
  range.selectNodeContents(link);
  return Math.round(range.getBoundingClientRect().left);
});";

async fn each_level_starts_further_right(page: &Page) -> TestResult<()> {
    let body = "# One\n\n## Two\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six\n\n## Two\n";
    let id = page.server.new_document("Levels", body).await?;
    let s = &page.session;
    for (width, height) in [(1280, 900), (390, 844)] {
        s.window_size(width, height).await?;
        page.goto(&format!("/admin/documents/{id}")).await?;
        let starts = s.run(STARTS, &[]).await?;
        let starts: Vec<i64> = serde_json::from_value(starts)?;
        let [levels @ .., last] = starts.as_slice() else {
            return Err("no list".into());
        };
        ensure(levels.len() == 6, || format!("{width} px: {starts:?}"))?;
        // The same step for each level, at least 8 px.
        let steps: Vec<i64> = levels.windows(2).map(|pair| pair[1] - pair[0]).collect();
        ensure(steps.iter().all(|step| *step >= 8), || {
            format!("{width} px: {starts:?}")
        })?;
        ensure(
            steps.iter().max().unwrap_or(&0) - steps.iter().min().unwrap_or(&0) <= 1,
            || format!("{width} px: the steps differ: {steps:?}"),
        )?;
        ensure(*last == levels[1], || {
            format!("{width} px: one level, two places: {starts:?}")
        })?;
    }
    Ok(())
}

const EVERY_LEVEL: &[(&str, &str)] = &[("JOEDOCS__ADMIN__WEB_TOC_DEPTH", "6")];

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn chrome_each_level_starts_further_right() -> TestResult<()> {
    in_browser_with(
        Browser::Chrome,
        "on-this-page",
        EVERY_LEVEL,
        each_level_starts_further_right,
    )
    .await
}

#[tokio::test]
#[ignore = "drives a real browser; run `just test-browser`"]
async fn firefox_each_level_starts_further_right() -> TestResult<()> {
    in_browser_with(
        Browser::Firefox,
        "on-this-page",
        EVERY_LEVEL,
        each_level_starts_further_right,
    )
    .await
}
