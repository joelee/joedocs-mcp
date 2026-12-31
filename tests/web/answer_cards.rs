//! Sets of answers on the Comments tab (JD-179 STEP-11): where each stands
//! in words, whose buttons it has, and the accepted ones at the top.

use joedocs::document::front_matter::Fields;
use joedocs::store::{AnswersResponse, CommentsRequest, NewComment, NewFile};

use super::answering::{element, opening, page_of, repeated_ids, words};
use super::answers::{
    ASKED, Browser, FEEDBACK, FORM, REVOKE, SECRET, SUBMIT, agent, answers, asking, json_of,
    rewrite, server_with_people,
};
use super::*;

const TAB: &str = "/admin/documents/JD-1/comments";

/// Comment `number` on the tab.
fn card(html: &str, number: u64) -> &str {
    element(html, &format!("id=\"c{number}\""))
}

/// Where the answers in comment `number` stand, in words.
fn status(html: &str, number: u64) -> String {
    words(element(card(html, number), "class=\"ua-status\""))
}

/// The words of its buttons and links.
fn actions(html: &str, number: u64) -> String {
    words(element(card(html, number), "class=\"comment-actions\""))
}

/// Today, as the server's records have it.
fn today(html: &str) -> &str {
    let at = html.find("datetime=\"").map_or(0, |at| at + 10);
    &html[at..at + 10]
}

fn respond(server: &Server, id: &str, how: AnswersResponse<'_>) -> TestResult<()> {
    beside(server)?.respond_to_answers(&agent(), id, how)?;
    Ok(())
}

#[tokio::test]
async fn a_set_says_where_it_stands_and_has_the_buttons_that_work() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    let pam = Browser::of(&server, "pam", &passwords[4]).await?;
    let rita = Browser::of(&server, "rita", &passwords[1]).await?;
    carl.save(&[
        ("D-1", Some("Red"), "", 0),
        ("D-2", Some("no"), "Too loud.", 0),
    ])
    .await?;
    carl.send(SUBMIT).await?;

    let own = page_of(&carl, TAB).await?;
    assert_eq!(html_problems(&own), Vec::<String>::new());
    assert_eq!(repeated_ids(&own), Vec::<String>::new());
    assert_eq!(status(&own, 1), "Submitted Waits for the agent.");
    assert_eq!(actions(&own, 1), "Add feedback Revoke and amend");
    // What it holds: each question with a link to it, the answer and the
    // comment.
    let text = element(card(&own, 1), "comment-body");
    assert!(
        text.contains("href=\"/admin/documents/JD-1#q-D-2\""),
        "{text}"
    );
    assert!(words(text).contains("D-2 Phones too?"), "{text}");
    assert!(words(text).contains("Comment: Too loud."), "{text}");
    let dialog = element(&own, "id=\"revoke-c1\"");
    assert!(words(dialog).contains("Revoke JD-1-1?"), "{dialog}");
    assert!(dialog.contains(&format!("action=\"{REVOKE}\"")), "{dialog}");
    // The others: an admin may not remove it while it stands.
    let others = page_of(&pam, TAB).await?;
    assert_eq!(status(&others, 1), "Submitted Waits for the agent.");
    assert_eq!(actions(&others, 1), "Reply");
    assert!(!others.contains("id=\"revoke-c1\""), "revoking by another");
    assert_eq!(actions(&page_of(&rita, TAB).await?, 1), "");

    respond(
        &server,
        "JD-1-1",
        AnswersResponse::Return("D-1: which <b>red</b>?"),
    )?;
    let own = page_of(&carl, TAB).await?;
    assert_eq!(
        status(&own, 1),
        "Returned mm-claude asks: D-1: which <b>red</b>?"
    );
    assert!(!own.contains("<b>red</b>"), "markup of an agent's question");
    assert_eq!(actions(&own, 1), "Add feedback Revoke and amend");

    let revoked = carl.post(REVOKE, &[]).await?;
    assert_eq!(revoked.status, 303, "{}", revoked.body);
    let own = page_of(&carl, TAB).await?;
    assert_eq!(
        status(&own, 1),
        format!(
            "Revoked By carl on {}. The agent does not use these answers.",
            today(&own)
        )
    );
    assert_eq!(actions(&own, 1), "Add feedback");
    assert_eq!(actions(&page_of(&pam, TAB).await?, 1), "Reply Remove");

    // Feedback, and what replaces it.
    carl.save(&[("D-2", Some(""), "", 0)]).await?;
    carl.send(FEEDBACK).await?;
    let own = page_of(&carl, TAB).await?;
    assert_eq!(
        status(&own, 2),
        "Feedback Not complete: some needed questions have no answer."
    );
    assert_eq!(actions(&own, 2), "Add feedback Revoke and amend");
    carl.save(&[("D-2", Some("yes"), "", 0)]).await?;
    carl.send(SUBMIT).await?;
    let html = page_of(&pam, TAB).await?;
    assert_eq!(status(&html, 2), "Outdated Replaced by JD-1-3 .");
    assert!(card(&html, 2).contains("href=\"#c3\""), "{html}");
    assert_eq!(actions(&html, 2), "Reply Remove");
    assert_eq!(status(&html, 3), "Submitted Waits for the agent.");
    server.stop().await
}

#[tokio::test]
async fn accepted_answers_stand_at_the_top_until_a_question_changes() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    let will = Browser::of(&server, "will", &passwords[3]).await?;
    let pam = Browser::of(&server, "pam", &passwords[4]).await?;
    for person in [&carl, &will] {
        person.save(&[("D-2", Some("no"), "", 0)]).await?;
        person.send(SUBMIT).await?;
    }
    will.post(TAB, &[("content", "Between."), ("reply_to", "JD-1-1")])
        .await?;
    let html = page_of(&pam, TAB).await?;
    assert_eq!(element(&html, "class=\"ua-pins\""), "", "nothing accepted");
    assert!(!html.contains("All comments"), "{html}");

    // The last one accepted comes first, whichever was sent first, also
    // right after the other.
    respond(&server, "JD-1-2", AnswersResponse::Accept)?;
    respond(&server, "JD-1-1", AnswersResponse::Accept)?;
    let html = page_of(&pam, TAB).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(repeated_ids(&html), Vec::<String>::new());
    let pins = element(&html, "class=\"ua-pins\"");
    assert!(opening(pins).contains(" open"), "{}", opening(pins));
    assert!(words(pins).starts_with("Accepted answers (2)"), "{pins}");
    let place = |id: &str| pins.find(id).ok_or(format!("no {id} in the pins"));
    assert!(place("id=\"c1\"")? < place("id=\"c2\"")?, "{pins}");
    // The agent's store has the clock of this computer, not the server's.
    let accepted = status(&html, 1);
    let day = accepted
        .strip_prefix("Accepted By mm-claude on ")
        .and_then(|rest| rest.strip_suffix('.'));
    assert_eq!(day.map(str::len), Some("2026-12-31".len()), "{accepted}");
    assert_eq!(actions(&html, 1), "Reply", "an accepted set stays");
    assert_eq!(actions(&page_of(&carl, TAB).await?, 1), "Add feedback");
    // In their places among the comments, a line each.
    let after = html.find(pins).ok_or("no pins")? + pins.len();
    let rest = &html[after..];
    assert!(words(rest).contains("All comments"), "{rest}");
    assert!(
        words(rest).contains(
            "JD-1-1 Accepted answers, pinned at the top . JD-1-2 Accepted answers, pinned at the top ."
        ),
        "{rest}"
    );
    assert!(rest.contains("href=\"#c1\""), "{rest}");
    assert!(!rest.contains("id=\"c1\""), "twice on the page");
    assert!(rest.contains("id=\"c3\""), "the ordinary comment");
    assert_eq!(status(&html, 3), "", "an ordinary comment");
    // Removing one is refused as well.
    let refused = pam
        .post(&format!("{TAB}/1/remove"), &[("reason", "Old")])
        .await?;
    assert_eq!(refused.status, 409, "{}", refused.body);

    // A question changes: both are back in their places at once.
    rewrite(&server, &ASKED.replace("Which colour?", "Which paint?"))?;
    let html = page_of(&pam, TAB).await?;
    assert_eq!(element(&html, "class=\"ua-pins\""), "");
    assert!(!html.contains("pinned at the top"), "{html}");
    assert_eq!(
        status(&html, 1),
        "Outdated The questions changed since: D-1. mm-claude had accepted it."
    );
    assert_eq!(actions(&html, 1), "Reply", "it was accepted, so it stays");
    let order: Vec<Option<usize>> = (1..=3)
        .map(|n| html.find(&format!("id=\"c{n}\"")))
        .collect();
    assert!(order.is_sorted() && order[0].is_some(), "{order:?}");
    server.stop().await
}

/// An answer and a comment with all that Markdown and Obsidian would read.
const TYPED: &str = "Use %%draft%% only, see [[Other]], ((JD-1)) and JD-1-1.\n\n- **one** <b>two</b> <!-- three -->\n- `four` $five$ #six ~~seven~~ ==eight==\n\n      1. nine_ten_\n> eleven & &amp; twelve ^end\n# Thirteen | fourteen \\ fifteen";

/// What the person wrote in comment `number`, as a browser shows it.
fn texts(html: &str, number: u64) -> Vec<String> {
    let parts = card(html, number).split("<span class=\"ua-text\">").skip(1);
    let text = parts.filter_map(|part| part.split_once("</span>"));
    text.map(|(text, _)| {
        text.replace("&#60;", "<")
            .replace("&#62;", ">")
            .replace("&#38;", "&")
    })
    .collect()
}

/// JD-179 AMD01-AC-08: the tab shows answers and comments as they were
/// typed, and so does a reader of the comment's own text.
#[tokio::test]
async fn answers_read_as_they_were_typed() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    carl.save(&[("D-2", Some("yes"), TYPED, 0), ("D-5", Some(TYPED), "", 0)])
        .await?;
    carl.send(SUBMIT).await?;
    let shown = ["Green", "Yes", TYPED, "30", TYPED];
    let html = page_of(&carl, TAB).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    let on_one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let typed = on_one_line(TYPED);
    let read = words(element(card(&html, 1), "comment-body"));
    assert_eq!(read.matches(&typed).count(), 2, "{read}");
    assert_eq!(texts(&html, 1), shown);

    respond(&server, "JD-1-1", AnswersResponse::Accept)?;
    let html = page_of(&carl, TAB).await?;
    let pins = element(&html, "class=\"ua-pins\"");
    assert_eq!(texts(pins, 1), shown, "pinned");

    let comments = beside(&server)?.list_comments(&CommentsRequest {
        document_id: "JD-1",
        since: 0,
        start: 1,
        limit: 1,
    })?;
    let text = comments.comments[0].content.clone().unwrap_or_default();
    for read in ["%%", "[[", "((", "==", "~~", "**one"] {
        assert!(!text.contains(read), "{read} in {text}");
    }
    // `JoeDocs` reads these of Obsidian's even when each sign is escaped.
    let read_all_the_same = |text: &str| {
        let text = text.replace("\\%", "%").replace("\\=", "=");
        let text = text.replace("\\(", "(").replace("((JD-1))", "");
        text.replace("%%", "").replace("==", "")
    };
    let text = read_all_the_same(&text);
    let fields = [
        ("content", text.as_str()),
        ("project", "joedocs"),
        ("document", "JD-1"),
    ];
    let preview = carl.post("/admin/preview", &fields).await?;
    assert_eq!(preview.status, 200, "{}", preview.body);
    let read = words(&preview.body);
    let typed = on_one_line(&read_all_the_same(TYPED));
    assert_eq!(read.matches(&typed).count(), 2, "{read}\n{typed}");
    server.stop().await
}

/// JD-179 AMD01-AC-09: a question's link leads to it wherever its file is
/// now, and never to another file's.
#[tokio::test]
async fn a_question_is_linked_where_it_is_asked_now() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let given = answers(&[("D-1", Some("yes"), "", 0)]);
    let save = [
        ("file", "item"),
        ("revision", "2"),
        ("base", "0"),
        ("answers", &given),
    ];
    let form = json_of(&alice.post(FORM, &save).await?)?;
    let state = form["state"].as_str().ok_or("no state")?;
    let send = [("file", "item"), ("revision", "2"), ("state", state)];
    let reply = alice.post(SUBMIT, &send).await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let links = async || -> TestResult<(Option<String>, String)> {
        let html = page_of(&alice, TAB).await?;
        let body = element(card(&html, 1), "comment-body");
        let mut links = body.split("href=\"").skip(1);
        let link = links.find_map(|rest| rest.split('"').next().filter(|to| to.contains("#q-")));
        Ok((
            link.map(str::to_owned),
            words(body).replace("JD-1 ,", "JD-1,"),
        ))
    };
    let at = |file: &str| Some(format!("/admin/documents/JD-1?file={file}#q-D-1"));
    let asks = "revision 2: 1 answered. D-1 Is this item done? Answer: Yes";
    let says = |name: &str| format!("Answers to the questions of {name} of JD-1, {asks}");
    assert_eq!(links().await?, (at("item"), says("item")));

    let mut store = beside(&server)?;
    store.rename_file(&agent(), "JD-1", "item", "done/first", None)?;
    assert_eq!(links().await?, (at("done%2Ffirst"), says("done/first")));
    store.create_file(
        &agent(),
        &NewFile {
            document_id: "JD-1".into(),
            file: "item".into(),
            content: "Is this another? <!-- ua:D-1 yesno -->\n".into(),
            ..NewFile::default()
        },
    )?;
    assert_eq!(links().await?.0, at("done%2Ffirst"), "another file there");

    let gone = |name: &str| says(name).replace("D-1 Is", "D-1 (no longer asked) Is");
    let put = |store: &mut Store, content: &str| -> TestResult<()> {
        let expected_revision = Some(store.document_info("JD-1")?.revision);
        store.update_file(
            &agent(),
            "JD-1",
            "done/first",
            content,
            &Fields::new(),
            expected_revision,
            None,
        )?;
        Ok(())
    };
    put(&mut store, "Nothing to ask.\n")?;
    assert_eq!(links().await?, (None, gone("done/first")));
    put(&mut store, "Is it done now? <!-- ua:D-1 yesno -->\n")?;
    assert_eq!(links().await?, (at("done%2Ffirst"), says("done/first")));
    store.archive_file(&agent(), "JD-1", "done/first", None, None)?;
    assert_eq!(links().await?, (None, gone("item")));
    server.stop().await
}

/// JD-179 AMD01-D-02: the first set stays at the top until the agent accepts
/// the one that finishes it.
#[tokio::test]
async fn an_accepted_set_stays_pinned_until_the_next_one_is_accepted() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    carl.save(&[("D-1", Some("Red"), "", 0)]).await?;
    carl.send(FEEDBACK).await?;
    respond(&server, "JD-1-1", AnswersResponse::Accept)?;
    carl.save(&[("D-2", Some("no"), "", 0)]).await?;
    carl.send(SUBMIT).await?;
    let pinned = |html: &str| {
        let pins = element(html, "class=\"ua-pins\"");
        [1, 2].map(|n| pins.contains(&format!("id=\"c{n}\"")))
    };

    let html = page_of(&carl, TAB).await?;
    assert_eq!(pinned(&html), [true, false]);
    assert!(status(&html, 1).starts_with("Accepted By mm-claude on "));
    assert_eq!(status(&html, 2), "Submitted Waits for the agent.");
    assert_eq!(actions(&html, 2), "Add feedback Revoke and amend");

    // Taking the second one back leaves the first as it was.
    let revoked = carl.post(&REVOKE.replace("/1/", "/2/"), &[]).await?;
    assert_eq!(revoked.status, 303, "{}", revoked.body);
    let html = page_of(&carl, TAB).await?;
    assert_eq!(pinned(&html), [true, false]);
    assert!(status(&html, 2).starts_with("Revoked By carl on "));

    carl.send(SUBMIT).await?;
    respond(&server, "JD-1-3", AnswersResponse::Accept)?;
    let html = page_of(&carl, TAB).await?;
    let pins = element(&html, "class=\"ua-pins\"");
    assert!(words(pins).starts_with("Accepted answers (1)"), "{pins}");
    assert!(pins.contains("id=\"c3\""), "{pins}");
    assert_eq!(
        status(&html, 1),
        "Outdated Replaced by JD-1-3 . mm-claude had accepted it."
    );
    assert_eq!(actions(&html, 1), "Add feedback", "it was accepted");
    server.stop().await
}

#[tokio::test]
async fn a_sent_set_has_no_edit_page() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    alice.save(&[("D-2", Some("no"), SECRET, 0)]).await?;
    alice.send(SUBMIT).await?;
    let page = server
        .get(&format!("{TAB}/1/edit"), Some(&alice.cookie))
        .await?;
    assert_eq!(page.status, 400, "{}", page.body);
    assert!(
        words(&page.body).contains("which are not edited"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("<textarea"), "a form for it");
    let sent = alice
        .post(&format!("{TAB}/1"), &[("content", "Other.")])
        .await?;
    assert!(sent.status >= 400, "{}", sent.status);
    assert!(
        page_of(&alice, TAB).await?.contains(SECRET),
        "it was changed"
    );
    server.stop().await
}

#[tokio::test]
async fn a_set_says_that_its_file_has_left_the_document() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let path = "/admin/documents/JD-1/answers";
    let form = server
        .get(&format!("{path}?file=item"), Some(&alice.cookie))
        .await?;
    let state = |reply: &Reply| -> TestResult<String> {
        let form = super::answers::json_of(reply)?;
        Ok(form["state"].as_str().ok_or("no state")?.to_owned())
    };
    assert_eq!(form.status, 200, "{}", form.body);
    let saved = alice
        .post(
            path,
            &[
                ("file", "item"),
                ("revision", "2"),
                ("base", "0"),
                (
                    "answers",
                    &super::answers::answers(&[("D-1", Some("yes"), "", 0)]),
                ),
            ],
        )
        .await?;
    alice
        .post(
            &format!("{path}/submit"),
            &[
                ("file", "item"),
                ("revision", "2"),
                ("state", &state(&saved)?),
            ],
        )
        .await?;
    let html = page_of(&alice, TAB).await?;
    assert_eq!(status(&html, 1), "Submitted Waits for the agent.");
    assert!(
        card(&html, 1).contains("href=\"/admin/documents/JD-1?file=item#q-D-1\""),
        "{html}"
    );
    beside(&server)?.archive_file(&agent(), "JD-1", "item", Some(2), Some("Done with"))?;
    let html = page_of(&alice, TAB).await?;
    assert_eq!(
        status(&html, 1),
        "Submitted Waits for the agent. Its file, item , has left the document."
    );
    // There is nowhere left to correct them: revoking stays on the tab.
    assert_eq!(actions(&html, 1), "Add feedback Revoke");
    let dialog = element(&html, "id=\"revoke-c1\"");
    assert!(words(dialog).contains("marked Revoked."), "{dialog}");
    let revoked = alice.post(REVOKE, &[]).await?;
    assert_eq!(
        revoked.header("location"),
        Some("/admin/documents/JD-1/comments?done=revoked&comment=1#c1")
    );
    let html = page_of(&alice, &format!("{TAB}?done=revoked&comment=1")).await?;
    assert!(html.contains("Comment JD-1-1 revoked."), "{html}");
    assert!(status(&html, 1).starts_with("Revoked By alice on "));
    server.stop().await
}

#[tokio::test]
async fn an_ordinary_comment_has_its_buttons_as_before() -> TestResult<()> {
    let (server, alice, bob) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let bob = Browser::of(&server, "bob", &bob).await?;
    beside(&server)?.add_comment(
        &agent(),
        &NewComment {
            document_id: "JD-1",
            content: "From an agent.",
            reply_to: None,
        },
    )?;
    alice.post(TAB, &[("content", "From a person.")]).await?;
    let html = page_of(&alice, TAB).await?;
    assert_eq!(actions(&html, 1), "Reply Remove");
    assert_eq!(actions(&html, 2), "Reply Edit Remove");
    assert_eq!(actions(&page_of(&bob, TAB).await?, 2), "Reply Remove");
    for part in ["ua-", "All comments", "pinned"] {
        assert!(!html.contains(part), "{part}");
    }
    server.stop().await
}
