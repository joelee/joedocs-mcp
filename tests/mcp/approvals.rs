//! Approvals over MCP (JD-173): what a key's writes record (STEP-03), and
//! what agents read of approvals (STEP-04).

use joedocs::auth::OsRandom;
use joedocs::clock::Clock as _;
use joedocs::db::{ApprovalAction, ApprovalRow};
use joedocs::password::Verified;
use joedocs::store::{GlobalRole, RequestShown, SignInRequest, SignedIn};
use joedocs::totp;

use super::*;

const PLAN: &str = "JD-1";
const AMENDMENT: &str = "amendments/01-more";

/// The configuration of these tests: no authenticator code, which has its
/// tests in the store.
pub(super) fn config() -> Config {
    let mut config = Config::default();
    config.approvals.require_totp = false;
    config
}

/// A server whose user `joe` is an admin, with the plan JD-1 in `review`
/// and an amendment of it.
async fn started() -> TestResult<(Server, Client)> {
    let config = config();
    let server = start_from(
        &config,
        |store| {
            store.create_user_as("joe", GlobalRole::Admin, "$argon2id$x", &OsRandom)?;
            Ok(())
        },
        ServerOptions::from_config(&config),
    )
    .await?;
    let client = server.client(&server.writer).await?;
    ok(
        &client,
        "new_document",
        json!({"project": "joedocs", "type": "plans", "title": "Plan", "status": "review",
               "content": "The plan.", "front_matter": {"planner_model": "unknown"}}),
    )
    .await?;
    ok(
        &client,
        "new_document_file",
        json!({"document_id": PLAN, "file": AMENDMENT, "content": "More.",
               "front_matter": {"planner_model": "unknown", "status": "draft"}}),
    )
    .await?;
    Ok((server, client))
}

fn records(server: &Server, id: &str) -> TestResult<Vec<ApprovalRow>> {
    let conn = joedocs::db::open(&server.root.join("state/joedocs.db"))?;
    Ok(joedocs::db::document_approvals(&conn, id)?)
}

/// Each record of `id` in one line.
fn told(server: &Server, id: &str) -> TestResult<Vec<String>> {
    Ok(records(server, id)?
        .iter()
        .map(|record| {
            assert_eq!(record.action, ApprovalAction::Approve);
            let follows = record
                .follows
                .map(|n| format!(", follows A{n}"))
                .unwrap_or_default();
            let by = match (&record.stated_approver, &record.stated_in) {
                (Some(name), Some(key)) => format!("{key} {name} by {}", record.author),
                _ => record.author.clone(),
            };
            let file = record.file.as_deref().unwrap_or("main");
            let revision = record.revision.unwrap_or_default();
            format!("A{} {file} r{revision}: {by}{follows}", record.number)
        })
        .collect())
}

/// `joe` approves what `file` of the plan asks, in the web interface.
fn approve(server: &Server, file: Option<&str>, text: &str, revision: u64) -> TestResult<String> {
    let mut store = store_from(&server.root, &config())?;
    let joe = Actor::new("joe", "joedocs-web").with_user(store.user("joe")?.id);
    let shown = RequestShown {
        document_id: PLAN,
        file,
        text,
        revision,
    };
    let done = store.approve(&joe, &shown, "", None)?;
    done.cleared?;
    Ok(done.approval)
}

fn rebuilds_the_same(server: &Server, id: &str) -> TestResult<()> {
    let before = records(server, id)?;
    let mut store = store_from(&server.root, &config())?;
    let report = store.check()?;
    // The only one is the single-file document the test server starts with.
    let known = report.single_file.len();
    assert_eq!(report.problems(), known, "{report:?}");
    store.reindex()?;
    assert_eq!(records(server, id)?, before);
    Ok(())
}

#[tokio::test]
async fn a_keys_write_that_names_an_approver_is_recorded() {
    let (server, client) = started().await.unwrap();
    assert_eq!(told(&server, PLAN).unwrap(), Vec::<String>::new());

    // The planner approves the plan, as its skill does.
    let approved = json!({"status": "approved", "build_ready": true, "approved_by": "Joe Lee"});
    let write = json!({"document_id": PLAN, "content": "The plan, approved.",
                       "front_matter": approved, "expected_revision": 2,
                       "summary": "Approve delivery plan"});
    let done = ok(&client, "update_document", write).await.unwrap();
    assert_eq!(done["revision"], 3);
    assert!(done.get("warnings").is_none(), "{done}");
    let first = "A1 main r3: approved_by Joe Lee by laptop";
    assert_eq!(told(&server, PLAN).unwrap(), [first]);
    let record = &records(&server, PLAN).unwrap()[0];
    assert!(record.author_key.is_some() && record.author_user.is_none());
    assert_eq!((&record.role, &record.verified), (&None, &None));
    assert_eq!(record.text_sha256.as_ref().map(String::len), Some(64));
    assert!(record.commit_id.is_some());

    // Then an amendment, and the plan back to approved without a name.
    let write = json!({"document_id": PLAN, "file": AMENDMENT, "content": "More, approved.",
                       "front_matter": approved, "expected_revision": 3});
    ok(&client, "update_document", write).await.unwrap();
    let second = "A2 amendments/01-more r4: approved_by Joe Lee by laptop";
    assert_eq!(told(&server, PLAN).unwrap(), [first, second]);

    // The same person approves it again after a revision.
    let set = |set: Value| json!({"document_id": PLAN, "set": set});
    let change = "change_document_front_matter";
    for status in ["review", "approved"] {
        ok(&client, change, set(json!({"status": status})))
            .await
            .unwrap();
    }
    assert_eq!(told(&server, PLAN).unwrap().len(), 2, "no name, no record");
    ok(&client, change, set(json!({"status": "review"})))
        .await
        .unwrap();
    ok(
        &client,
        change,
        set(json!({"status": "approved", "approved_by": "Joe Lee"})),
    )
    .await
    .unwrap();
    let third = "A3 main r8: approved_by Joe Lee by laptop";
    // Another name, with no change of the status; then the sign-off.
    ok(&client, change, set(json!({"approved_by": "Ann"})))
        .await
        .unwrap();
    let fourth = "A4 main r9: approved_by Ann by laptop";
    ok(
        &client,
        change,
        set(json!({"status": "done", "signed_off_by": "Joe Lee",
                   "signed_off_via": "${api_key_name}"})),
    )
    .await
    .unwrap();
    let fifth = "A5 main r10: signed_off_by Joe Lee by laptop";
    assert_eq!(
        told(&server, PLAN).unwrap(),
        [first, second, third, fourth, fifth]
    );
    rebuilds_the_same(&server, PLAN).unwrap();
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn every_tool_that_writes_front_matter_records_an_approval() {
    let (server, client) = started().await.unwrap();
    ok(
        &client,
        "new_document",
        json!({"project": "joedocs", "type": "notes", "title": "Born approved", "content": "x",
               "front_matter": {"approved_by": "Joe"}}),
    )
    .await
    .unwrap();
    ok(
        &client,
        "new_document_file",
        json!({"document_id": "JD-2", "file": "a", "content": "a",
               "front_matter": {"approved_by": "Joe"}}),
    )
    .await
    .unwrap();
    ok(
        &client,
        "write_document_files",
        json!({"document_id": "JD-2", "files": [
            {"file": "a", "content": "a2", "front_matter": {"approved_by": "Joe"}},
            {"file": "b", "content": "b", "front_matter": {"approved_by": "Joe"}},
            {"file": "c", "content": "c", "front_matter": {"approved_by": ["Ann", "Bo"]}},
            {"file": "d", "content": "d"}]}),
    )
    .await
    .unwrap();
    ok(
        &client,
        "change_document_front_matter",
        json!({"document_id": "JD-2", "file": "a", "set": {"approved_by": "Ann"}}),
    )
    .await
    .unwrap();
    assert_eq!(
        told(&server, "JD-2").unwrap(),
        [
            "A1 main r1: approved_by Joe by laptop",
            "A2 a r2: approved_by Joe by laptop",
            "A3 b r3: approved_by Joe by laptop",
            "A4 c r3: approved_by Ann, Bo by laptop",
            "A5 a r4: approved_by Ann by laptop",
        ]
    );
    rebuilds_the_same(&server, "JD-2").unwrap();
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_write_that_decides_nothing_is_not_recorded() {
    let (server, client) = started().await.unwrap();
    let change = "change_document_front_matter";
    let first = ok(
        &client,
        change,
        json!({"document_id": PLAN, "set": {"status": "approved", "approved_by": "Joe"}}),
    )
    .await
    .unwrap();
    // All the front matter that was read, sent back with another key.
    let mut all = first["front_matter"].as_object().unwrap().clone();
    all.retain(|key, _| ["status", "approved_by", "planner_model"].contains(&key.as_str()));
    all.insert("x_mine".into(), json!(1));
    ok(&client, change, json!({"document_id": PLAN, "set": all}))
        .await
        .unwrap();
    // Text only, the name taken off, and a blank one.
    ok(
        &client,
        "append_to_document",
        json!({"document_id": PLAN, "content": "More."}),
    )
    .await
    .unwrap();
    ok(
        &client,
        change,
        json!({"document_id": PLAN, "remove": ["approved_by"]}),
    )
    .await
    .unwrap();
    ok(
        &client,
        change,
        json!({"document_id": PLAN, "set": {"approved_by": " "}}),
    )
    .await
    .unwrap();
    // The approved revision comes back, with its name.
    ok(
        &client,
        "restore_document_version",
        json!({"document_id": PLAN, "version": 3, "expected_revision": 7}),
    )
    .await
    .unwrap();
    let now = ok(&client, "get_document", json!({"document_id": PLAN}))
        .await
        .unwrap();
    assert!(
        now["markdown"]
            .as_str()
            .unwrap()
            .contains("approved_by: Joe"),
        "{now}"
    );
    assert_eq!(
        told(&server, PLAN).unwrap(),
        ["A1 main r3: approved_by Joe by laptop"]
    );
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// A change of the plan's front matter, or of `file`'s, that names
/// `approval` as the one it records.
fn recording(file: Option<&str>, set: &Value, approval: Option<&str>) -> Value {
    let mut args = json!({"document_id": PLAN, "set": set});
    if let Some(file) = file {
        args["file"] = json!(file);
    }
    if let Some(approval) = approval {
        args["approval"] = json!(approval);
    }
    args
}

#[tokio::test]
async fn a_change_that_names_an_approval_records_it_and_no_other_does() {
    let (server, client) = started().await.unwrap();
    let change = "change_document_front_matter";
    let approved = json!({"status": "approved", "approved_by": "Joe"});
    let signed = json!({"status": "done", "signed_off_by": "Joe"});
    let revision = ask(&client, PLAN, None, "Approve this plan").await.unwrap();
    let id = approve(&server, None, "Approve this plan", revision).unwrap();
    assert_eq!(id, "JD-1-A1");

    // Nothing is guessed: a write that names none is on its own, though the
    // plan's approval has no record yet.
    for args in [
        recording(Some(AMENDMENT), &approved, None),
        recording(None, &approved, None),
        recording(None, &json!({"status": "review"}), None),
        recording(None, &approved, Some("JD-1-A1")),
    ] {
        ok(&client, change, args).await.unwrap();
    }
    let lines = told(&server, PLAN).unwrap();
    assert!(lines[0].ends_with(": joe"), "{lines:?}");
    for unlinked in &lines[1..3] {
        assert!(unlinked.ends_with("approved_by Joe by laptop"), "{lines:?}");
    }
    assert!(
        lines[3].ends_with("approved_by Joe by laptop, follows A1"),
        "{lines:?}"
    );

    // The sign-off is another decision, with an approval of its own.
    let revision = ask(&client, PLAN, None, "Sign off this plan")
        .await
        .unwrap();
    let id = approve(&server, None, "Sign off this plan", revision).unwrap();
    assert_eq!(id, "JD-1-A5");
    ok(&client, change, recording(None, &signed, Some(&id)))
        .await
        .unwrap();
    assert_eq!(records(&server, PLAN).unwrap()[5].follows, Some(5));

    // A renamed file is still the file joe approved.
    let revision = ask(&client, PLAN, Some(AMENDMENT), "Approve this")
        .await
        .unwrap();
    let id = approve(&server, Some(AMENDMENT), "Approve this", revision).unwrap();
    let renamed = "amendments/01-renamed";
    ok(
        &client,
        "rename_document",
        json!({"document_id": PLAN, "file": AMENDMENT, "new_file": renamed}),
    )
    .await
    .unwrap();
    ok(
        &client,
        change,
        recording(Some(renamed), &approved, Some(&id)),
    )
    .await
    .unwrap();
    let all = records(&server, PLAN).unwrap();
    assert_eq!((all.len(), all[7].follows), (8, Some(7)));
    rebuilds_the_same(&server, PLAN).unwrap();
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-174 MAJ-01: joe withdraws the approval after the agent read it and
/// before it writes.
#[tokio::test]
async fn a_change_that_names_an_approval_which_ended_writes_nothing() {
    let (server, client) = started().await.unwrap();
    let change = "change_document_front_matter";
    let approved = json!({"status": "approved", "approved_by": "Joe"});
    let revision = ask(&client, PLAN, None, "Approve this plan").await.unwrap();
    let id = approve(&server, None, "Approve this plan", revision).unwrap();
    let read = listed(&client, json!({"document_id": PLAN})).await.unwrap();
    assert_eq!(read["approvals"][0]["stands"], true);
    let mut store = store_from(&server.root, &config()).unwrap();
    let joe = Actor::new("joe", "joedocs-web").with_user(store.user("joe").unwrap().id);
    store
        .withdraw_approval(&joe, &id, "Too early", None)
        .unwrap();

    let plan = json!({"document_id": PLAN});
    let before = ok(&client, "get_document", plan.clone()).await.unwrap();
    for (args, code, detail, message) in [
        (
            recording(None, &approved, Some(&id)),
            "invalid_argument",
            ("field", "approval"),
            "JD-1-A1 was withdrawn, by JD-1-A2",
        ),
        (
            recording(None, &approved, Some("JD-1-A7")),
            "not_found",
            ("approval_id", "JD-1-A7"),
            "JD-1-A7",
        ),
        (
            recording(None, &approved, Some("JD-42-A1")),
            "invalid_argument",
            ("field", "approval"),
            "JD-42-A1 is no approval of JD-1",
        ),
    ] {
        let error = error(&client, change, args).await.unwrap();
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error[detail.0], detail.1, "{error}");
        assert!(
            error["message"].as_str().unwrap().contains(message),
            "{error}"
        );
    }
    let after = ok(&client, "get_document", plan).await.unwrap();
    assert_eq!(after, before);
    assert_eq!(records(&server, PLAN).unwrap().len(), 2);
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_key_named_like_the_user_is_still_a_key() {
    let (server, client) = started().await.unwrap();
    let token = {
        let mut store = store_from(&server.root, &config()).unwrap();
        let key = store.create_key(
            "joe",
            &["joedocs:write".parse().unwrap()],
            &CountingRandom(50),
        );
        key.unwrap().token.expose_secret().to_owned()
    };
    let joe = server.client(&token).await.unwrap();
    ok(
        &joe,
        "change_document_front_matter",
        json!({"document_id": PLAN, "set": {"status": "approved", "approved_by": "joe"}}),
    )
    .await
    .unwrap();
    let record = &records(&server, PLAN).unwrap()[0];
    assert_eq!(record.author, "joe");
    assert!(record.author_user.is_none() && record.author_key.is_some());
    let text =
        std::fs::read_to_string(server.root.join("vault/joedocs/plans/Plan/~approvals/1.md"))
            .unwrap();
    assert!(
        text.contains("stated_approver: joe\n") && !text.contains("created_by_user"),
        "{text}"
    );
    joe.cancel().await.unwrap();
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// Asks for the approval of `file` with the text `ask`; the revision it
/// then has.
async fn ask(client: &Client, id: &str, file: Option<&str>, text: &str) -> TestResult<u64> {
    let mut args = json!({"document_id": id,
        "set": {"status": "review", "approval_requested": text}});
    if let Some(file) = file {
        args["file"] = json!(file);
    }
    let done = ok(client, "change_document_front_matter", args).await?;
    Ok(done["revision"].as_u64().ok_or("no revision")?)
}

async fn listed(client: &Client, args: Value) -> TestResult<Value> {
    ok(client, "list_approvals", args).await
}

/// `ann`, an admin who has set up an authenticator, approves the plan with
/// a code of it.
fn approve_with_a_code(server: &Server, text: &str, revision: u64) -> TestResult<String> {
    let mut store = store_from(&server.root, &Config::default())?;
    store.create_user("ann", "$argon2id$x", &OsRandom)?;
    let begin = store.sign_in_begin("ann")?;
    let right = Verified {
        matches: true,
        needs_rehash: false,
    };
    let request = |code| SignInRequest {
        code,
        device: None,
        session_hours: 1,
    };
    let step = totp::step_at(FixedClock::at(1_793_000_000).now().as_second());
    let first = store.sign_in_finish(&begin, right, None, &request(None), &OsRandom)?;
    let SignedIn::Setup { ticket, totp, .. } = first else {
        return Err("setup first".into());
    };
    let secret = totp.ok_or("no secret")?.secret;
    let secret = totp::base32_decode(secret.expose_secret()).ok_or("not base32")?;
    let code = totp::code(&secret, step);
    store.setup_finish(&ticket, "$argon2id$y", &request(Some(&code)), &OsRandom)?;
    let ann = Actor::new("ann", "joedocs-web").with_user(store.user("ann")?.id);
    let shown = RequestShown {
        document_id: PLAN,
        file: None,
        text,
        revision,
    };
    let code = totp::code(&secret, step + 1);
    let done = store.approve(&ann, &shown, "Good: NOTE-TEXT", Some(&code))?;
    done.cleared?;
    Ok(done.approval)
}

/// JD-172 section 18: the eight cases the answer must tell apart.
#[tokio::test]
async fn list_approvals_tells_the_eight_cases_apart() {
    let (server, client) = started().await.unwrap();
    let viewer = server.client(&server.reader).await.unwrap();
    let all = json!({"document_id": PLAN});
    let one = async |n: usize| listed(&viewer, all.clone()).await.unwrap()["approvals"][n].clone();

    // 4 and 5: a status without an approval, and a comment that says so.
    let change = "change_document_front_matter";
    let status = json!({"document_id": PLAN, "set": {"status": "approved"}});
    ok(&client, change, status).await.unwrap();
    let says = json!({"document_id": PLAN, "content": "approved by joe"});
    ok(&client, "add_comment", says).await.unwrap();
    assert_eq!(
        listed(&viewer, all.clone()).await.unwrap(),
        json!({"document_id": PLAN, "approvals": [], "last_approval": 0})
    );

    // 1: a user's approval with a code.
    let revision = ask(&client, PLAN, None, "Approve this plan").await.unwrap();
    approve_with_a_code(&server, "Approve this plan", revision).unwrap();
    let user = one(0).await;
    let hash = user["text_sha256"].clone();
    let commit = user["commit"].clone();
    let created = user["created"].clone();
    assert_eq!(
        user,
        json!({"id": "JD-1-A1", "number": 1, "kind": "user_approval", "stands": true,
               "author": "ann", "role": "admin", "verified": "code", "client": "joedocs-web",
               "created": created, "revision": revision, "commit": commit,
               "text_now": "unchanged", "text_sha256": hash, "request": "Approve this plan",
               "note": "Good: NOTE-TEXT"})
    );
    assert_eq!(hash.as_str().map(str::len), Some(64));

    // 2: the same with the setting off, of another file.
    let revision = ask(&client, PLAN, Some(AMENDMENT), "Approve it")
        .await
        .unwrap();
    approve(&server, Some(AMENDMENT), "Approve it", revision).unwrap();
    let session = one(1).await;
    assert_eq!(session["kind"], "user_approval");
    assert_eq!(session["verified"], "session");
    assert_eq!(session["file"], AMENDMENT);
    assert_eq!(session["revision"], revision);
    assert!(session.get("note").is_none(), "{session}");

    // 3 and 6: recorded by a key, one of them named like the approver.
    let named = json!({"status": "approved", "approved_by": "ann"});
    let named = recording(None, &named, Some("JD-1-A1"));
    ok(&client, change, named).await.unwrap();
    let key = one(2).await;
    assert_eq!(key["kind"], "recorded_by_key");
    assert_eq!(key["author"], "laptop");
    assert_eq!(key["stated_approver"], "ann");
    assert_eq!(key["stated_in"], "approved_by");
    assert_eq!(key["follows"], "JD-1-A1");
    for absent in ["verified", "role", "withdraws", "withdrawn_by", "note"] {
        assert!(key.get(absent).is_none(), "{absent}: {key}");
    }
    let token = {
        let mut store = store_from(&server.root, &config()).unwrap();
        let scope = ["joedocs:write".parse().unwrap()];
        let key = store.create_key("joe", &scope, &CountingRandom(50));
        key.unwrap().token.expose_secret().to_owned()
    };
    let joe = server.client(&token).await.unwrap();
    let named = json!({"document_id": PLAN, "set": {"approved_by": "joe"}});
    ok(&joe, change, named).await.unwrap();
    let same_name = one(3).await;
    assert_eq!(same_name["kind"], "recorded_by_key");
    assert_eq!(same_name["author"], "joe");
    assert!(same_name.get("follows").is_none(), "{same_name}");
    joe.cancel().await.unwrap();

    // 7: withdrawn, and with it the record that follows it.
    let mut store = store_from(&server.root, &config()).unwrap();
    let by = Actor::new("joe", "joedocs-web").with_user(store.user("joe").unwrap().id);
    let why = "Too early: REASON-TEXT";
    store.withdraw_approval(&by, "JD-1-A1", why, None).unwrap();
    for n in [0, 2] {
        let ended = one(n).await;
        assert_eq!(ended["stands"], false, "{ended}");
        assert_eq!(ended["withdrawn_by"], "JD-1-A5", "{ended}");
    }
    let withdrawal = one(4).await;
    let created = withdrawal["created"].clone();
    assert_eq!(
        withdrawal,
        json!({"id": "JD-1-A5", "number": 5, "kind": "withdrawal", "withdraws": "JD-1-A1",
               "author": "joe", "role": "admin", "verified": "session", "client": "joedocs-web",
               "created": created, "note": why})
    );

    // 8: the text changed after its approval; and a file that has gone.
    let more = json!({"document_id": PLAN, "content": "More."});
    ok(&client, "append_to_document", more).await.unwrap();
    assert_eq!(one(3).await["text_now"], "changed");
    assert_eq!(one(3).await["stands"], true);
    assert_eq!(one(1).await["text_now"], "unchanged");
    let renamed = json!({"document_id": PLAN, "file": AMENDMENT, "new_file": "amendments/01-b"});
    ok(&client, "rename_document", renamed).await.unwrap();
    let renamed = one(1).await;
    assert_eq!(renamed["file"], AMENDMENT);
    assert_eq!(renamed["file_now"], "amendments/01-b");
    assert_eq!(renamed["text_now"], "unchanged");
    let gone = json!({"document_id": PLAN, "file": "amendments/01-b"});
    let gone = ok(&client, "archive_document_file", gone).await.unwrap();
    let left = one(1).await;
    assert_eq!(left["text_now"], "gone");
    assert_eq!(left["gone_at"], gone["revision"], "{gone}");
    viewer.cancel().await.unwrap();
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn list_approvals_pages_and_answers_only_who_may_read() {
    let (server, client) = started().await.unwrap();
    for name in ["Ann", "Bo", "Cy", "Di"] {
        let named = json!({"document_id": PLAN, "set": {"approved_by": name}});
        ok(&client, "change_document_front_matter", named)
            .await
            .unwrap();
    }
    let ids = |answer: &Value| -> Vec<String> {
        let all = answer["approvals"].as_array().unwrap();
        all.iter()
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let page = json!({"document_id": "jd-1", "since": 1, "limit": 2});
    let page = listed(&client, page).await.unwrap();
    assert_eq!(ids(&page), ["JD-1-A2", "JD-1-A3"]);
    assert_eq!(
        (&page["next_start"], &page["last_approval"]),
        (&json!(3), &json!(4))
    );
    let page = json!({"document_id": PLAN, "since": 1, "limit": 2, "start": 3});
    let page = listed(&client, page).await.unwrap();
    assert_eq!(ids(&page), ["JD-1-A4"]);
    assert!(page.get("next_start").is_none(), "{page}");
    let none = listed(&client, json!({"document_id": PLAN, "since": 4}));
    assert_eq!(ids(&none.await.unwrap()), Vec::<String>::new());

    for (args, code) in [
        (json!({"document_id": "SC-1"}), "not_found"),
        (json!({"document_id": "JD-9"}), "not_found"),
        (json!({"document_id": "JD-1-A1"}), "invalid_argument"),
        (json!({"document_id": PLAN, "limit": 0}), "invalid_argument"),
        (
            json!({"document_id": PLAN, "limit": 201}),
            "invalid_argument",
        ),
        (json!({"document_id": PLAN, "start": 0}), "invalid_argument"),
    ] {
        let refused = error(&client, "list_approvals", args.clone())
            .await
            .unwrap();
        assert_eq!(refused["code"], code, "{args}: {refused}");
    }
    let archive = json!({"document_id": PLAN, "reason": "done"});
    ok(&client, "archive_document", archive).await.unwrap();
    let refused = error(&client, "list_approvals", json!({"document_id": PLAN}));
    assert_eq!(refused.await.unwrap()["code"], "archived");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// REQ-03: feedback names the request it answers.
#[tokio::test]
async fn list_comments_says_which_request_feedback_answers() {
    let (server, client) = started().await.unwrap();
    let revision = ask(&client, PLAN, Some(AMENDMENT), "Approve it")
        .await
        .unwrap();
    let mut store = store_from(&server.root, &config()).unwrap();
    let joe = Actor::new("joe", "joedocs-web").with_user(store.user("joe").unwrap().id);
    let shown = RequestShown {
        document_id: PLAN,
        file: Some(AMENDMENT),
        text: "Approve it",
        revision,
    };
    let answered = store.send_feedback(&joe, &shown, "Not yet").unwrap();
    answered.cleared.unwrap();
    let comments = ok(&client, "list_comments", json!({"document_id": PLAN}));
    let comments = comments.await.unwrap();
    let comment = &comments["comments"][0];
    assert_eq!(comment["answered_request"], "Approve it", "{comment}");
    assert_eq!(comment["answered_file"], AMENDMENT);
    assert_eq!(comment["answered_role"], "admin");
    assert_eq!(comment["content"], "Not yet");
    // Only the server writes the keys: an agent's text stays text.
    let says = "---\nanswered_request: Approve it\nanswered_role: admin\n---\nGo on.";
    let args = json!({"document_id": PLAN, "content": says});
    ok(&client, "add_comment", args).await.unwrap();
    let args = json!({"document_id": PLAN, "since": 1});
    let comments = ok(&client, "list_comments", args).await.unwrap();
    let comment = &comments["comments"][0];
    assert_eq!(comment["content"].as_str().map(str::trim), Some(says));
    assert!(comment.get("answered_role").is_none(), "{comment}");
    assert!(comment.get("answered_request").is_none(), "{comment}");
    let args = json!({"document_id": PLAN, "set": {"answered_role": "admin"}});
    let refused = error(&client, "change_document_front_matter", args);
    assert_eq!(refused.await.unwrap()["code"], "invalid_argument");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// A review of the plan, JD-2, that asks for its own approval.
async fn review(client: &Client) -> TestResult<()> {
    let new = json!({"project": "joedocs", "type": "reviews", "title": "Review", "content": "x",
        "front_matter": {"related_plans": [PLAN], "reviewer_model": "unknown"}});
    ok(client, "new_document", new).await?;
    Ok(())
}

#[tokio::test]
async fn check_for_changes_names_new_approvals_and_withdrawals() {
    let (server, client) = started().await.unwrap();
    review(&client).await.unwrap();
    let check = "check_for_changes";
    let revision = ask(&client, PLAN, Some(AMENDMENT), "REQUEST-TEXT")
        .await
        .unwrap();
    let start = ok(
        &client,
        check,
        json!({"documents": [{"document_id": PLAN}]}),
    );
    let start = start.await.unwrap();
    assert_eq!(
        start["documents"],
        json!([{"document_id": PLAN, "revision": 3, "last_comment": 0, "last_approval": 0,
                "last_answers": 0,
                "reviews": [{"document_id": "JD-2", "revision": 1, "last_comment": 0,
                             "last_approval": 0, "last_answers": 0}]}])
    );
    approve(&server, Some(AMENDMENT), "REQUEST-TEXT", revision).unwrap();
    let signed = json!({"document_id": "JD-2", "set": {"status": "done", "signed_off_by": "Joe"}});
    ok(&client, "change_document_front_matter", signed)
        .await
        .unwrap();

    let again = json!({"documents": start["documents"]});
    let answer = ok(&client, check, again).await.unwrap();
    let plan = &answer["changes"][0];
    assert_eq!(
        plan["approvals"],
        json!([{"id": "JD-1-A1", "kind": "user_approval", "file": AMENDMENT,
                "revision": revision, "author": "joe", "client": "joedocs-web"}])
    );
    let client_name = answer["changes"][1]["revisions"][0]["client"].clone();
    assert_eq!(
        answer["changes"][1]["approvals"],
        json!([{"id": "JD-2-A1", "kind": "recorded_by_key", "revision": 2, "author": "laptop",
                "client": client_name}])
    );
    assert_eq!(answer["documents"][0]["last_approval"], 1);
    assert_eq!(answer["documents"][0]["reviews"][0]["last_approval"], 1);

    // A withdrawal alone is a change, though it makes no revision.
    let mut store = store_from(&server.root, &config()).unwrap();
    let joe = Actor::new("joe", "joedocs-web").with_user(store.user("joe").unwrap().id);
    store
        .withdraw_approval(&joe, "JD-1-A1", "REASON-TEXT", None)
        .unwrap();
    let again = json!({"documents": answer["documents"]});
    let withdrawn = ok(&client, check, again).await.unwrap();
    assert_eq!(
        withdrawn["changes"],
        json!([{"document_id": PLAN, "type": "plans", "revisions": [], "comments": [],
                "approvals": [{"id": "JD-1-A2", "kind": "withdrawal", "withdraws": "JD-1-A1",
                               "file": AMENDMENT, "revision": revision, "author": "joe",
                               "client": "joedocs-web"}]}])
    );
    for told in [&answer, &withdrawn] {
        assert!(!told.to_string().contains("-TEXT"), "{told}");
    }
    let last = json!({"documents": withdrawn["documents"]});
    let quiet = ok(&client, check, last).await.unwrap();
    assert_eq!(quiet["changes"], json!([]));

    // As 0.7.8 knew the documents: nothing of approvals, and no error.
    let mut old = start["documents"].clone();
    let known = old[0].as_object_mut().unwrap();
    known.remove("last_approval");
    let known = old[0]["reviews"][0].as_object_mut().unwrap();
    known.remove("last_approval");
    let answer = ok(&client, check, json!({"documents": old})).await.unwrap();
    assert_eq!(answer["changes"].as_array().unwrap().len(), 2, "{answer}");
    for change in answer["changes"].as_array().unwrap() {
        assert!(change.get("approvals").is_none(), "{change}");
    }
    assert_eq!(answer["documents"], withdrawn["documents"]);

    // Further on than the document is.
    let ahead = json!({"documents": [{"document_id": PLAN, "last_approval": 3}]});
    let refused = error(&client, check, ahead).await.unwrap();
    assert_eq!(refused["code"], "invalid_argument", "{refused}");
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}
