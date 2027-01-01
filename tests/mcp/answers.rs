//! What agents get of the answers to a document's questions (JD-179
//! STEP-06): `answers` in `list_comments`, `respond_to_answers`, and the
//! change reports.

use joedocs::auth::OsRandom;
use joedocs::store::{AnswerChange, AnswerPage, GlobalRole, SaveAnswers, SendAnswers};

use super::*;

const PLAN: &str = "JD-1";
const ITEM: &str = "items/one";
const COLOUR: &str = "Which colour? <!-- ua:D-01 select:Red,Green,Blue default:Blue -->";
const PLACE: &str = "Where does it go? <!-- ua:D-02 required -->";

/// A server whose users `joe` (an admin) and `wendy` (a writer) answer,
/// with the plan JD-1, which asks two questions, and a file that asks one.
pub(super) async fn asking() -> TestResult<(Server, Client)> {
    let server = start_with(|store| {
        store.create_user_as("joe", GlobalRole::Admin, "$argon2id$x", &OsRandom)?;
        store.create_user_as("wendy", GlobalRole::Writer, "$argon2id$x", &OsRandom)?;
        Ok(())
    })
    .await?;
    let client = server.client(&server.writer).await?;
    let plan = json!({"project": "joedocs", "type": "plans", "title": "Plan",
                      "content": format!("{COLOUR}\n\n{PLACE}\n"),
                      "front_matter": {"planner_model": "unknown"}});
    ok(&client, "new_document", plan).await?;
    let item = json!({"document_id": PLAN, "file": ITEM,
                      "content": "Ship it? <!-- ua:S-1 yesno required -->\n"});
    ok(&client, "new_document_file", item).await?;
    Ok((server, client))
}

/// `who` answers `answers`, each `(ID, answer, comment)`, of `file` in the
/// web interface, and sends them. Returns the comment's ID.
pub(super) fn send(
    server: &Server,
    who: &str,
    file: Option<&str>,
    answers: &[(&str, &str, &str)],
    feedback: bool,
) -> TestResult<String> {
    let mut store = store(&server.root)?;
    let user = store.user(who)?.id;
    let by = Actor::new(who, "joedocs-web").with_user(&user);
    let page = AnswerPage {
        document_id: PLAN,
        file,
        revision: store.document_info(PLAN)?.revision,
    };
    let change = |(id, answer, comment): &(&str, &str, &str)| AnswerChange {
        question: (*id).to_owned(),
        answer: Some((*answer).to_owned()),
        comment: (*comment).to_owned(),
        at: i64::MAX,
        links: None,
    };
    let base = store.answer_form(&user, &page)?.base;
    let changes = answers.iter().map(change).collect();
    let saved = store.save_answers(
        &by,
        &SaveAnswers {
            page,
            base,
            changes,
        },
    )?;
    let send = SendAnswers {
        page,
        state: &saved.state,
        feedback,
    };
    Ok(store.send_answers(&by, &send)?.comment_id)
}

pub(super) fn revoke(server: &Server, who: &str, id: &str) -> TestResult<()> {
    let mut store = store(&server.root)?;
    let by = Actor::new(who, "joedocs-web").with_user(store.user(who)?.id);
    store.revoke_answers(&by, id)?;
    Ok(())
}

/// The `answers` of comment `number` of the plan.
async fn answers(client: &Client, number: usize) -> TestResult<Value> {
    let listed = ok(client, "list_comments", json!({"document_id": PLAN})).await?;
    Ok(listed["comments"][number - 1]["answers"].clone())
}

async fn respond(client: &Client, id: &str, response: &str) -> TestResult<Value> {
    let args = json!({"comment_id": id, "response": response});
    ok(client, "respond_to_answers", args).await
}

async fn edit(client: &Client, old: &str, new: &str) -> TestResult<()> {
    let edits = json!([{"old": old, "new": new}]);
    let args = json!({"document_id": PLAN, "edits": edits});
    ok(client, "edit_document", args).await?;
    Ok(())
}

/// A search over comments finds sent answers by the question, by the answer
/// and by what the person wrote with it.
#[tokio::test]
async fn a_search_finds_sent_answers() {
    let (server, client) = asking().await.unwrap();
    let given = [
        ("D-01", "Teal", "Like the logo."),
        ("D-02", "On the icon", ""),
    ];
    let sent = send(&server, "wendy", None, &given, false).unwrap();
    for query in ["\"which colour\"", "teal", "\"like the logo\""] {
        let args = json!({"project": "joedocs", "query": query, "include_comments": true});
        let found = ok(&client, "search_documents", args).await.unwrap();
        let comments: Vec<&Value> = found["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item.get("comment"))
            .collect();
        assert_eq!(comments, [&json!(sent)], "{query}: {found}");
    }
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn list_comments_gives_a_set_its_answers_in_every_status() {
    let (server, client) = asking().await.unwrap();
    let given = [
        ("D-01", "Teal", "Like the logo."),
        ("D-02", "On the icon", ""),
    ];
    send(&server, "wendy", None, &given, false).unwrap();
    let colour = json!({"id": "D-01", "question": "Which colour?", "answer": "Teal",
                        "comment": "Like the logo.", "from": "person", "confirmed": true, "changed": false});
    let place = json!({"id": "D-02", "question": "Where does it go?", "answer": "On the icon",
                       "from": "person", "confirmed": true, "changed": false});
    let mut set = json!({"status": "submitted", "revision": 2, "role": "writer",
                         "questions": [colour, place]});
    assert_eq!(answers(&client, 1).await.unwrap(), set);

    let question = json!({"comment_id": "JD-1-1", "response": "return", "question": "Which icon?"});
    let returned = ok(&client, "respond_to_answers", question).await.unwrap();
    assert_eq!(
        returned,
        json!({"comment_id": "JD-1-1", "document_id": PLAN, "status": "returned", "at": returned["at"]})
    );
    set["status"] = json!("returned");
    set["returned_at"] = returned["at"].clone();
    set["returned_by"] = json!("laptop");
    set["returned_question"] = json!("Which icon?");
    assert_eq!(answers(&client, 1).await.unwrap(), set);

    let accepted = respond(&client, "JD-1-1", "accept").await.unwrap();
    assert_eq!(accepted["status"], "accepted");
    set["status"] = json!("accepted");
    set["accepted_at"] = accepted["at"].clone();
    set["accepted_by"] = json!("laptop");
    assert_eq!(answers(&client, 1).await.unwrap(), set);

    // One question changed, and one is new.
    edit(
        &client,
        COLOUR,
        "Which paint? <!-- ua:D-01 -->\n\nWhen? <!-- ua:D-03 -->",
    )
    .await
    .unwrap();
    set["status"] = json!("outdated");
    set["questions"][0]["changed"] = json!(true);
    set["new_questions"] = json!(["D-03"]);
    assert_eq!(answers(&client, 1).await.unwrap(), set);

    // Feedback on a file, with nothing confirmed but a comment; revoked;
    // and replaced.
    send(&server, "joe", Some(ITEM), &[("S-1", "", "Not yet.")], true).unwrap();
    let open = json!({"id": "S-1", "question": "Ship it?", "comment": "Not yet.",
                      "confirmed": true, "changed": false});
    let mut set = json!({"status": "feedback", "file": ITEM, "revision": 3, "role": "admin",
                         "questions": [open]});
    assert_eq!(answers(&client, 2).await.unwrap(), set);
    send(&server, "joe", Some(ITEM), &[("S-1", "yes", "")], false).unwrap();
    set["status"] = json!("outdated");
    set["replaced_by"] = json!("JD-1-3");
    assert_eq!(answers(&client, 2).await.unwrap(), set);
    revoke(&server, "joe", "JD-1-3").unwrap();
    let revoked = answers(&client, 3).await.unwrap();
    assert_eq!(revoked["status"], "revoked", "{revoked}");
    assert_eq!(revoked["questions"][0]["answer"], "yes");
    assert!(revoked["revoked_at"].is_string(), "{revoked}");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// A suggestion that nobody confirmed is not told as the person's answer.
#[tokio::test]
async fn list_comments_tells_a_suggestion_from_an_answer() {
    let (server, client) = asking().await.unwrap();
    let given = [("D-02", "There", "")];
    let id = send(&server, "wendy", None, &given, false).unwrap();
    let set = answers(&client, 1).await.unwrap();
    let told = |set: &Value| {
        let questions = set["questions"].as_array().unwrap().iter();
        let told = questions.map(|q| (q["answer"].clone(), q["confirmed"].clone()));
        told.collect::<Vec<_>>()
    };
    let place = (json!("There"), json!(true));
    assert_eq!(told(&set), [(json!("Blue"), json!(false)), place.clone()]);
    revoke(&server, "wendy", &id).unwrap();
    let given = [("D-01", "Blue", ""), ("D-02", "There", "")];
    send(&server, "wendy", None, &given, false).unwrap();
    let set = answers(&client, 2).await.unwrap();
    assert_eq!(told(&set), [(json!("Blue"), json!(true)), place]);
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// A question that the person emptied is told from one they did not touch
/// (JD-179 AMD02-D-05).
#[tokio::test]
async fn list_comments_tells_an_emptied_answer_from_none() {
    let (server, client) = asking().await.unwrap();
    send(&server, "wendy", None, &[("D-01", "", "")], true).unwrap();
    let set = answers(&client, 1).await.unwrap();
    let questions = set["questions"].as_array().unwrap();
    for (question, id, emptied) in [
        (&questions[0], "D-01", true),
        (&questions[1], "D-02", false),
    ] {
        assert_eq!(question["id"], id);
        assert_eq!(question["confirmed"], emptied, "{question}");
        for key in ["answer", "from", "comment"] {
            assert!(question.get(key).is_none(), "{question}");
        }
    }
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// So is one that they emptied before the question changed, and sent before
/// they looked at it again: its suggestion is no answer of theirs either
/// (JD-179 AMD03-D-02).
#[tokio::test]
async fn list_comments_tells_an_answer_emptied_before_the_question_changed() {
    let (server, client) = asking().await.unwrap();
    send(&server, "wendy", None, &[("D-01", "", "")], true).unwrap();
    edit(&client, "Which colour?", "Which colour, then?")
        .await
        .unwrap();
    send(&server, "wendy", None, &[], true).unwrap();
    let set = answers(&client, 2).await.unwrap();
    assert_eq!(set["status"], "feedback", "{set}");
    let question = &set["questions"][0];
    let text = question["question"].as_str().unwrap();
    assert!(text.starts_with("Which colour, then?"), "{question}");
    assert_eq!(question["confirmed"], true, "{question}");
    for key in ["answer", "from", "comment"] {
        assert!(question.get(key).is_none(), "{question}");
    }
    assert_eq!(set["questions"][1]["confirmed"], false, "{set}");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// Each kind of answer is named for what it is: an agent must not take a
/// person's answer to an earlier question for its own suggestion (JD-180
/// MAJ-01).
#[tokio::test]
async fn list_comments_says_where_each_answer_comes_from() {
    let (server, client) = asking().await.unwrap();
    let more = "How many? <!-- ua:D-03 type:number default:30 -->\n\nWhen? <!-- ua:D-04 -->\n\n\
                Who? <!-- ua:D-05 required -->";
    edit(&client, PLACE, &format!("{PLACE}\n\n{more}"))
        .await
        .unwrap();
    let given = [
        ("D-01", "Red", ""),
        ("D-02", "There", ""),
        ("D-05", "Sam", ""),
    ];
    send(&server, "joe", None, &given, false).unwrap();
    // Red is no choice any more, and Blue is still suggested.
    edit(&client, "Red,Green,Blue", "Green,Blue").await.unwrap();
    edit(&client, "Who?", "Who does it?").await.unwrap();
    send(&server, "joe", None, &[], true).unwrap();

    let set = answers(&client, 2).await.unwrap();
    assert_eq!(set["status"], "feedback", "{set}");
    let told: Vec<Value> = set["questions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            json!([
                q["id"],
                q["answer"],
                q["from"],
                q["confirmed"],
                q["changed"]
            ])
        })
        .collect();
    assert_eq!(
        told,
        [
            json!(["D-01", "Red", "earlier", false, false]),
            json!(["D-02", "There", "person", true, false]),
            json!(["D-03", "30", "suggestion", false, false]),
            json!(["D-04", null, null, false, false]),
            json!(["D-05", "Sam", "earlier", false, false]),
        ]
    );
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// An agent that accepted feedback gets the rest later, and is told which
/// answers it has accepted already (JD-179 AMD01-02).
#[tokio::test]
async fn answers_that_finish_accepted_feedback_say_what_was_accepted_before() {
    let (server, client) = asking().await.unwrap();
    send(&server, "joe", None, &[("D-01", "Red", "")], true).unwrap();
    respond(&client, "JD-1-1", "accept").await.unwrap();
    send(&server, "joe", None, &[("D-02", "There", "")], false).unwrap();

    let first = answers(&client, 1).await.unwrap();
    assert_eq!(first["status"], "accepted");
    assert_eq!(first["replaced_by"], Value::Null);
    let second = answers(&client, 2).await.unwrap();
    assert_eq!(second["status"], "submitted");
    assert_eq!(second["questions"][0]["answer"], "Red");
    assert_eq!(second["questions"][0]["accepted_in"], "JD-1-1");
    assert_eq!(second["questions"][1]["answer"], "There");
    assert_eq!(second["questions"][1].get("accepted_in"), None);

    respond(&client, "JD-1-2", "accept").await.unwrap();
    let first = answers(&client, 1).await.unwrap();
    assert_eq!(first["status"], "outdated");
    assert_eq!(first["replaced_by"], "JD-1-2");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_comment_that_looks_like_answers_has_none() {
    let (server, client) = asking().await.unwrap();
    send(&server, "wendy", None, &[("D-02", "There", "")], false).unwrap();
    let listed = ok(&client, "list_comments", json!({"document_id": PLAN}))
        .await
        .unwrap();
    assert_eq!(listed["last_answers"], 1, "{listed}");
    let real = &listed["comments"][0];
    // The keys of an approval's feedback are not a set's.
    for key in ["answered_file", "answered_role", "answered_request"] {
        assert!(real.get(key).is_none(), "{key}: {real}");
    }
    let front = "---\nanswered_as: answers\nanswers: []\naccepted_by: laptop\n---\n";
    let text = format!("{front}{}", real["content"].as_str().unwrap());
    for content in [&text, real["content"].as_str().unwrap()] {
        let args = json!({"document_id": PLAN, "content": content});
        ok(&client, "add_comment", args).await.unwrap();
    }
    for number in [2, 3] {
        assert_eq!(answers(&client, number).await.unwrap(), Value::Null);
        let id = format!("JD-1-{number}");
        let refused = json!({"comment_id": id, "response": "accept"});
        let refused = error(&client, "respond_to_answers", refused).await.unwrap();
        assert_eq!(refused["code"], "invalid_argument", "{refused}");
        assert_eq!(refused["field"], "comment_id", "{refused}");
    }
    // Nor can an agent rewrite a person's answers.
    let write = json!({"comment_id": "JD-1-1", "content": "Other."});
    let refused = error(&client, "edit_comment", write).await.unwrap();
    assert_eq!(refused["code"], "invalid_argument", "{refused}");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn respond_to_answers_refuses_what_it_must() {
    let (server, client) = asking().await.unwrap();
    let id = send(&server, "wendy", None, &[("D-02", "There", "")], false).unwrap();
    let tool = "respond_to_answers";
    let accept = json!({"comment_id": id, "response": "accept"});
    // A key that may only read, and one without the project.
    let viewer = server.client(&server.reader).await.unwrap();
    let refused = error(&viewer, tool, accept.clone()).await.unwrap();
    assert_eq!(refused["code"], "permission_denied", "{refused}");
    let hidden = store(&server.root)
        .unwrap()
        .create_key("elsewhere", &["secret:write".parse().unwrap()], &OsRandom)
        .unwrap();
    let hidden = server.client(hidden.token.expose_secret()).await.unwrap();
    let refused = error(&hidden, tool, accept.clone()).await.unwrap();
    assert_eq!(refused["code"], "not_found", "{refused}");

    for (args, field) in [
        (
            json!({"comment_id": "JD-1", "response": "accept"}),
            "comment_id",
        ),
        (json!({"comment_id": id, "response": "return"}), "question"),
        (
            json!({"comment_id": id, "response": "return", "question": " "}),
            "question",
        ),
        (
            json!({"comment_id": id, "response": "accept", "question": "Why?"}),
            "question",
        ),
    ] {
        let refused = error(&client, tool, args.clone()).await.unwrap();
        assert_eq!(refused["code"], "invalid_argument", "{args}: {refused}");
        assert_eq!(refused["field"], field, "{args}: {refused}");
    }
    let missing = json!({"comment_id": "JD-1-9", "response": "accept"});
    let refused = error(&client, tool, missing).await.unwrap();
    assert_eq!(refused["code"], "not_found", "{refused}");
    let unknown = json!({"comment_id": id, "response": "approve"});
    let refused = call(&client, tool, unknown).await.unwrap();
    assert_eq!(refused.is_error, Some(true), "{refused:?}");

    // The same call twice is told the same; another key is refused.
    let first = respond(&client, &id, "accept").await.unwrap();
    let again = respond(&client, &id, "accept").await.unwrap();
    assert_eq!(first, again);
    let other = store(&server.root)
        .unwrap()
        .create_key("other", &["joedocs:write".parse().unwrap()], &OsRandom)
        .unwrap();
    let other = server.client(other.token.expose_secret()).await.unwrap();
    let conflict = |refused: &Value, status: &str| {
        assert_eq!(refused["code"], "conflict", "{refused}");
        assert_eq!(refused["status"], status, "{refused}");
        assert_eq!(refused["document_id"], PLAN, "{refused}");
    };
    let refused = error(&other, tool, accept.clone()).await.unwrap();
    conflict(&refused, "accepted");
    assert_eq!(refused["comment_id"], id, "{refused}");
    edit(&client, "Which colour?", "Which paint?")
        .await
        .unwrap();
    let refused = error(&client, tool, accept.clone()).await.unwrap();
    conflict(&refused, "outdated");
    let id = send(&server, "wendy", None, &[("D-01", "Red", "")], false).unwrap();
    revoke(&server, "wendy", &id).unwrap();
    let revoked = json!({"comment_id": id, "response": "accept"});
    let refused = error(&client, tool, revoked).await.unwrap();
    conflict(&refused, "revoked");
    // One of a removed comment is no answer any more.
    let ops = Actor::new("ops", "joedocs-cli");
    let mut admin = store(&server.root).unwrap();
    admin.remove_comment(&ops, &id, "wrong").unwrap();
    assert_eq!(answers(&client, 2).await.unwrap(), Value::Null);
    let removed = json!({"comment_id": id, "response": "accept"});
    let refused = error(&client, tool, removed).await.unwrap();
    assert_eq!(refused["code"], "archived", "{refused}");

    let audit = audit_log(&server.root).unwrap();
    let of_tool = audit.iter().filter(|row| row.contains(tool));
    let outcomes: Vec<_> = of_tool.map(String::as_str).collect();
    assert_eq!(
        outcomes,
        [
            "respond_to_answers JD-1 permission_denied",
            "respond_to_answers JD-1 not_found",
            "respond_to_answers - invalid_argument",
            "respond_to_answers JD-1 invalid_argument",
            "respond_to_answers JD-1 invalid_argument",
            "respond_to_answers JD-1 invalid_argument",
            "respond_to_answers JD-1 not_found",
            "respond_to_answers JD-1 ok",
            "respond_to_answers JD-1 ok",
            "respond_to_answers JD-1 conflict",
            "respond_to_answers JD-1 conflict",
            "respond_to_answers JD-1 conflict",
            "respond_to_answers JD-1 archived",
        ]
    );
    for client in [client, viewer, hidden, other] {
        client.cancel().await.unwrap();
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn check_for_changes_names_new_and_revoked_answers_and_no_text() {
    let (server, client) = asking().await.unwrap();
    let check = "check_for_changes";
    let start = json!({"documents": [{"document_id": PLAN}]});
    let start = ok(&client, check, start).await.unwrap();
    assert_eq!(
        start["documents"],
        json!([{"document_id": PLAN, "revision": 2, "last_comment": 0, "last_approval": 0,
                "last_answers": 0}])
    );
    let given = [("D-02", "ANSWER-TEXT", "COMMENT-TEXT")];
    send(&server, "wendy", None, &given, false).unwrap();
    send(
        &server,
        "joe",
        Some(ITEM),
        &[("S-1", "", "COMMENT-TEXT")],
        true,
    )
    .unwrap();
    let again = json!({"documents": start["documents"]});
    let answer = ok(&client, check, again).await.unwrap();
    assert_eq!(
        answer["changes"],
        json!([{"document_id": PLAN, "type": "plans", "revisions": [],
            "comments": [{"id": "JD-1-1", "author": "wendy", "client": "joedocs-web"},
                         {"id": "JD-1-2", "author": "joe", "client": "joedocs-web"}],
            "answers": [{"id": "JD-1-1", "status": "submitted", "author": "wendy", "revision": 2},
                        {"id": "JD-1-2", "status": "feedback", "author": "joe", "file": ITEM,
                         "revision": 2}]}])
    );
    assert_eq!(answer["documents"][0]["last_answers"], 2);

    // A return is an agent's own, and no change for it; a revoke is one,
    // though it makes no comment and no revision.
    let back = json!({"comment_id": "JD-1-1", "response": "return", "question": "QUESTION-TEXT"});
    ok(&client, "respond_to_answers", back).await.unwrap();
    let again = json!({"documents": answer["documents"]});
    let quiet = ok(&client, check, again.clone()).await.unwrap();
    assert_eq!(quiet["changes"], json!([]), "{quiet}");
    revoke(&server, "wendy", "JD-1-1").unwrap();
    let revoked = ok(&client, check, again).await.unwrap();
    assert_eq!(
        revoked["changes"],
        json!([{"document_id": PLAN, "type": "plans", "revisions": [], "comments": [],
            "answers": [{"id": "JD-1-1", "status": "revoked", "author": "wendy", "revision": 2}]}])
    );
    for told in [&answer, &revoked] {
        assert!(!told.to_string().contains("-TEXT"), "{told}");
    }

    // As 0.7.9 knew the document: nothing of answers, and no error.
    let mut old = start["documents"].clone();
    old[0].as_object_mut().unwrap().remove("last_answers");
    let answer = ok(&client, check, json!({"documents": old})).await.unwrap();
    let change = &answer["changes"][0];
    assert_eq!(change["comments"].as_array().unwrap().len(), 2, "{answer}");
    assert!(change.get("answers").is_none(), "{answer}");
    assert_eq!(answer["documents"], revoked["documents"]);

    let ahead = json!({"documents": [{"document_id": PLAN, "last_answers": 4}]});
    let refused = error(&client, check, ahead).await.unwrap();
    assert_eq!(refused["code"], "invalid_argument", "{refused}");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// AC-05 over MCP: what a person has not sent is nowhere.
#[tokio::test]
async fn no_tool_gives_an_answer_that_was_not_sent() {
    let (server, client) = asking().await.unwrap();
    {
        let mut store = store(&server.root).unwrap();
        let user = store.user("wendy").unwrap().id;
        let by = Actor::new("wendy", "joedocs-web").with_user(&user);
        let page = AnswerPage {
            document_id: PLAN,
            file: None,
            revision: 2,
        };
        let change = AnswerChange {
            question: "D-02".into(),
            answer: Some("UNSENT-TEXT".into()),
            comment: "UNSENT-TEXT".into(),
            at: i64::MAX,
            links: None,
        };
        let request = SaveAnswers {
            page,
            base: 0,
            changes: vec![change],
        };
        store.save_answers(&by, &request).unwrap();
    }
    let document = json!({"document_id": PLAN});
    for (tool, args) in [
        ("list_comments", document.clone()),
        ("get_document", document.clone()),
        ("list_document_files", document.clone()),
        ("get_document_history", document.clone()),
        ("list_approvals", document.clone()),
        (
            "check_for_changes",
            json!({"documents": [{"document_id": PLAN, "revision": 0,
            "last_comment": 0, "last_approval": 0, "last_answers": 0}]}),
        ),
        (
            "search_documents",
            json!({"project": "*", "query": "unsent", "include_comments": true}),
        ),
    ] {
        let given = ok(&client, tool, args).await.unwrap().to_string();
        assert!(
            !given.contains("UNSENT") && !given.contains("wendy"),
            "{tool}: {given}"
        );
    }
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}
