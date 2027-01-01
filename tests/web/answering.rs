//! What the document page shows of its questions (JD-179 STEP-10): the
//! control behind each one, the line at the top, the panel, the bar and the
//! check, all from the server; and who gets no controls.

use std::collections::HashSet;

use joedocs::document::front_matter::Fields;
use joedocs::store::{AnswersResponse, NewComment, NewDocument, NewFile, Role};

use super::answers::{
    ASKED, Browser, FEEDBACK, FORM, REVOKE, SECRET, SUBMIT, agent, asking, json_of, rewrite,
    server_with_people,
};
use super::*;

const PAGE: &str = "/admin/documents/JD-1";

/// The questions of the mock-up's sample, without its mistakes.
const SAMPLE: &str = include_str!("../fixtures/questions/sample.md");

fn sample() -> String {
    let mistakes = SAMPLE.find("## What a mistake looks like");
    SAMPLE[..mistakes.unwrap_or(SAMPLE.len())].to_owned()
}

/// The element of `html` whose opening tag holds `attribute`, with all that
/// is in it, or an empty string.
pub(super) fn element<'h>(html: &'h str, attribute: &str) -> &'h str {
    let Some(found) = html.find(attribute) else {
        return "";
    };
    let start = html[..found].rfind('<').unwrap_or(found);
    let name = html[start + 1..]
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut depth = 0_usize;
    let mut at = start;
    while let Some(next) = html[at..].find(&close) {
        depth += html[at..at + next].matches(&open).count();
        at += next + close.len();
        depth = depth.saturating_sub(1);
        if depth == 0 {
            return &html[start..at];
        }
    }
    ""
}

/// The opening tag of an element.
pub(super) fn opening(element: &str) -> &str {
    element.find('>').map_or("", |end| &element[..=end])
}

/// The words of `html`, its tags left out.
pub(super) fn words(html: &str) -> String {
    let mut text = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => {
                tag = false;
                text.push(' ');
            }
            c if !tag => text.push(c),
            _ => {}
        }
    }
    let text = text
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&lt;", "<")
        .replace("&#60;", "<")
        .replace("&gt;", ">")
        .replace("&#62;", ">")
        .replace("&amp;", "&")
        .replace("&#38;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn button<'h>(html: &'h str, id: &str) -> &'h str {
    element(html, &format!("data-ua=\"{id}\""))
}

fn question_form<'h>(html: &'h str, id: &str) -> &'h str {
    element(html, &format!("data-ua-form=\"{id}\""))
}

/// The line at the top of the page.
fn top(html: &str) -> String {
    words(element(html, "data-ua-top"))
}

pub(super) async fn page_of(browser: &Browser<'_>, path: &str) -> TestResult<String> {
    let reply = browser.server.get(path, Some(&browser.cookie)).await?;
    assert_eq!(reply.status, 200, "{path}: {}", reply.body);
    Ok(reply.body)
}

/// IDs that `html` has more than once.
pub(super) fn repeated_ids(html: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    tags(html)
        .iter()
        .filter_map(|tag| tag.get("id").map(str::to_owned))
        .filter(|id| !seen.insert(id.clone()))
        .collect()
}

#[tokio::test]
async fn a_page_shows_a_control_for_each_question() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(repeated_ids(&html), Vec::<String>::new());
    assert!(!html.contains("ua:D-1"), "a marker shows");
    assert!(html.contains("/answers.js\""), "the script is not loaded");

    for id in ["D-1", "D-2", "D-3", "D-4", "D-5"] {
        let button = button(&html, id);
        assert_eq!(words(button), "Answer", "{id}");
        assert!(
            opening(button).contains(&format!("id=\"q-{id}\"")),
            "{button}"
        );
        assert!(
            opening(button).contains("aria-expanded=\"false\""),
            "{button}"
        );
        assert!(
            opening(question_form(&html, id)).contains(" hidden"),
            "{id}"
        );
    }
    assert!(
        button(&html, "D-1").contains("aria-label=\"Answer, D-1: Which colour?\""),
        "{}",
        button(&html, "D-1")
    );
    // Behind the question, in its own list item.
    assert!(html.contains("<li>Which colour? <button"), "{html}");
    assert_eq!(top(&html), "5 questions for you. Start answering");

    // The bar and the panel wait; nothing stands in the right panel yet.
    let bar = element(&html, "data-ua-bar");
    assert!(opening(bar).contains(" hidden"), "{bar}");
    assert!(words(bar).contains("Answered: 0 of 5"), "{bar}");
    let panel = element(&html, "data-ua-panel");
    assert!(opening(panel).contains("role=\"dialog\""), "{panel}");
    assert!(opening(panel).contains(" hidden"), "{panel}");
    assert_eq!(words(element(&html, "data-ua-side")), "");

    let colour = question_form(&html, "D-1");
    let said = words(colour);
    assert!(said.contains("Question 1 of 5 D-1"), "{said}");
    assert!(said.contains("Red Green Suggested Other"), "{said}");
    assert!(!said.contains("Needed"), "{said}");
    assert!(!said.contains("Previous"), "{said}");
    let checked: Vec<String> = tags(colour)
        .iter()
        .filter(|tag| tag.name == "input" && tag.get("checked").is_some())
        .filter_map(|tag| tag.get("value").map(str::to_owned))
        .collect();
    assert_eq!(checked, ["Green"]);
    let phones = words(question_form(&html, "D-2"));
    assert!(phones.contains("D-2 Needed"), "{phones}");
    assert!(phones.contains("Yes No"), "{phones}");
    assert!(phones.contains("Previous"), "{phones}");
    let days = question_form(&html, "D-3");
    assert!(
        tags(days)
            .iter()
            .any(|tag| tag.get("type") == Some("number") && tag.get("value") == Some("30")),
        "{days}"
    );
    assert!(words(days).contains("Suggested: 30"), "{days}");
    assert!(
        !words(question_form(&html, "D-4")).contains("Other"),
        "a strict choice offers Other"
    );
    assert!(question_form(&html, "D-5").contains("<textarea"), "D-5");
    assert!(words(question_form(&html, "D-5")).contains("Finish"));
    server.stop().await
}

#[tokio::test]
async fn an_answer_shows_everywhere_and_the_reply_says_the_same() -> TestResult<()> {
    let (server, alice, bob) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let given = [
        ("D-1", Some("Red"), "", 0),
        ("D-2", Some("yes"), "Soon.", 0),
        ("D-5", Some(SECRET), "", 0),
    ];
    let saved = json_of(&alice.save(&given).await?)?;
    let parts = saved["parts"].as_str().ok_or("no parts")?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(repeated_ids(&html), Vec::<String>::new());

    for (what, text) in [("page", html.as_str()), ("reply", parts)] {
        let red = button(text, "D-1");
        assert_eq!(words(red), "✓ Red", "{what}");
        assert!(opening(red).contains("ua-done"), "{what}: {red}");
        assert!(
            red.contains("aria-label=\"✓ Red, D-1: Which colour?\""),
            "{what}: {red}"
        );
        assert_eq!(words(button(text, "D-2")), "✓ Yes", "{what}");
        assert_eq!(words(button(text, "D-3")), "Answer", "{what}");
        let bar = element(text, "data-ua-bar");
        assert!(!opening(bar).contains(" hidden"), "{what}: {bar}");
        assert!(words(bar).contains("Answered: 3 of 5"), "{what}: {bar}");
        let side = words(element(text, "data-ua-side"));
        assert_eq!(
            side,
            format!("User response D-1 Red D-2 Yes D-3 open D-4 open D-5 {SECRET}"),
            "{what}"
        );
        assert_eq!(top(text), "5 questions for you. Continue", "{what}");
        let phones = question_form(text, "D-2");
        assert!(phones.contains("\nSoon.</textarea>"), "{what}: {phones}");
        assert!(
            tags(phones)
                .iter()
                .any(|tag| tag.name == "details" && tag.get("open").is_some()),
            "{what}: a written comment is folded"
        );
        // The check before sending, in its groups.
        let check = words(element(text, "data-ua-check"));
        for group in [
            "Your answers (3)",
            "Suggestions you have not confirmed (1)",
            "Left without an answer (1)",
            "They are posted on JD-1 as one comment, under your name.",
            "Comment: Soon.",
            "Submit answers",
        ] {
            assert!(check.contains(group), "{what}: {group} in {check}");
        }
        assert!(!check.contains("Send as feedback"), "{what}: {check}");
    }

    // Nobody else sees any of it before it is sent.
    let bob = Browser::of(&server, "bob", &bob).await?;
    let html = page_of(&bob, PAGE).await?;
    assert!(!html.contains(SECRET), "another person's unsent answer");
    assert_eq!(top(&html), "5 questions for you. Start answering");
    assert_eq!(words(button(&html, "D-1")), "Answer");
    server.stop().await
}

#[tokio::test]
async fn an_answer_of_ones_own_goes_under_other() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    // An agent that writes Other among the choices means the page's own.
    rewrite(
        &server,
        "Which colour? <!-- ua:D-1 select:Red,other -->\n\nWhich half? <!-- ua:D-2 select-strict:Left,Other -->\n",
    )?;
    alice.save(&[("D-1", Some("Mauve"), "", 0)]).await?;
    let html = page_of(&alice, PAGE).await?;
    let colour = question_form(&html, "D-1");
    assert_eq!(words(colour).to_lowercase().matches("other").count(), 1);
    assert!(
        tags(colour)
            .iter()
            .any(|tag| tag.get("type") == Some("text") && tag.get("value") == Some("Mauve")),
        "{colour}"
    );
    assert!(words(question_form(&html, "D-2")).contains("Left Other"));
    server.stop().await
}

#[tokio::test]
async fn sent_answers_are_read_only_and_say_where_they_stand() -> TestResult<()> {
    let (server, alice, bob) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let bob = Browser::of(&server, "bob", &bob).await?;
    alice
        .save(&[("D-1", Some("Red"), "", 0), ("D-2", Some("no"), "", 0)])
        .await?;
    let sent = json_of(&alice.send(SUBMIT).await?)?;
    let parts = sent["form"]["parts"].as_str().ok_or("no parts")?;
    assert!(top(parts).contains("Submitted"), "{parts}");

    let html = page_of(&alice, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(
        top(&html),
        "Submitted You submitted your answers as JD-1-1 , at revision 2. Amend answers"
    );
    assert!(html.contains("href=\"/admin/documents/JD-1/comments#c1\""));
    assert_eq!(words(button(&html, "D-1")), "Sent: Red");
    assert_eq!(words(button(&html, "D-2")), "Sent: No");
    assert_eq!(words(button(&html, "D-4")), "Not answered");
    let form = question_form(&html, "D-3");
    assert!(
        words(form).contains("30 (suggested, not confirmed)"),
        "{form}"
    );
    assert!(!form.contains("<input"), "{form}");
    assert!(opening(element(&html, "data-ua-bar")).contains(" hidden"));
    // Amending revokes first, and says so.
    let revoke = element(&html, "id=\"ua-revoke\"");
    assert!(words(revoke).contains("Revoke JD-1-1?"), "{revoke}");
    assert!(revoke.contains(&format!("action=\"{REVOKE}\"")), "{revoke}");
    // Someone else sees whose answers stand, and nothing asks them.
    assert_eq!(
        top(&page_of(&bob, PAGE).await?),
        "Submitted alice answered these questions in JD-1-1 ."
    );

    // The agent asks something, then accepts.
    beside(&server)?.respond_to_answers(
        &agent(),
        "JD-1-1",
        AnswersResponse::Return("D-1: which <b>red</b>?"),
    )?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(
        top(&html),
        "Returned mm-claude asks about your answers in JD-1-1 : D-1: which <b>red</b>? Amend answers"
    );
    assert!(
        !html.contains("<b>red</b>"),
        "markup of an agent's question"
    );
    beside(&server)?.respond_to_answers(&agent(), "JD-1-1", AnswersResponse::Accept)?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(
        top(&html),
        "Accepted mm-claude accepted your answers in JD-1-1 , at revision 2. Add feedback"
    );
    assert_eq!(words(button(&html, "D-1")), "Accepted: Red");
    assert_eq!(element(&html, "id=\"ua-revoke\""), "", "accepted answers");
    assert!(
        words(question_form(&html, "D-1"))
            .contains("Accepted answers stay as they are until the agent changes the questions."),
        "{html}"
    );
    server.stop().await
}

/// JD-179 AMD01-AC-02 and AC-03: what an agent accepted stands there as it
/// is, and the page goes on with the rest.
#[tokio::test]
async fn accepted_feedback_goes_on_with_what_is_open() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    let rita = Browser::of(&server, "rita", &passwords[1]).await?;
    carl.save(&[("D-1", Some("Red"), "Not too bright.", 0)])
        .await?;
    carl.send(FEEDBACK).await?;
    beside(&server)?.respond_to_answers(&agent(), "JD-1-1", AnswersResponse::Accept)?;

    let html = page_of(&carl, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(repeated_ids(&html), Vec::<String>::new());
    assert_eq!(
        top(&html),
        "Accepted mm-claude accepted your answers in JD-1-1 : 1 accepted, 1 still open. Continue"
    );
    assert!(
        element(&html, "data-ua-top").contains("data-ua-id=\"D-2\""),
        "{html}"
    );
    assert_eq!(words(button(&html, "D-1")), "Accepted: Red");
    assert_eq!(words(button(&html, "D-2")), "Answer");
    assert_eq!(words(button(&html, "D-3")), "Answer");
    let colour = question_form(&html, "D-1");
    assert_eq!(
        words(colour),
        "Question 1 of 5 D-1 × Which colour? Accepted in JD-1-1 Red Comment: Not too bright. \
         Accepted answers stay as they are until the agent changes the questions. Next"
    );
    assert!(!colour.contains("<input") && !colour.contains("<textarea"));
    assert!(colour.contains("href=\"/admin/documents/JD-1/comments#c1\""));
    // Previous and Next lead to the open ones only.
    assert!(!question_form(&html, "D-2").contains("data-ua-act=\"previous\""));
    assert!(question_form(&html, "D-3").contains("data-ua-act=\"previous\""));
    assert_eq!(
        words(element(&html, "data-ua-side")),
        "User response Accepted JD-1-1 D-1 Red, accepted D-2 needed D-3 open D-4 open D-5 open"
    );
    let bar = element(&html, "data-ua-bar");
    assert!(opening(bar).contains(" hidden"), "nothing new to send");
    let accepted = element(&html, "class=\"ua-group ua-group-accepted\"");
    assert_eq!(
        words(accepted),
        "Accepted already (1) These stay as they are, and are sent along with the others. \
         D-1 Which colour? Red Comment: Not too bright."
    );
    assert!(!element(&html, "data-ua-check").contains("Your answers ("));

    let given = [("D-2", Some("no"), "", 0), ("D-3", Some("45"), "", 0)];
    let saved = json_of(&carl.save(&given).await?)?;
    let parts = saved["parts"].as_str().ok_or("no parts")?;
    assert_eq!(
        top(parts),
        "Accepted mm-claude accepted your answers in JD-1-1 : 1 accepted, nothing needed is \
         open any more. Submit answers"
    );
    let bar = element(parts, "data-ua-bar");
    assert!(!opening(bar).contains(" hidden"), "{bar}");
    assert!(words(bar).contains("Answered: 3 of 5"), "{bar}");

    carl.send(SUBMIT).await?;
    let html = page_of(&carl, PAGE).await?;
    assert_eq!(
        top(&html),
        "Submitted You submitted your answers as JD-1-2 , at revision 2. Amend answers"
    );
    assert_eq!(words(button(&html, "D-1")), "Accepted: Red");
    assert_eq!(words(button(&html, "D-2")), "Sent: No");
    // Amending takes the second set back, and nothing in the first.
    let colour = question_form(&html, "D-1");
    assert!(words(colour).contains("Accepted in JD-1-1"), "{colour}");
    assert!(!colour.contains("Amend answers"), "{colour}");
    let phones = question_form(&html, "D-2");
    assert!(words(phones).contains("Submitted in JD-1-2"), "{phones}");
    assert!(phones.contains("Amend answers"), "{phones}");
    // A reader sees the answer rather than the suggestion it replaced, and
    // the newest set.
    let read = page_of(&rita, PAGE).await?;
    assert_eq!(words(element(&read, "id=\"q-D-1\"")), "Answered: Red");
    assert_eq!(words(element(&read, "id=\"q-D-3\"")), "Answered: 45");
    assert_eq!(
        top(&read),
        "Submitted carl answered these questions in JD-1-2 ."
    );
    let asks = AnswersResponse::Return("D-3: working days?");
    beside(&server)?.respond_to_answers(&agent(), "JD-1-2", asks)?;
    assert_eq!(
        top(&page_of(&rita, PAGE).await?),
        "Returned mm-claude asks about the answers of carl in JD-1-2 : D-3: working days?"
    );

    beside(&server)?.respond_to_answers(&agent(), "JD-1-2", AnswersResponse::Accept)?;
    let html = page_of(&carl, PAGE).await?;
    assert_eq!(
        top(&html),
        "Accepted mm-claude accepted your answers in JD-1-2 , at revision 2. Add feedback"
    );
    assert_eq!(words(button(&html, "D-2")), "Accepted: No");
    let colour = words(question_form(&html, "D-1"));
    assert!(colour.contains("Accepted in JD-1-1"), "{colour}");
    server.stop().await
}

#[tokio::test]
async fn a_question_that_changed_asks_for_another_look() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    let rita = Browser::of(&server, "rita", &passwords[1]).await?;
    let given = [
        ("D-1", Some("Red"), "", 0),
        ("D-2", Some("no"), "", 0),
        ("D-3", Some("7"), "", 0),
        ("D-4", Some("Left"), "", 0),
    ];
    carl.save(&given).await?;
    carl.send(SUBMIT).await?;
    rewrite(
        &server,
        &ASKED
            .replace("Which colour?", "Which colour is best?")
            .replace("ua:D-3 type:number default:30", "ua:D-3 yesno")
            .replace(
                "select-strict:Left,Right -->",
                "select:Top,Bottom -->\n- New? <!-- ua:D-6 yesno -->",
            ),
    )?;
    let html = page_of(&carl, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(
        top(&html),
        "Outdated 3 questions changed and 1 question is new since your answers in JD-1-1 (revision 2). Look at them"
    );
    let colour = button(&html, "D-1");
    assert_eq!(words(colour), "Look again: Red");
    assert!(opening(colour).contains("ua-changed"), "{colour}");
    assert_eq!(words(button(&html, "D-2")), "✓ No");
    assert_eq!(words(button(&html, "D-3")), "Look again");
    let form = words(question_form(&html, "D-1"));
    for said in [
        "This question changed after you answered it (at revision 2).",
        "It was: Which colour?",
        "Your answer then, Red , is filled in. Next keeps it.",
    ] {
        assert!(form.contains(said), "{said} in {form}");
    }
    let days = words(question_form(&html, "D-3"));
    assert!(
        days.contains("You answered: 7") && days.contains("this question takes yes or no"),
        "{days}"
    );
    assert!(days.contains("Move it to my comment"), "{days}");
    let half = question_form(&html, "D-4");
    assert!(
        words(half).contains("is filled in as your own, as it is no longer one of the choices"),
        "{half}"
    );
    let bar = element(&html, "data-ua-bar");
    assert!(!opening(bar).contains(" hidden"), "{bar}");
    let check = words(element(&html, "data-ua-check"));
    for said in [
        "Still needed: D-1, D-3, D-4.",
        "Your answers from before the question changed (2)",
        "It was: Which colour?",
        "Changed since you answered it",
        "Send as feedback",
        "Answer D-1",
    ] {
        assert!(check.contains(said), "{said} in {check}");
    }

    // Sent as feedback, what is open stays open.
    carl.send(FEEDBACK).await?;
    let html = page_of(&carl, PAGE).await?;
    assert!(
        top(&html).starts_with("Feedback You sent feedback as JD-1-2"),
        "{}",
        top(&html)
    );
    assert!(question_form(&html, "D-1").contains("<input"));
    // Who reads them is told which answers nobody confirmed.
    let earlier = "Answer from before the question changed, not confirmed: Red";
    let html = page_of(&rita, PAGE).await?;
    assert_eq!(words(element(&html, "id=\"q-D-1\"")), earlier);
    assert_eq!(words(element(&html, "id=\"q-D-2\"")), "Answered: No");
    let ask = AnswersResponse::Return("Which one?");
    beside(&server)?.respond_to_answers(&agent(), "JD-1-2", ask)?;
    let html = page_of(&carl, PAGE).await?;
    assert_eq!(words(button(&html, "D-1")), "Not confirmed: Red");
    assert_eq!(words(button(&html, "D-2")), "Sent: No");
    let form = words(question_form(&html, "D-1"));
    let said = "Red (your answer from before the question changed, not confirmed)";
    assert!(form.contains(said), "{form}");
    let side = words(element(&html, "data-ua-side"));
    assert!(side.contains("Red, not confirmed"), "{side}");

    // Revoked, the answers are filled in to correct.
    carl.post(&REVOKE.replace("/1/", "/2/"), &[]).await?;
    let html = page_of(&carl, PAGE).await?;
    assert_eq!(
        top(&html),
        "Revoked You revoked JD-1-2 . Its answers are filled in: correct them and submit again. Continue"
    );
    server.stop().await
}

#[tokio::test]
async fn who_may_not_comment_reads_the_answers_without_controls() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    let rita = Browser::of(&server, "rita", &passwords[1]).await?;
    let nothing = page_of(&rita, PAGE).await?;
    assert_eq!(top(&nothing), "5 questions wait for an answer.");
    carl.save(&[("D-1", Some("Red"), "", 0), ("D-2", Some("no"), SECRET, 0)])
        .await?;
    let waiting = page_of(&rita, PAGE).await?;
    assert!(!waiting.contains("Answered:"), "an unsent answer shows");
    assert!(page_of(&carl, PAGE).await?.contains("data-ua=\"D-1\""));
    carl.send(SUBMIT).await?;

    let admin = server.login().await?;
    let admin = server.get(PAGE, Some(&admin)).await?.body;
    for html in [page_of(&rita, PAGE).await?, admin] {
        assert_eq!(html_problems(&html), Vec::<String>::new());
        assert_eq!(repeated_ids(&html), Vec::<String>::new());
        for control in [
            "data-ua=",
            "data-ua-form",
            "data-ua-bar",
            "/answers.js",
            "ua-revoke",
        ] {
            assert!(!html.contains(control), "{control}");
        }
        let said = element(&html, "id=\"q-D-1\"");
        assert_eq!(words(said), "Answered: Red");
        assert!(opening(said).contains("carl in JD-1-1"), "{said}");
        assert_eq!(
            words(element(&html, "id=\"q-D-3\"")),
            "Suggestion taken: 30"
        );
        assert_eq!(words(element(&html, "id=\"q-D-5\"")), "");
        assert_eq!(
            top(&html),
            "Submitted carl answered these questions in JD-1-1 ."
        );
    }

    // An answer to another question than the one asked now is not shown.
    rewrite(&server, &ASKED.replace("Red,Green", "Red,Green,Pink"))?;
    let html = page_of(&rita, PAGE).await?;
    assert_eq!(words(element(&html, "id=\"q-D-1\"")), "");
    assert_eq!(
        words(element(&html, "id=\"q-D-3\"")),
        "Suggestion taken: 30"
    );
    server.stop().await
}

#[tokio::test]
async fn other_views_of_the_document_have_no_controls() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    rewrite(&server, &format!("{ASKED}\nMore.\n"))?;
    alice.save(&[("D-1", Some("Red"), "", 0)]).await?;
    for path in [
        "/admin/documents/JD-1/print",
        "/admin/documents/JD-1/print?version=3",
        "/admin/documents/JD-1?version=2",
        "/admin/documents/JD-1?view=source",
        "/admin/documents/JD-1/history",
        "/admin/documents/JD-1/comments",
    ] {
        let html = page_of(&alice, path).await?;
        for control in ["data-ua", "/answers.js", "✓ Red", "ua-top"] {
            assert!(!html.contains(control), "{control} on {path}");
        }
    }
    // A question in a comment asks nothing.
    let mut store = beside(&server)?;
    store.add_comment(
        &agent(),
        &NewComment {
            document_id: "JD-1",
            content: "Which? <!-- ua:D-9 yesno -->",
            reply_to: None,
        },
    )?;
    let html = page_of(&alice, "/admin/documents/JD-1/comments").await?;
    assert!(!html.contains("data-ua"), "{html}");
    server.stop().await
}

#[tokio::test]
async fn nothing_in_a_question_or_an_answer_becomes_markup() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let bad = "<img src=x onerror=alert(1)>\"'";
    rewrite(
        &server,
        &format!(
            "Which {bad} colour? <!-- ua:D-1 select:\"<script>alert(1)</script>\",\"a' onclick=b\" default:\"a' onclick=b\" -->\n\nWhat else? <!-- ua:D-2 -->\n"
        ),
    )?;
    alice.save(&[("D-2", Some(bad), bad, 0)]).await?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert!(!html.contains("<img src=x"), "an image");
    assert!(!html.contains("<script>"), "a script");
    let handlers: Vec<String> = tags(&html)
        .iter()
        .filter(|tag| tag.get("onclick").is_some() || tag.get("onerror").is_some())
        .map(|tag| tag.name.clone())
        .collect();
    assert_eq!(handlers, Vec::<String>::new());
    // Shown as they are written.
    assert!(
        words(question_form(&html, "D-1")).contains("<script>alert(1)</script>"),
        "{html}"
    );
    alice.send(SUBMIT).await?;
    let html = page_of(&alice, PAGE).await?;
    assert!(!html.contains("<img src=x"), "an image in a sent answer");
    // Nor on the page of who only reads.
    let admin = server.login().await?;
    let html = server.get(PAGE, Some(&admin)).await?.body;
    assert!(!html.contains("<img src=x"), "an image for a reader");
    assert!(
        words(element(&html, "id=\"q-D-2\"")).contains("<img src=x"),
        "{html}"
    );
    server.stop().await
}

#[tokio::test]
async fn the_main_page_names_the_questions_of_the_other_files() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let html = page_of(&alice, PAGE).await?;
    let others = element(&html, "data-ua-others");
    assert_eq!(words(others), "1 question in item .");
    assert!(
        others.contains("href=\"/admin/documents/JD-1?file=item#q-D-1\""),
        "{others}"
    );
    let html = page_of(&alice, "/admin/documents/JD-1?file=item").await?;
    assert_eq!(top(&html), "1 question for you. Start answering");
    assert_eq!(element(&html, "data-ua-others"), "");
    assert_eq!(html.matches("data-ua-form=").count(), 1);
    // Its form is for that file.
    let parts = element(&html, "data-ua-parts");
    assert!(opening(parts).contains("data-file=\"item\""), "{parts}");

    // A closed document asks nobody.
    let revision = beside(&server)?.document_info("JD-1")?.revision;
    let closed = Fields::from_iter([("status".to_owned(), "done".into())]);
    beside(&server)?.change_front_matter(&agent(), "JD-1", &closed, &[], Some(revision))?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(top(&html), "");
    assert_eq!(words(button(&html, "D-1")), "Answer");
    server.stop().await
}

#[tokio::test]
async fn every_question_of_the_sample_has_its_place() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    rewrite(&server, &sample())?;
    let html = page_of(&alice, PAGE).await?;
    assert_eq!(html_problems(&html), Vec::<String>::new());
    assert_eq!(repeated_ids(&html), Vec::<String>::new());
    assert_eq!(html.matches("data-ua=\"").count(), 19);
    assert_eq!(html.matches("data-ua-form=\"").count(), 19);
    let text = element(&html, "class=\"markdown\"");
    assert!(!text.contains("<p></p>"), "an empty paragraph: {text}");

    // A long question has its address where it starts, and its control where
    // it ends.
    let starts = text.find("id=\"q-D-16\"").ok_or("no start")?;
    let first = text
        .find("Which text should a reminder have?")
        .ok_or("no text")?;
    let ends = text.find("data-ua=\"D-16\"").ok_or("no control")?;
    let last = text.find("small phone's lock screen.").ok_or("no end")?;
    assert!(starts < first && first < last && last < ends);
    let long = question_form(&html, "D-16");
    assert!(long.contains("<ol>"), "{long}");
    // A cell with only a marker asks its row and its column's heading.
    assert!(
        words(question_form(&html, "D-12")).contains("Writers (Gets reminders)"),
        "{}",
        question_form(&html, "D-12")
    );
    // The question keeps its links and emphasis.
    let address = question_form(&html, "D-18");
    assert!(
        address.contains("<a href=\"https://example.org/help\""),
        "{address}"
    );
    assert!(address.contains("<strong>exactly</strong>"), "{address}");
    // In a heading, the list of headings leaves the control out.
    let toc = words(element(&html, "aria-labelledby=\"toc-heading\""));
    assert!(
        toc.contains("Should the old settings page stay for a month? Questions in tables"),
        "{toc}"
    );
    server.stop().await
}

#[tokio::test]
async fn the_form_reply_is_what_the_page_shows() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    alice.save(&[("D-1", Some("Red"), "x", 0)]).await?;
    let html = page_of(&alice, PAGE).await?;
    let form = json_of(&server.get(FORM, Some(&alice.cookie)).await?)?;
    let parts = form["parts"].as_str().ok_or("no parts")?;
    for part in ["data-ua-top", "data-ua-side", "data-ua-parts"] {
        assert_eq!(element(&html, part), element(parts, part), "{part}");
    }
    for id in ["D-1", "D-2", "D-3", "D-4", "D-5"] {
        // Only the one in the text has the question's address.
        let shown = button(&html, id).replace(&format!(" id=\"q-{id}\""), "");
        assert_eq!(shown, button(parts, id), "{id}");
    }
    server.stop().await
}

/// JD-179 AMD02-REQ-01: with a revision, the form is that of the file the
/// page shows, wherever that is now and whatever took its path.
#[tokio::test]
async fn a_form_follows_the_file_of_a_revision() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let file_id = async |path: &str| -> TestResult<(String, String)> {
        let form = json_of(&server.get(path, Some(&alice.cookie)).await?)?;
        let parts = element(form["parts"].as_str().ok_or("no parts")?, "data-ua-parts");
        let id = opening(parts)
            .split("data-file-id=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .ok_or("no identity")?;
        Ok((form["file"].to_string(), id.to_owned()))
    };
    let (_, old) = file_id(&format!("{FORM}?file=item")).await?;
    beside(&server)?.rename_file(&agent(), "JD-1", "item", "first", None)?;
    let again = NewFile {
        document_id: "JD-1".into(),
        file: "item".into(),
        content: "Is this item done? <!-- ua:D-1 yesno -->\n".into(),
        ..NewFile::default()
    };
    beside(&server)?.create_file(&agent(), &again)?;
    let then = file_id(&format!("{FORM}?file=item&revision=2")).await?;
    assert_eq!(then, ("\"first\"".to_owned(), old.clone()));
    let (file, new) = file_id(&format!("{FORM}?file=item")).await?;
    assert_eq!(file, "\"item\"");
    assert_ne!(new, old);
    for bad in ["x", "", "0", "9"] {
        let reply = server
            .get(
                &format!("{FORM}?file=item&revision={bad}"),
                Some(&alice.cookie),
            )
            .await?;
        assert_eq!(reply.status, 400, "revision {bad:?}");
    }
    server.stop().await
}

/// JD-179 AMD02-REQ-02: a question's form says what its links lead to, and
/// changes with it; and it never names what the person may not see.
#[tokio::test]
async fn a_form_says_what_its_links_lead_to() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let carl = Browser::of(&server, "carl", &passwords[2]).await?;
    let made = |project: &str, title: &str| NewDocument {
        project: project.into(),
        doc_type: Some("notes".into()),
        title: title.into(),
        content: "Body\n".into(),
        multifile: true,
        ..NewDocument::default()
    };
    {
        let mut store = beside(&server)?;
        store.add_project("secret", "SC", None)?;
        store.create(&agent(), made("secret", "Hidden"))?;
        let item = NewFile {
            document_id: "SC-1".into(),
            file: "item".into(),
            content: "Text\n".into(),
            ..NewFile::default()
        };
        store.create_file(&agent(), &item)?;
        store.set_project_role("test", "secret", "carl", Some(Role::NoAccess))?;
    }
    rewrite(
        &server,
        "Like [[Guide]]? <!-- ua:D-1 -->\n\nOr ((SC-1/item))? <!-- ua:D-2 -->\n\nElse? <!-- ua:D-3 -->\n",
    )?;
    let html = page_of(&carl, PAGE).await?;
    let links = |html: &str, id: &str| opening(question_form(html, id)).contains("data-links=");
    assert!(links(&html, "D-1") && links(&html, "D-2") && !links(&html, "D-3"));
    let of = |html: &str, id: &str, name: &str| {
        let form = opening(question_form(html, id)).to_owned();
        let value = form.split(&format!("{name}=\"")).nth(1).unwrap_or_default();
        value.split('"').next().unwrap_or_default().to_owned()
    };
    let nowhere = of(&html, "D-1", "data-links");
    assert_eq!(of(&html, "D-2", "data-links"), nowhere);
    assert!(!html.contains("SC-1r"), "{html}");
    let asked = of(&html, "D-1", "data-asked");
    let place = of(&html, "D-1", "data-place");

    beside(&server)?.create(&agent(), made("joedocs", "Guide"))?;
    let html = page_of(&carl, PAGE).await?;
    assert_ne!(of(&html, "D-1", "data-links"), nowhere);
    assert_ne!(of(&html, "D-1", "data-asked"), asked);
    assert_eq!(of(&html, "D-1", "data-place"), place);

    // Saved with what an earlier page showed, it is looked at again.
    let at = 1_793_000_000_000_i64;
    let given =
        serde_json::json!([{ "question": "D-1", "answer": "Yes", "at": at, "links": "[\"\"]" }]);
    let form = carl.form().await?;
    let (revision, base) = (form["revision"].to_string(), form["base"].to_string());
    let answers = given.to_string();
    let fields = [
        ("revision", revision.as_str()),
        ("base", base.as_str()),
        ("answers", answers.as_str()),
    ];
    let reply = json_of(&carl.post(FORM, &fields).await?)?;
    assert_eq!(reply["questions"][0]["from"], "previous", "{reply}");
    assert_eq!(reply["questions"][0]["answer"], "Yes", "{reply}");
    server.stop().await
}
