//! Questions that wait light the Board by themselves (JD-179 STEP-12):
//! what a card says in every case of D-15, beside the other reasons, on
//! the Overview, in the preview and on the link map.

use joedocs::document::front_matter::Fields;
use joedocs::store::{AnswersResponse, NewDocument, NewFile, Update};
use serde_json::{Value, json};

use super::answers::{ASKED, Browser, FEEDBACK, SUBMIT, agent, asking, rewrite};
use super::*;

/// The Board with every status, closed ones too.
const ALL: &str = "/admin/board?status=draft,review,approved,done";

/// The marks of the three kinds of reason.
const ASKS: &str = "<span class=\"request-mark\" aria-hidden=\"true\">&#9670;</span>";
const QUESTIONS: &str = "<span class=\"question-mark\" aria-hidden=\"true\">?</span>";
const FLAG: &str = "<span aria-hidden=\"true\">&#9873;</span>";

fn fields(value: Value) -> Fields {
    match value {
        Value::Object(map) => map.into_iter().collect(),
        _ => Fields::new(),
    }
}

/// [`asking`], with questions in the main file only.
fn asking_in_one_file(store: &mut Store) -> TestResult<()> {
    asking(store)?;
    store.archive_file(&agent(), "JD-1", "item", None, None)?;
    Ok(())
}

/// What the card of `id` says and how it is lit: its classes, and its
/// `data-attention`.
async fn light(server: &Server, cookie: &str, id: &str) -> TestResult<(String, String)> {
    let board = server.get(ALL, Some(cookie)).await?;
    assert_eq!(html_problems(&board.body), Vec::<String>::new());
    let card = board_card(&board.body, id);
    let value = |name: &str| {
        let marker = format!("{name}=\"");
        let after = card.split_once(&marker).map_or("", |(_, after)| after);
        after.split('"').next().unwrap_or_default().to_owned()
    };
    Ok((value("class"), value("data-attention")))
}

/// Every case of D-15, on a card. Two people answer, and an agent asks
/// back and changes the questions.
#[tokio::test]
async fn a_card_says_how_many_questions_wait() -> TestResult<()> {
    let (server, alice, bob) = start_with_two_users_on(asking_in_one_file).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let bob = Browser::of(&server, "bob", &bob).await?;
    let says = async |what: &str| -> TestResult<()> {
        let class = if what.is_empty() {
            "bcard"
        } else {
            "bcard bcard-attention bcard-questions"
        };
        let shown = light(&server, &alice.cookie, "JD-1").await?;
        assert_eq!(shown, (class.to_owned(), what.to_owned()));
        Ok(())
    };
    let needed = [("D-2", Some("yes"), "", 0)];
    let revoke = async |who: &Browser<'_>, number: u64| -> TestResult<()> {
        let path = format!("/admin/documents/JD-1/answers/{number}/revoke");
        assert_eq!(who.post(&path, &[]).await?.status, 303, "{number}");
        Ok(())
    };

    // Needed or not, whoever looks.
    says("5 questions for you").await?;
    // A set of either person answers them all, the optional ones left open
    // too, until none counts any more.
    alice.save(&needed).await?;
    assert_eq!(alice.send(SUBMIT).await?.status, 200);
    says("").await?;
    bob.save(&needed).await?;
    assert_eq!(bob.send(SUBMIT).await?.status, 200);
    revoke(&alice, 1).await?;
    says("").await?;
    revoke(&bob, 2).await?;
    says("5 questions for you").await?;

    // Feedback: only the Needed questions it leaves open.
    alice.save(&[("D-2", Some(""), "Ask Sam.", 0)]).await?;
    assert_eq!(alice.send(FEEDBACK).await?.status, 200);
    says("1 question still open").await?;
    // An agent asks back, and that waits too.
    let back = AnswersResponse::Return("D-1: which red?");
    beside(&server)?.respond_to_answers(&agent(), "JD-1-3", back)?;
    says("1 question still open, and a question about your answers").await?;
    bob.save(&needed).await?;
    assert_eq!(bob.send(SUBMIT).await?.status, 200);
    says("A question about your answers").await?;
    beside(&server)?.respond_to_answers(&agent(), "JD-1-4", back)?;
    says("2 questions about your answers").await?;
    revoke(&alice, 3).await?;
    says("A question about your answers").await?;
    beside(&server)?.respond_to_answers(&agent(), "JD-1-4", AnswersResponse::Accept)?;
    says("").await?;

    // Only what changed, or is new, waits again: an accepted set too.
    let other = ASKED.replace("Which colour?", "Which paint?");
    rewrite(&server, &other)?;
    says("1 question for you").await?;
    rewrite(
        &server,
        &format!("{other}- And then? <!-- ua:D-6 required -->\n"),
    )?;
    says("2 questions for you").await?;
    rewrite(&server, "Nothing to ask any more.\n")?;
    says("").await?;
    server.stop().await
}

/// JD-1 and JD-2 ask in a file of their own only; JD-3 is closed; JD-4 to
/// JD-7 have a question and other reasons; JD-8 links to them all.
fn reasons_fixture(store: &mut Store) -> TestResult<()> {
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let question = "Go on? <!-- ua:Q-1 yesno -->\n";
    let flag = json!({"attention": "Decide <it>"});
    let request = json!({"approval_requested": "Approve <it>"});
    let both = json!({"attention": "Decide <it>", "approval_requested": "Approve <it>"});
    let all = "See JD-1, JD-2, JD-3, JD-4 and JD-7.\n";
    for (title, status, content, front) in [
        ("File", "review", "Text.\n", json!({})),
        ("Files", "review", "Text.\n", json!({})),
        ("Closed", "done", question, json!({})),
        ("Every", "review", question, both),
        ("Asks", "review", question, request),
        ("Flag", "review", question, flag),
        ("Question", "review", question, json!({})),
        ("Links", "review", all, json!({})),
    ] {
        store.create(
            &agent(),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("notes".into()),
                status: Some(status.into()),
                title: title.into(),
                content: content.into(),
                front_matter: fields(front),
                multifile: true,
                ..NewDocument::default()
            },
        )?;
    }
    for (id, file) in [("JD-1", "items/a"), ("JD-2", "items/a"), ("JD-2", "b")] {
        store.create_file(
            &agent(),
            &NewFile {
                document_id: id.into(),
                file: file.into(),
                content: question.into(),
                ..NewFile::default()
            },
        )?;
    }
    Ok(())
}

/// The lines of a document with every reason: orange, blue-green, yellow.
fn every_line() -> [String; 3] {
    [
        format!("{ASKS} Approval requested: Approve &#60;it&#62;"),
        format!("{QUESTIONS} 1 question for you"),
        format!("{FLAG} Decide &#60;it&#62;"),
    ]
}

/// The lines of a card: those of a flag in its colour, the others in the
/// text's.
fn on_card(lines: &[&String]) -> String {
    let shown = lines.iter().map(|line| {
        let plain = if line.starts_with(FLAG) {
            ""
        } else {
            " bcard-asks"
        };
        format!("<p class=\"bcard-reason{plain}\">{line}</p>")
    });
    shown.collect()
}

fn has(text: &str, part: &str) {
    assert!(text.contains(part), "{part}: {text}");
}

/// A card says every reason, the most pressing first, and takes its colour.
#[tokio::test]
async fn a_card_says_every_reason_and_takes_the_colour_of_the_first() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(reasons_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice).await?;
    let board = server.get(ALL, Some(&alice)).await?;
    assert_eq!(html_problems(&board.body), Vec::<String>::new());
    has(&board.body, "data-lit=\"6\"");
    let [request, question, flag] = &every_line();
    let two = question.replace("1 question", "2 questions");
    for (id, colour, lines) in [
        ("JD-1", "bcard-questions", vec![question]),
        ("JD-2", "bcard-questions", vec![&two]),
        ("JD-4", "bcard-request", vec![request, question, flag]),
        ("JD-5", "bcard-request", vec![request, question]),
        ("JD-6", "bcard-questions", vec![question, flag]),
        ("JD-7", "bcard-questions", vec![question]),
    ] {
        let card = board_card(&board.body, id);
        has(card, &format!("class=\"bcard bcard-attention {colour}\""));
        has(card, &on_card(&lines));
        assert_eq!(card.matches("bcard-reason").count(), lines.len(), "{card}");
        // The preview says the same.
        let preview = format!("/admin/board/preview/{id}?set=all");
        let preview = server.get(&preview, Some(&alice)).await?;
        has(&preview.body, &on_card(&lines));
    }
    has(
        board_card(&board.body, "JD-4"),
        "data-attention=\"Approval requested: Approve &#60;it&#62; · 1 question for you · Decide &#60;it&#62;\"",
    );
    let only = format!("{ALL}&attention=1");
    let only = server.get(&only, Some(&alice)).await?;
    assert_eq!(
        board_cards(&only.body),
        ["JD-7", "JD-6", "JD-5", "JD-4", "JD-2", "JD-1"]
    );

    let overview = server.get("/admin/", Some(&alice)).await?;
    assert_eq!(html_problems(&overview.body), Vec::<String>::new());
    let panel = "aria-labelledby=\"attention-heading\"";
    let panel = segment(&overview.body, panel, "</section>");
    has(
        panel,
        &format!("<td>{request}<br>{question}<br>{flag}</td>"),
    );
    has(panel, &format!("<td>{two}</td>"));
    let project = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    has(&project.body, "attention=1\">6</a></dd>");
    // The link map's cards are the Board's.
    let links = server.get("/admin/documents/JD-8", Some(&alice)).await?;
    has(&links.body, &on_card(&[request, question, flag]));
    has(&links.body, &on_card(&[&two]));
    server.stop().await
}

/// A closed document asks nobody, wherever it is shown, and asks again when
/// it is opened again.
#[tokio::test]
async fn a_closed_document_stays_dark() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(reasons_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice).await?;
    let dark = ("bcard".to_owned(), String::new());
    assert_eq!(light(&server, &alice, "JD-3").await?, dark);
    let preview = "/admin/board/preview/JD-3?set=all";
    let shown = server.get(preview, Some(&alice)).await?;
    assert!(!shown.body.contains("bcard-reason"), "{}", shown.body);
    let links = server.get("/admin/documents/JD-8", Some(&alice)).await?;
    let marker = "<span class=\"bcard-id\">JD-3</span>";
    let card = segment(&links.body, marker, "Open JD-3");
    has(card, "badge-status-done");
    assert!(!card.contains("bcard-reason"), "{card}");

    let open = |status: &str| -> TestResult<()> {
        let status = fields(json!({ "status": status }));
        beside(&server)?.change_front_matter(&agent(), "JD-3", &status, &[], None)?;
        Ok(())
    };
    open("review")?;
    assert_eq!(
        light(&server, &alice, "JD-3").await?.1,
        "1 question for you"
    );
    open("done")?;
    assert_eq!(light(&server, &alice, "JD-3").await?, dark);
    server.stop().await
}

/// A question in another file lights the document's card, whose page links
/// to it, until the file leaves the document.
#[tokio::test]
async fn a_question_in_another_file_is_a_link_away() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(reasons_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice).await?;
    let board = server.get(ALL, Some(&alice)).await?;
    has(
        board_card(&board.body, "JD-1"),
        "href=\"/admin/documents/JD-1\"",
    );
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    has(
        &page.body,
        "href=\"/admin/documents/JD-1?file=items%2Fa#q-Q-1\"",
    );
    beside(&server)?.archive_file(&agent(), "JD-1", "items/a", None, None)?;
    let dark = ("bcard".to_owned(), String::new());
    assert_eq!(light(&server, &alice, "JD-1").await?, dark);
    // An archived document has no card, and one asked elsewhere counts for
    // itself only.
    beside(&server)?.archive(&agent(), "JD-2", "Over.")?;
    let board = server.get(ALL, Some(&alice)).await?;
    has(&board.body, "data-lit=\"4\"");
    server.stop().await
}

/// A project whose documents ask is no one else's: a Board of another
/// project counts nothing of it, and an empty one nothing at all.
#[tokio::test]
async fn questions_light_only_the_projects_shown() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(|store| {
        reasons_fixture(store)?;
        store.add_project("other", "OT", None)?;
        store.create(
            &agent(),
            NewDocument {
                project: "other".into(),
                doc_type: Some("notes".into()),
                title: "Other".into(),
                content: ASKED.into(),
                multifile: true,
                ..NewDocument::default()
            },
        )?;
        Ok(())
    })
    .await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &alice).await?;
    for (project, lit) in [("other", 1), ("joedocs", 6), ("joedocs,other", 7)] {
        let path = format!("{ALL}&project={project}");
        let board = server.get(&path, Some(&alice)).await?;
        has(&board.body, &format!("data-lit=\"{lit}\""));
    }
    let mut store = beside(&server)?;
    let revision = store.document_info("OT-1")?.revision;
    store.update(
        &agent(),
        Update {
            id: "OT-1".into(),
            content: "Nothing.\n".into(),
            expected_revision: revision,
            front_matter: Fields::new(),
            summary: None,
        },
    )?;
    let board = format!("{ALL}&project=other");
    let board = server.get(&board, Some(&alice)).await?;
    has(&board.body, "data-lit=\"0\"");
    server.stop().await
}
