//! Questions to answer (JD-179), for `scratch_seed.rs`: a document with
//! every kind of question, one whose questions stand in its other files, a
//! plan that asks for an approval as well, one with answers in each of the
//! places they can stand, and one with answers to finish later. The person
//! of `approver.rs` gives the answers through the pages' routes.

use serde_json::json;

use super::approver::Approver;
use super::{Client, Result, add_text_file, asking, call, comment, create, say, small_plan};

/// The questions the tests use too, without those with a mistake, which no
/// write takes.
const SAMPLE: &str = include_str!("../../tests/fixtures/questions/sample.md");

const TWO: &str = "Which colour? <!-- ua:Q-1 select:Red,Green,Blue default:Blue -->\n\nWho is it for? <!-- ua:Q-2 required -->\n";

pub(crate) async fn questions(client: &Client, person: &mut Approver) -> Result<()> {
    let end = SAMPLE.find("## What a mistake looks like");
    let every = &SAMPLE[..end.unwrap_or(SAMPLE.len())];
    let (every, _) = note(client, "Every kind of question sample", every).await?;

    let text = "# Questions in files sample\n\nThis file asks nothing; two of the others do. A line above names them.\n";
    let (files, _) = note(client, "Questions in files sample", text).await?;
    for (file, text) in [
        ("items/colours", TWO),
        ("items/done", "Nothing to answer here.\n"),
        ("items/phones", "Phones too? <!-- ua:Q-1 yesno -->\n"),
    ] {
        add_text_file(client, &files, file, text).await?;
    }

    let title = "Questions and a request sample";
    let mut plan = small_plan(title, "Uploads take half the time of today.");
    plan.push_str("\n## 15. Open questions\n\n- Do we measure on a phone as well? <!-- ua:Q-1 yesno default:yes -->\n- Which file sizes count? <!-- ua:Q-2 required -->\n");
    let title = format!("Delivery plan - {title}");
    let kind = ("plans", "draft");
    let (both, _) = create(client, "demo", kind, &title, &plan, asking()).await?;

    let sets = every_status(client, person).await?;
    say(&format!(
        "questions: {every} has every kind, {files} asks in two other files, {both} asks for an approval too, and {sets} has answers of {} in each status",
        person.name
    ))?;
    finish_later(client, person).await
}

/// Answers that are not finished (JD-179 AMD01). In the main file an agent
/// accepted feedback that left a needed question open, so the person can
/// answer the rest. In the other, a question changed after its answer, which
/// was then sent again unconfirmed, beside a suggestion.
pub(crate) async fn finish_later(client: &Client, person: &mut Approver) -> Result<()> {
    let intro = "# Answers to finish later sample\n\nAn agent accepted the feedback on this file, which left a needed question open. The answers to the other file hold one from before its question changed, and a suggestion: see the **Comments** tab.\n\n";
    let title = "Answers to finish later sample";
    let (id, _) = note(client, title, &format!("{intro}{TWO}")).await?;
    let text = "How often do we clean up? <!-- ua:Q-1 select:Daily,Weekly,Monthly default:Weekly -->\n\nDo we tell everyone first? <!-- ua:Q-2 yesno default:yes -->\n\nWho does it? <!-- ua:Q-3 required -->\n";
    add_text_file(client, &id, "changed", text).await?;

    let one = [("Q-1", "Green", "The same green as the icon.")];
    person.answer(&id, "", &one, "feedback").await?;
    let accept = json!({ "comment_id": format!("{id}-1"), "response": "accept" });
    call(client, "respond_to_answers", accept).await?;

    let both = [("Q-1", "Monthly", ""), ("Q-3", "Whoever is on call", "")];
    person.answer(&id, "changed", &both, "submit").await?;
    let args = json!({ "document_id": id, "file": "changed", "expected_revision": 2,
        "edits": [{ "old": "do we clean up", "new": "do we check the backups" }], "summary": "Ask about the backups" });
    call(client, "edit_document", args).await?;
    let again = [("Q-3", "Whoever is on call, in turns", "")];
    person.answer(&id, "changed", &again, "feedback").await?;
    say(&format!(
        "questions: {id} has accepted feedback with a needed question open, and in `changed` an old answer beside a suggestion"
    ))
}

async fn note(client: &Client, title: &str, text: &str) -> Result<(String, u64)> {
    let tags = json!({ "tags": ["sample"] });
    create(client, "demo", ("notes", "draft"), title, text, tags).await
}

/// One document with a set of answers in every status: each file's are a
/// set of their own. Those to the main file were revoked and sent again.
async fn every_status(client: &Client, person: &mut Approver) -> Result<String> {
    let intro = "# Answers in every status sample\n\nEach file has answers that stand somewhere else: see the **Comments** tab.\n\n";
    let title = "Answers in every status sample";
    let (id, _) = note(client, title, &format!("{intro}{TWO}")).await?;
    for file in ["feedback", "outdated", "returned", "submitted"] {
        add_text_file(client, &id, file, TWO).await?;
    }
    let both = [("Q-1", "Red", "Not too bright."), ("Q-2", "Everyone", "")];

    person.answer(&id, "", &both, "submit").await?;
    person.revoke(&id, 1).await?;
    person.answer(&id, "", &both, "submit").await?;
    let accept = json!({ "comment_id": format!("{id}-2"), "response": "accept" });
    call(client, "respond_to_answers", accept).await?;

    let one = [("Q-1", "Green", "Who is it for? That is not clear to me.")];
    person.answer(&id, "feedback", &one, "feedback").await?;
    person.answer(&id, "outdated", &both, "submit").await?;
    let args = json!({ "document_id": id, "file": "outdated", "expected_revision": 5,
        "edits": [{ "old": "Red,Green,Blue", "new": "Red,Green,Blue,Black" }], "summary": "Black as well" });
    call(client, "edit_document", args).await?;
    person.answer(&id, "returned", &both, "submit").await?;
    let back = json!({ "comment_id": format!("{id}-5"), "response": "return", "question": "Does **everyone** include readers?" });
    call(client, "respond_to_answers", back).await?;
    person.answer(&id, "submitted", &both, "submit").await?;
    comment(
        client,
        &id,
        "An ordinary comment, beside the answers.",
        None,
    )
    .await?;
    Ok(id)
}
