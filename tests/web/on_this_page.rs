//! "On this page", the list of headings beside a document and a skill
//! (JD-173 REQ-11).

use joedocs::store::{Actor, NewDocument};

use super::*;

/// JD-1 has every level, JD-2 starts at level 2 and leaves level 3 out,
/// JD-3 has level 4 only, and JD-4 links a heading of JD-1 that the list
/// leaves out by default.
fn levels(store: &mut Store) -> TestResult<()> {
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    for (title, content) in [
        (
            "Levels",
            "# One\n\n## Two\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six\n\n## Two\n",
        ),
        ("From two", "## Start\n\n#### Deep\n\n## End\n"),
        ("Deep only", "#### Four A\n\n#### Four B\n"),
        ("Link", "See ((JD-1#Five)).\n"),
    ] {
        store.create(
            &Actor::new("mm-claude", "claude-code"),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("notes".into()),
                title: title.into(),
                content: content.into(),
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

/// The list's rows, as `step text -> address`; `None` with no list.
fn listed(body: &str) -> Option<Vec<String>> {
    let list = body.split_once("<ul class=\"side-list toc\">")?.1;
    let list = list.split_once("</ul>")?.0;
    let row = |item: &str| {
        let (step, rest) = item.split_once("\"><a href=\"#")?;
        let (address, rest) = rest.split_once("\">")?;
        let (text, _) = rest.split_once("</a>")?;
        Some(format!("{step} {text} -> {address}"))
    };
    Some(
        list.split("<li class=\"toc-")
            .skip(1)
            .map(|item| row(item).unwrap_or_else(|| item.to_owned()))
            .collect(),
    )
}

async fn at_depth(depth: Option<u32>) -> TestResult<(Server, String)> {
    let server = start_full(
        |config| {
            if let Some(depth) = depth {
                config.admin.web_toc_depth = depth;
            }
        },
        levels,
    )
    .await?;
    let cookie = server.login().await?;
    Ok((server, cookie))
}

#[tokio::test]
async fn on_this_page_lists_the_top_levels_one_step_in_for_each() -> TestResult<()> {
    let every = [
        "0 One -> h-one",
        "1 Two -> h-two",
        "2 Three -> h-three",
        "3 Four -> h-four",
        "4 Five -> h-five",
        "5 Six -> h-six",
        "1 Two -> h-two-2",
    ];
    let to = |depth: usize| -> Vec<&str> {
        every
            .iter()
            .filter(|row| usize::from(row.as_bytes()[0] - b'0') < depth)
            .copied()
            .collect()
    };
    for (depth, levels) in [(None, 3), (Some(1), 1), (Some(2), 2), (Some(6), 6)] {
        let (server, cookie) = at_depth(depth).await?;
        let page = server.get("/admin/documents/JD-1", Some(&cookie)).await?;
        assert_eq!(page.status, 200);
        assert_eq!(
            listed(&page.body).ok_or("no list")?,
            to(levels),
            "{depth:?}"
        );
        assert_eq!(html_problems(&page.body), Vec::<String>::new());
        // A heading the list leaves out keeps its address.
        assert!(page.body.contains("<h6 id=\"h-six\""), "{}", page.body);
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_list_starts_at_the_pages_highest_level() -> TestResult<()> {
    let (server, cookie) = at_depth(None).await?;
    let page = server.get("/admin/documents/JD-2", Some(&cookie)).await?;
    assert_eq!(
        listed(&page.body).ok_or("no list")?,
        ["0 Start -> h-start", "0 End -> h-end"]
    );
    // Nothing to list: no empty panel.
    let page = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert_eq!(page.status, 200);
    assert_eq!(listed(&page.body), None);
    assert!(!page.body.contains("On this page"), "{}", page.body);
    // A quick link opens a heading that is not listed.
    let page = server.get("/admin/documents/JD-4", Some(&cookie)).await?;
    assert!(
        page.body.contains("href=\"/admin/documents/JD-1#h-five\""),
        "{}",
        page.body
    );
    server.stop().await?;
    // A level the page leaves out still counts as a step.
    let (server, cookie) = at_depth(Some(4)).await?;
    let page = server.get("/admin/documents/JD-2", Some(&cookie)).await?;
    assert_eq!(
        listed(&page.body).ok_or("no list")?,
        ["0 Start -> h-start", "2 Deep -> h-deep", "0 End -> h-end"]
    );
    let page = server.get("/admin/documents/JD-3", Some(&cookie)).await?;
    assert_eq!(
        listed(&page.body).ok_or("no list")?,
        ["0 Four A -> h-four-a", "0 Four B -> h-four-b"]
    );
    server.stop().await
}

#[tokio::test]
async fn a_skills_page_lists_its_headings_the_same_way() -> TestResult<()> {
    let steps = |body: &str| -> TestResult<Vec<String>> {
        let mut steps: Vec<String> = listed(body)
            .ok_or("no list")?
            .iter()
            .map(|row| row.chars().take(1).collect())
            .collect();
        steps.sort_unstable();
        steps.dedup();
        Ok(steps)
    };
    for (depth, expected) in [(None, vec!["0", "1", "2"]), (Some(1), vec!["0"])] {
        let (server, cookie) = at_depth(depth).await?;
        let page = server
            .get("/admin/skills/joedocs-planner", Some(&cookie))
            .await?;
        assert_eq!(page.status, 200, "{}", page.body);
        assert_eq!(steps(&page.body)?, expected, "{depth:?}");
        assert_eq!(html_problems(&page.body), Vec::<String>::new());
        server.stop().await?;
    }
    Ok(())
}
