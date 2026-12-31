//! Answering questions through the web interface's routes (JD-179
//! STEP-07): saving, submitting, sending as feedback and revoking, by
//! role, and what is refused, kept private and audited.

use joedocs::document::front_matter::Fields;
use joedocs::store::{Actor, AnswersResponse, GlobalRole, NewDocument, NewFile, Role, Update};
use serde_json::{Value, json};

use super::*;

pub(super) const FORM: &str = "/admin/documents/JD-1/answers";
pub(super) const SUBMIT: &str = "/admin/documents/JD-1/answers/submit";
pub(super) const FEEDBACK: &str = "/admin/documents/JD-1/answers/feedback";
pub(super) const REVOKE: &str = "/admin/documents/JD-1/answers/1/revoke";

pub(super) const ASKED: &str = "\
- Which colour? <!-- ua:D-1 select:Red,Green default:Green -->
- Phones too? <!-- ua:D-2 yesno required -->
- How many days? <!-- ua:D-3 type:number default:30 -->
- Which half? <!-- ua:D-4 select-strict:Left,Right -->
- What else? <!-- ua:D-5 -->
";
const ITEM: &str = "Is this item done? <!-- ua:D-1 yesno -->\n";

/// A text no log, audit row, tool or other person may see before it is
/// sent.
pub(super) const SECRET: &str = "Quetzalcoatl";

/// What a request carries: an answer's question, text and comment, and how
/// many milliseconds before the tests' first moment it was given.
pub(super) type Given<'a> = (&'a str, Option<&'a str>, &'a str, u64);

pub(super) fn agent() -> Actor {
    Actor::new("mm-claude", "claude-code").with_key("key-1")
}

/// JD-1, a note at revision 2 whose main file and whose file `item` ask
/// questions.
pub(super) fn asking(store: &mut Store) -> TestResult<()> {
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    store.create(
        &agent(),
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Note".into(),
            content: ASKED.into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &agent(),
        &NewFile {
            document_id: "JD-1".into(),
            file: "item".into(),
            content: ITEM.into(),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

/// A person's browser: its session's cookie and form token.
pub(super) struct Browser<'a> {
    pub(super) server: &'a Server,
    pub(super) cookie: String,
    pub(super) csrf: String,
}

impl<'a> Browser<'a> {
    pub(super) async fn of(server: &'a Server, name: &str, password: &str) -> TestResult<Self> {
        let (cookie, csrf, _) = signed_in_as(server, name, password).await?;
        Ok(Self {
            server,
            cookie,
            csrf,
        })
    }

    pub(super) async fn post(&self, path: &str, fields: &[(&str, &str)]) -> TestResult<Reply> {
        self.server
            .post_form(path, &self.cookie, Some(&self.csrf), fields)
            .await
    }

    /// The person's form for the main file.
    pub(super) async fn form(&self) -> TestResult<Value> {
        let reply = self.server.get(FORM, Some(&self.cookie)).await?;
        assert_eq!(reply.status, 200, "{}", reply.body);
        json_of(&reply)
    }

    /// Saves `given` in the form as it is now, answered at the latest
    /// revision.
    pub(super) async fn save(&self, given: &[Given<'_>]) -> TestResult<Reply> {
        let form = self.form().await?;
        let fields = [
            ("revision", form["revision"].to_string()),
            ("base", form["base"].to_string()),
            ("answers", answers(given)),
        ];
        self.post(FORM, &fields.each_ref().map(|(k, v)| (*k, v.as_str())))
            .await
    }

    /// Sends the form as it is now to `path`.
    pub(super) async fn send(&self, path: &str) -> TestResult<Reply> {
        let form = self.form().await?;
        self.send_checked(path, &form).await
    }

    /// Sends to `path` what `form` showed.
    async fn send_checked(&self, path: &str, form: &Value) -> TestResult<Reply> {
        let revision = form["revision"].to_string();
        let state = form["state"].as_str().ok_or("no state")?;
        self.post(path, &[("revision", &revision), ("state", state)])
            .await
    }
}

/// `given` as the form field `answers` holds them.
pub(super) fn answers(given: &[Given<'_>]) -> String {
    let given: Vec<Value> = given
        .iter()
        .map(|(question, answer, comment, before)| {
            let at = 1_793_000_000_000 - before;
            json!({"question": question, "answer": answer, "comment": comment, "at": at})
        })
        .collect();
    Value::Array(given).to_string()
}

/// The JSON of a reply for a script.
pub(super) fn json_of(reply: &Reply) -> TestResult<Value> {
    assert_eq!(
        reply.header("content-type"),
        Some("application/json"),
        "{} {}",
        reply.status,
        reply.body
    );
    Ok(serde_json::from_str(&reply.body)?)
}

/// The status of a refusal, its code and its message.
fn refusal(reply: &Reply) -> TestResult<(u16, String, String)> {
    let error = &json_of(reply)?["error"];
    let text = |key: &str| error[key].as_str().unwrap_or("none").to_owned();
    Ok((reply.status, text("code"), text("message")))
}

/// What `form` shows for `question`.
fn shown<'v>(form: &'v Value, question: &str) -> &'v Value {
    form["questions"]
        .as_array()
        .and_then(|all| all.iter().find(|q| q["id"] == question))
        .unwrap_or(&Value::Null)
}

/// Replaces the text of JD-1's main file, as its agent does.
pub(super) fn rewrite(server: &Server, content: &str) -> TestResult<()> {
    let mut store = beside(server)?;
    let expected_revision = store.document_info("JD-1")?.revision;
    store.update(
        &agent(),
        Update {
            id: "JD-1".into(),
            content: content.into(),
            expected_revision,
            front_matter: Fields::new(),
            summary: None,
        },
    )?;
    Ok(())
}

/// The rows of the audit log for `tool`: each one's outcome and document.
fn audited(server: &Server, tool: &str) -> TestResult<Vec<(String, Option<String>)>> {
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let mut rows =
        conn.prepare("SELECT outcome, document_id FROM audit_log WHERE tool = ?1 ORDER BY rowid")?;
    let rows = rows.query_map([tool], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn row(outcome: &str) -> (String, Option<String>) {
    (outcome.to_owned(), Some("JD-1".to_owned()))
}

#[tokio::test]
async fn answers_are_saved_as_they_are_given_and_submitted_together() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;

    let form = alice.form().await?;
    assert_eq!(form["document_id"], "JD-1");
    assert_eq!(form["file"], Value::Null);
    assert_eq!((&form["revision"], &form["base"]), (&json!(2), &json!(0)));
    assert_eq!(form["locked"], false);
    assert_eq!(form["open"], json!(["D-2"]));
    let colour = shown(&form, "D-1");
    assert_eq!(colour["kind"], "select");
    assert_eq!(colour["choices"], json!(["Red", "Green"]));
    assert_eq!(colour["suggestion"], "Green");
    assert_eq!(
        (&colour["answer"], &colour["from"]),
        (&json!("Green"), &json!("suggested"))
    );
    assert_eq!(colour["text"], "Which colour?");
    assert_eq!(shown(&form, "D-2")["required"], true);
    assert_eq!(shown(&form, "D-2")["needed"], true);

    // The first answer comes back at once, in the reply and in the form.
    let saved = json_of(&alice.save(&[("D-2", Some("yes"), "Soon.", 0)]).await?)?;
    assert_eq!(saved, alice.form().await?);
    let phones = shown(&saved, "D-2");
    assert_eq!(
        (&phones["answer"], &phones["from"], &phones["comment"]),
        (&json!("yes"), &json!("own"), &json!("Soon."))
    );
    assert_eq!(saved["open"], json!([]));
    assert_ne!(saved["state"], form["state"]);
    let more = [
        ("D-1", Some("Blue"), "", 0),
        ("D-3", Some("7"), "", 0),
        ("D-5", None, "Nothing yet.", 0),
    ];
    let saved = json_of(&alice.save(&more).await?)?;
    assert_eq!(shown(&saved, "D-1")["other"], true);
    // The other file has a form of its own.
    let item = server
        .get(&format!("{FORM}?file=item"), Some(&alice.cookie))
        .await?;
    let item = json_of(&item)?;
    assert_eq!(item["file"], "item");
    assert_eq!(shown(&item, "D-1")["answer"], "");

    let sent = alice.send(SUBMIT).await?;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let sent = json_of(&sent)?;
    assert_eq!(sent["comment_id"], "JD-1-1");
    assert_eq!(sent["form"]["status"], "submitted");
    assert_eq!(sent["form"]["locked"], true);
    assert_eq!(sent["form"]["base"], 1);
    assert_eq!(shown(&sent["form"], "D-3")["answer"], "7");
    let sets = beside(&server)?.answer_sets("JD-1")?;
    let given: Vec<_> = sets[0]
        .set
        .row
        .answers
        .iter()
        .map(|a| (a.id.as_str(), a.answer.as_deref()))
        .collect();
    assert_eq!(
        given,
        [
            ("D-1", Some("Blue")),
            ("D-2", Some("yes")),
            ("D-3", Some("7")),
            ("D-4", None),
            ("D-5", None),
        ]
    );
    assert_eq!(sets[0].set.author, "alice");

    // Answers that are sent can only be read, until they are revoked.
    let late = refusal(&alice.save(&[("D-3", Some("8"), "", 0)]).await?)?;
    assert_eq!((late.0, late.1.as_str()), (409, "conflict"), "{late:?}");
    let twice = refusal(&alice.send(SUBMIT).await?)?;
    assert_eq!((twice.0, twice.1.as_str()), (409, "conflict"), "{twice:?}");
    server.stop().await
}

/// People of every role on `joedocs`, each in a browser.
const PEOPLE: [(&str, GlobalRole, Option<Role>); 5] = [
    ("nora", GlobalRole::NoAccess, None),
    ("rita", GlobalRole::Reader, None),
    ("carl", GlobalRole::Reader, Some(Role::CommentOnly)),
    ("will", GlobalRole::Writer, None),
    ("pam", GlobalRole::Reader, Some(Role::Admin)),
];

/// [`asking`] with [`PEOPLE`], and their first passwords.
pub(super) async fn server_with_people() -> TestResult<(Server, Vec<String>)> {
    let initial = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let keep = Arc::clone(&initial);
    let server = start_full(
        |_| {},
        move |store| {
            asking(store)?;
            for (name, global, project) in PEOPLE {
                let password = joedocs::password::initial_password(&joedocs::auth::OsRandom)?;
                let hash = joedocs::password::hash(&password, &joedocs::auth::OsRandom)?;
                store.create_user_as(name, global, &hash, &joedocs::auth::OsRandom)?;
                if project.is_some() {
                    store.set_project_role("test", "joedocs", name, project)?;
                }
                if let Ok(mut slot) = keep.lock() {
                    slot.push(password.expose_secret().to_owned());
                }
            }
            Ok(())
        },
    )
    .await?;
    let passwords = initial.lock().map(|p| p.clone()).unwrap_or_default();
    Ok((server, passwords))
}

/// JD-179 AMD01-REQ-09: the page says how large the answers are, and how
/// large they may be.
#[tokio::test]
async fn answers_over_the_size_limit_are_refused_in_words() -> TestResult<()> {
    let (server, alice, _) =
        start_with_two_users_configured(|c| c.server.max_document_bytes = 4000, asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let long = "x".repeat(3000);
    alice.save(&[("D-2", Some("yes"), &long, 0)]).await?;
    let (status, code, says) = refusal(&alice.send(SUBMIT).await?)?;
    assert_eq!((status, code.as_str()), (400, "invalid_argument"));
    assert!(
        says.starts_with("the comment that holds the answers would be "),
        "{says}"
    );
    assert!(says.contains(" bytes, over the limit of 2976 "), "{says}");
    assert_eq!(shown(&alice.form().await?, "D-2")["comment"], *long);
    alice.save(&[("D-2", Some("yes"), "Short.", 0)]).await?;
    assert_eq!(alice.send(SUBMIT).await?.status, 200);
    server.stop().await
}

/// Every route, with fields that are valid for the first form.
async fn tried(browser: &Browser<'_>) -> TestResult<Vec<Reply>> {
    let given = answers(&[("D-2", Some("yes"), "", 0)]);
    let save = [("revision", "2"), ("base", "0"), ("answers", &given)];
    let send = [("revision", "2"), ("state", "x")];
    Ok(vec![
        browser.server.get(FORM, Some(&browser.cookie)).await?,
        browser.post(FORM, &save).await?,
        browser.post(SUBMIT, &send).await?,
        browser.post(FEEDBACK, &send).await?,
        browser.post(REVOKE, &[]).await?,
    ])
}

#[tokio::test]
async fn whoever_may_comment_answers_and_nobody_else() -> TestResult<()> {
    let (server, passwords) = server_with_people().await?;
    let mut sent = 0;
    for ((name, _, _), password) in PEOPLE.iter().zip(&passwords) {
        let browser = Browser::of(&server, name, password).await?;
        let refused = match *name {
            "nora" => Some((404, "not_found")),
            "rita" => Some((403, "role_required")),
            _ => None,
        };
        if let Some((status, code)) = refused {
            let replies = tried(&browser).await?;
            for reply in &replies[..4] {
                let (got, said, _) = refusal(reply)?;
                assert_eq!((got, said.as_str()), (status, code), "{name}");
            }
            assert_eq!(replies[4].status, status, "{name}");
            assert!(replies[4].body.contains("<html"), "{name}");
            continue;
        }
        // The whole way: save, submit, revoke, and send as feedback.
        let saved = browser.save(&[("D-2", Some("yes"), name, 0)]).await?;
        assert_eq!(saved.status, 200, "{name}: {}", saved.body);
        let submitted = json_of(&browser.send(SUBMIT).await?)?;
        sent += 1;
        assert_eq!(submitted["comment_id"], format!("JD-1-{sent}"), "{name}");
        let revoke = format!("{FORM}/{sent}/revoke");
        assert_eq!(browser.post(&revoke, &[]).await?.status, 303, "{name}");
        let feedback = json_of(&browser.send(FEEDBACK).await?)?;
        sent += 1;
        assert_eq!(feedback["comment_id"], format!("JD-1-{sent}"), "{name}");
        assert_eq!(feedback["form"]["status"], "feedback", "{name}");
    }
    let sets = beside(&server)?.answer_sets("JD-1")?;
    let roles: Vec<_> = sets.iter().map(|s| s.set.row.role.as_str()).collect();
    assert_eq!(
        roles,
        [
            "comment_only",
            "comment_only",
            "writer",
            "writer",
            "admin",
            "admin"
        ]
    );
    server.stop().await
}

#[tokio::test]
async fn an_admin_token_a_stranger_and_a_form_without_its_token_are_refused() -> TestResult<()> {
    let (server, initial, _) = start_with_two_users_on(asking).await?;
    // An admin token is nobody: it has no answers, and cannot give any.
    let cookie = server.login().await?;
    let token = Browser {
        server: &server,
        csrf: server.csrf(&cookie).await?,
        cookie,
    };
    let replies = tried(&token).await?;
    for reply in &replies[..4] {
        let (status, code, _) = refusal(reply)?;
        assert_eq!((status, code.as_str()), (403, "user_required"));
    }
    assert_eq!(replies[4].status, 403);

    // A session that ended goes to the sign-in page, as everywhere.
    let gone = server.get(FORM, None).await?;
    assert_eq!(gone.status, 303);
    assert!(
        gone.header("location")
            .is_some_and(|to| to.starts_with("/admin/login?next="))
    );

    let alice = Browser::of(&server, "alice", &initial).await?;
    let given = answers(&[("D-2", Some("yes"), "", 0)]);
    let save = [
        ("revision", "2"),
        ("base", "0"),
        ("answers", given.as_str()),
    ];
    for path in [FORM, SUBMIT, FEEDBACK] {
        let reply = server.post_form(path, &alice.cookie, None, &save).await?;
        let (status, code, _) = refusal(&reply)?;
        assert_eq!((status, code.as_str()), (403, "forbidden"), "{path}");
    }
    let revoke = server.post_form(REVOKE, &alice.cookie, None, &[]).await?;
    assert_eq!(revoke.status, 403);
    assert_eq!(shown(&alice.form().await?, "D-2")["answer"], "");
    server.stop().await
}

#[tokio::test]
async fn an_answer_the_question_does_not_take_is_refused_whole() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let long = "x".repeat(10_001);
    let cases: [(Given<'_>, &str); 6] = [
        (("D-4", Some("Middle"), "", 0), "D-4 does not take"),
        (("D-3", Some("many"), "", 0), "D-3 does not take"),
        (("D-2", Some("maybe"), "", 0), "D-2 does not take"),
        (("D-9", Some("yes"), "", 0), "no question D-9"),
        (("D-5", Some(&long), "", 0), "D-5"),
        (("D-5", Some("Fine."), &long, 0), "D-5"),
    ];
    for (bad, said) in cases {
        // A good answer beside it is not kept either.
        let reply = alice.save(&[("D-1", Some("Red"), "", 0), bad]).await?;
        let (status, code, message) = refusal(&reply)?;
        assert_eq!(
            (status, code.as_str()),
            (400, "invalid_argument"),
            "{bad:?}"
        );
        assert!(message.contains(said), "{message}");
    }
    let good = answers(&[("D-1", Some("Red"), "", 0)]);
    let malformed: [&[(&str, &str)]; 6] = [
        &[("base", "0"), ("answers", &good)],
        &[("revision", "3"), ("base", "0"), ("answers", &good)],
        &[("revision", "2"), ("answers", &good)],
        &[("revision", "2"), ("base", "0")],
        &[("revision", "2"), ("base", "0"), ("answers", "Red")],
        &[
            ("revision", "2"),
            ("base", "0"),
            (
                "answers",
                "[{\"question\": \"D-1\", \"said\": \"Red\", \"at\": 0}]",
            ),
        ],
    ];
    for fields in malformed {
        let (status, code, _) = refusal(&alice.post(FORM, fields).await?)?;
        assert_eq!(
            (status, code.as_str()),
            (400, "invalid_argument"),
            "{fields:?}"
        );
    }
    let lost = alice
        .post(
            FORM,
            &[
                ("file", "nothing"),
                ("revision", "2"),
                ("base", "0"),
                ("answers", &good),
            ],
        )
        .await?;
    assert_eq!(refusal(&lost)?.0, 404);
    assert_eq!(shown(&alice.form().await?, "D-1")["from"], "suggested");
    server.stop().await
}

#[tokio::test]
async fn a_save_holds_more_than_a_plain_form_does() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    // 10,000 characters of three bytes each are 90,000 bytes in a form.
    let long = "答".repeat(10_000);
    let saved = alice.save(&[("D-5", Some(&long), &long, 0)]).await?;
    assert_eq!(saved.status, 200, "{}", saved.status);
    assert_eq!(shown(&alice.form().await?, "D-5")["answer"], long);
    server.stop().await
}

#[tokio::test]
async fn submitting_needs_what_is_needed_and_feedback_does_not() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    alice.save(&[("D-1", Some("Red"), "", 0)]).await?;
    let (status, code, message) = refusal(&alice.send(SUBMIT).await?)?;
    assert_eq!((status, code.as_str()), (400, "invalid_argument"));
    assert!(message.contains("D-2"), "{message}");
    alice.save(&[("D-2", Some("yes"), "", 0)]).await?;

    // A question changed: its answer waits for another look.
    rewrite(
        &server,
        &ASKED.replace("Which colour?", "Which colour now?"),
    )?;
    let form = alice.form().await?;
    assert_eq!(form["open"], json!(["D-1"]));
    let colour = shown(&form, "D-1");
    assert_eq!(
        (&colour["answer"], &colour["from"]),
        (&json!("Red"), &json!("previous"))
    );
    assert_eq!(colour["earlier"]["text"], "Which colour?");
    assert_eq!(colour["earlier"]["fits"], true);
    let (status, _, message) = refusal(&alice.send(SUBMIT).await?)?;
    assert_eq!(status, 400);
    assert!(message.contains("D-1"), "{message}");
    assert_eq!(beside(&server)?.answer_sets("JD-1")?.len(), 0);

    let sent = json_of(&alice.send(FEEDBACK).await?)?;
    assert_eq!(sent["form"]["status"], "feedback");
    let sets = beside(&server)?.answer_sets("JD-1")?;
    assert!(!sets[0].set.row.answers[0].confirmed);
    server.stop().await
}

#[tokio::test]
async fn what_accepted_feedback_left_open_is_answered_later() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    alice.save(&[("D-1", Some("Red"), "", 0)]).await?;
    let sent = json_of(&alice.send(FEEDBACK).await?)?;
    assert_eq!(sent["form"]["locked"], false);
    assert_eq!(sent["form"]["open"], json!(["D-2"]));
    beside(&server)?.respond_to_answers(&agent(), "JD-1-1", AnswersResponse::Accept)?;
    let form = alice.form().await?;
    assert_eq!(form["status"], "accepted");
    assert_eq!(form["locked"], false);
    assert_eq!(form["open"], json!(["D-2"]));
    assert_eq!(shown(&form, "D-1")["accepted_in"], "JD-1-1");
    assert_eq!(shown(&form, "D-2").get("accepted_in"), None);

    // The accepted answer stays, also for a request that no page sends.
    let changed = alice.save(&[("D-1", Some("Green"), "", 0)]).await?;
    let (status, code, message) = refusal(&changed)?;
    assert_eq!((status, code.as_str()), (409, "conflict"));
    assert!(
        message.contains("your answer to D-1 in JD-1-1 is accepted"),
        "{message}"
    );

    alice.save(&[("D-2", Some("no"), "", 0)]).await?;
    let sent = json_of(&alice.send(SUBMIT).await?)?;
    assert_eq!(sent["comment_id"], "JD-1-2");
    assert_eq!(sent["form"]["status"], "submitted");
    assert_eq!(sent["form"]["locked"], true);
    beside(&server)?.respond_to_answers(&agent(), "JD-1-2", AnswersResponse::Accept)?;
    let form = alice.form().await?;
    assert_eq!(
        (&form["status"], &form["locked"]),
        (&json!("accepted"), &json!(true))
    );
    assert_eq!(form["open"], json!([]));
    server.stop().await
}

#[tokio::test]
async fn what_is_sent_is_what_the_check_showed() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    alice.save(&[("D-2", Some("yes"), "", 0)]).await?;
    let checked = alice.form().await?;
    // Another window of the same person, then the question's author.
    alice.save(&[("D-2", Some("no"), "", 0)]).await?;
    let changed_answer = alice.send_checked(SUBMIT, &checked).await?;
    let checked = alice.form().await?;
    rewrite(
        &server,
        &ASKED.replace("Phones too?", "Phones and watches?"),
    )?;
    let changed_question = alice.send_checked(SUBMIT, &checked).await?;
    let as_feedback = alice.send_checked(FEEDBACK, &checked).await?;
    for reply in [changed_answer, changed_question, as_feedback] {
        let (status, code, message) = refusal(&reply)?;
        assert_eq!((status, code.as_str()), (409, "conflict"));
        assert!(message.contains("nothing was sent"), "{message}");
    }
    assert_eq!(beside(&server)?.answer_sets("JD-1")?.len(), 0);

    // A change elsewhere in the text is no reason to stop.
    alice.save(&[("D-2", Some("no"), "", 0)]).await?;
    let checked = alice.form().await?;
    let now = beside(&server)?.get("JD-1", None)?.markdown;
    let body = now.rsplit("---\n").next().ok_or("no body")?;
    rewrite(&server, &format!("An introduction.\n\n{body}"))?;
    let sent = alice.send_checked(SUBMIT, &checked).await?;
    assert_eq!(sent.status, 200, "{}", sent.body);
    server.stop().await
}

#[tokio::test]
async fn a_late_browser_does_not_undo_a_newer_answer() -> TestResult<()> {
    let (server, alice, _) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    alice.save(&[("D-1", Some("Red"), "", 0)]).await?;
    // Given an hour ago, on a train, and saved only now.
    let late = alice.save(&[("D-1", Some("Green"), "", 3_600_000)]).await?;
    assert_eq!(shown(&json_of(&late)?, "D-1")["answer"], "Red");

    // Sent from another browser meanwhile: the late one is told, and the
    // answer it holds is not lost silently.
    let form = alice.form().await?;
    alice.send(FEEDBACK).await?;
    let given = answers(&[("D-2", Some("yes"), "", 0)]);
    let revision = form["revision"].to_string();
    let save = [
        ("revision", revision.as_str()),
        ("base", "0"),
        ("answers", &given),
    ];
    let (status, code, message) = refusal(&alice.post(FORM, &save).await?)?;
    assert_eq!((status, code.as_str()), (409, "conflict"));
    assert!(message.contains("JD-1-1"), "{message}");
    server.stop().await
}

#[tokio::test]
async fn only_the_sender_revokes_and_not_what_was_accepted() -> TestResult<()> {
    let (server, alice, bob) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let bob = Browser::of(&server, "bob", &bob).await?;
    alice.save(&[("D-2", Some("yes"), "", 0)]).await?;
    alice.send(SUBMIT).await?;

    // An admin of everything still cannot take back another's answers.
    let refused = bob.post(REVOKE, &[]).await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(html_problems(&refused.body), Vec::<String>::new());
    let revoked = alice.post(REVOKE, &[]).await?;
    assert_eq!(revoked.status, 303, "{}", revoked.body);
    assert_eq!(
        revoked.header("location"),
        Some("/admin/documents/JD-1?done=revoked")
    );
    // The answers are there again, to correct.
    let form = alice.form().await?;
    assert_eq!(form["status"], "revoked");
    assert_eq!(form["locked"], false);
    assert_eq!(shown(&form, "D-2")["answer"], "yes");
    let again = alice.post(REVOKE, &[]).await?;
    assert_eq!(again.status, 409);
    assert_eq!(
        alice.post(&format!("{FORM}/9/revoke"), &[]).await?.status,
        404
    );

    alice.send(SUBMIT).await?;
    beside(&server)?.respond_to_answers(&agent(), "JD-1-2", AnswersResponse::Accept)?;
    let accepted = alice.post(&format!("{FORM}/2/revoke"), &[]).await?;
    assert_eq!(accepted.status, 409, "{}", accepted.body);
    assert_eq!(alice.form().await?["status"], "accepted");

    // A set of another file leads back to that file.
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
    assert_eq!(
        json_of(&alice.post(SUBMIT, &send).await?)?["comment_id"],
        "JD-1-3"
    );
    let revoked = alice.post(&format!("{FORM}/3/revoke"), &[]).await?;
    assert_eq!(
        revoked.header("location"),
        Some("/admin/documents/JD-1?file=item&done=revoked")
    );
    server.stop().await
}

#[tokio::test]
async fn unsent_answers_are_the_persons_own_and_the_audit_log_holds_no_text() -> TestResult<()> {
    let (server, alice, bob) = start_with_two_users_on(asking).await?;
    let alice = Browser::of(&server, "alice", &alice).await?;
    let bob = Browser::of(&server, "bob", &bob).await?;
    alice
        .save(&[
            ("D-2", Some("yes"), "", 0),
            ("D-5", Some(SECRET), SECRET, 0),
        ])
        .await?;
    alice.save(&[("D-3", Some(SECRET), "", 0)]).await?;

    // Nobody else's page, no comment and no file of the vault has them.
    assert!(!bob.form().await?.to_string().contains(SECRET));
    for path in [
        "/admin/documents/JD-1",
        "/admin/documents/JD-1/comments",
        "/admin/audit",
    ] {
        let page = server.get(path, Some(&bob.cookie)).await?;
        assert_eq!(page.status, 200, "{path}");
        assert!(!page.body.contains(SECRET), "{path}");
    }
    let tab = server
        .get("/admin/documents/JD-1", Some(&bob.cookie))
        .await?;
    assert!(tab.body.contains("Comments (0)"));

    alice.send(SUBMIT).await?;
    alice.send(SUBMIT).await?;
    alice.post(REVOKE, &[]).await?;
    bob.post(REVOKE, &[]).await?;
    alice.send(FEEDBACK).await?;
    // Saving leaves a row only when it is refused.
    assert_eq!(
        audited(&server, "admin:answers.save")?,
        [row("invalid_argument")]
    );
    assert_eq!(audited(&server, "admin:web.answers")?, []);
    assert_eq!(
        audited(&server, "admin:answers.submit")?,
        [row("ok"), row("conflict")]
    );
    assert_eq!(audited(&server, "admin:answers.feedback")?, [row("ok")]);
    assert_eq!(
        audited(&server, "admin:answers.revoke")?,
        [row("ok"), row("permission_denied")]
    );
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let mut rows = conn.prepare("SELECT * FROM audit_log")?;
    let columns = rows.column_count();
    let mut rows = rows.query([])?;
    while let Some(row) = rows.next()? {
        for column in 0..columns {
            let value = format!("{:?}", row.get::<_, rusqlite::types::Value>(column)?);
            assert!(!value.contains(SECRET), "{value}");
        }
    }
    server.stop().await
}
