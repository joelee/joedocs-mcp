//! Approvals over MCP (JD-173): what a key's writes record (STEP-03).

use joedocs::auth::OsRandom;
use joedocs::db::{ApprovalAction, ApprovalRow};
use joedocs::store::{GlobalRole, RequestShown};

use super::*;

const PLAN: &str = "JD-1";
const AMENDMENT: &str = "amendments/01-more";

/// The configuration of these tests: no authenticator code, which has its
/// tests in the store.
fn config() -> Config {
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

#[tokio::test]
async fn a_key_that_repeats_a_users_approval_follows_it_while_the_text_is_the_same() {
    let (server, client) = started().await.unwrap();
    let change = "change_document_front_matter";
    let named = |file: Option<&str>| {
        let mut args =
            json!({"document_id": PLAN, "set": {"status": "approved", "approved_by": "Joe"}});
        if let Some(file) = file {
            args["file"] = json!(file);
        }
        args
    };
    let ask = |file: Option<&str>| {
        let mut args = json!({"document_id": PLAN,
            "set": {"status": "review", "approval_requested": "Approve this"}});
        if let Some(file) = file {
            args["file"] = json!(file);
        }
        args
    };
    // Asked, approved by joe, and written into the document by the key.
    let asked = ok(
        &client,
        change,
        json!({"document_id": PLAN, "set": {"approval_requested": "Approve this plan"}}),
    )
    .await
    .unwrap();
    let revision = asked["revision"].as_u64().unwrap();
    assert_eq!(
        approve(&server, None, "Approve this plan", revision).unwrap(),
        "JD-1-A1"
    );
    // The amendment is another file, so its record is a decision of its own,
    // though the plan's approval has no record yet.
    ok(&client, change, named(Some(AMENDMENT))).await.unwrap();
    ok(&client, change, named(None)).await.unwrap();
    // One record follows one approval: the next is on its own again.
    ok(
        &client,
        change,
        json!({"document_id": PLAN, "set": {"status": "done", "signed_off_by": "Joe"}}),
    )
    .await
    .unwrap();
    let lines = told(&server, PLAN).unwrap();
    assert!(lines[0].ends_with(": joe"), "{lines:?}");
    assert!(
        lines[2].ends_with("approved_by Joe by laptop, follows A1"),
        "{lines:?}"
    );
    assert!(lines[1].ends_with("approved_by Joe by laptop"), "{lines:?}");
    assert!(
        lines[3].ends_with("signed_off_by Joe by laptop"),
        "{lines:?}"
    );

    // Approved again on the web, and withdrawn before the key writes it.
    let asked = ok(&client, change, ask(Some(AMENDMENT))).await.unwrap();
    let revision = asked["revision"].as_u64().unwrap();
    let id = approve(&server, Some(AMENDMENT), "Approve this", revision).unwrap();
    assert_eq!(id, "JD-1-A5");
    let mut store = store_from(&server.root, &config()).unwrap();
    let joe = Actor::new("joe", "joedocs-web").with_user(store.user("joe").unwrap().id);
    store
        .withdraw_approval(&joe, &id, "Too early", None)
        .unwrap();
    ok(&client, change, named(Some(AMENDMENT))).await.unwrap();
    assert_eq!(records(&server, PLAN).unwrap()[6].follows, None);

    // And once more, with another text in the key's write.
    let asked = ok(&client, change, ask(Some(AMENDMENT))).await.unwrap();
    let revision = asked["revision"].as_u64().unwrap();
    approve(&server, Some(AMENDMENT), "Approve this", revision).unwrap();
    let mut write = json!({"document_id": PLAN, "file": AMENDMENT, "content": "Other text.",
                           "front_matter": {"status": "approved", "approved_by": "Joe"}});
    write["expected_revision"] = json!(revision + 1);
    ok(&client, "update_document", write).await.unwrap();
    let all = records(&server, PLAN).unwrap();
    assert_eq!((all.len(), all[8].follows), (9, None));

    // A renamed file is still the file joe approved.
    let asked = ok(&client, change, ask(Some(AMENDMENT))).await.unwrap();
    let revision = asked["revision"].as_u64().unwrap();
    approve(&server, Some(AMENDMENT), "Approve this", revision).unwrap();
    ok(
        &client,
        "rename_document",
        json!({"document_id": PLAN, "file": AMENDMENT, "new_file": "amendments/01-renamed"}),
    )
    .await
    .unwrap();
    ok(&client, change, named(Some("amendments/01-renamed")))
        .await
        .unwrap();
    let all = records(&server, PLAN).unwrap();
    assert_eq!((all.len(), all[10].follows), (11, Some(10)));
    rebuilds_the_same(&server, PLAN).unwrap();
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
