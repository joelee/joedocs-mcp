//! The questions of a document over MCP (JD-179): the check on their markers
//! in every tool that writes a text (STEP-04, AMD01-REQ-14).

use super::mistakes::{LINE, MISTAKES};
use super::*;

const GOOD: &str = "Now? <!-- ua:D-1 yesno -->\n";
const NOTE: &str = "JD-1";

/// A server whose first document is the note "Note", with the file `item`,
/// both of [`GOOD`].
async fn asking() -> TestResult<(Server, Client)> {
    let server = start().await?;
    let client = server.client(&server.writer).await?;
    let new = json!({"project": "joedocs", "type": "notes", "title": "Note", "content": GOOD});
    let made = ok(&client, "new_document", new).await?;
    assert_eq!(made["document_id"], NOTE);
    let file = json!({"document_id": NOTE, "file": "item", "content": GOOD});
    ok(&client, "new_document_file", file).await?;
    Ok((server, client))
}

/// All that a write could have changed: the list of documents, and the note
/// with its files.
async fn all_there_is(client: &Client) -> TestResult<Vec<Value>> {
    let of_note = json!({"document_id": NOTE});
    let item = json!({"document_id": NOTE, "file": "item"});
    Ok(vec![
        ok(client, "list_documents", json!({"project": "joedocs"})).await?,
        ok(client, "list_document_files", of_note.clone()).await?,
        ok(client, "get_document", of_note).await?,
        ok(client, "get_document", item).await?,
    ])
}

#[tokio::test]
async fn every_tool_that_writes_a_text_refuses_each_mistake_in_a_marker() {
    let (server, client) = asking().await.unwrap();
    let before = all_there_is(&client).await.unwrap();
    for m in &MISTAKES {
        let new =
            json!({"project": "joedocs", "type": "notes", "title": "Other", "content": m.text});
        let edits = json!([{"old": GOOD, "new": m.text}]);
        // The text it is added to and an empty line stand above.
        let added = LINE + 2;
        for (tool, args, file, line) in [
            ("new_document", new, "", LINE),
            (
                "new_document_file",
                json!({"document_id": NOTE, "file": "two", "content": m.text}),
                "",
                LINE,
            ),
            (
                "update_document",
                json!({"document_id": NOTE, "content": m.text, "expected_revision": 2}),
                "",
                LINE,
            ),
            (
                "update_document",
                json!({"document_id": NOTE, "file": "item", "content": m.text, "expected_revision": 2}),
                "",
                LINE,
            ),
            (
                "edit_document",
                json!({"document_id": NOTE, "edits": edits}),
                "",
                LINE,
            ),
            (
                "edit_document",
                json!({"document_id": NOTE, "file": "item", "edits": edits}),
                "",
                LINE,
            ),
            (
                "append_to_document",
                json!({"document_id": NOTE, "content": m.text}),
                "",
                added,
            ),
            (
                "append_to_document",
                json!({"document_id": NOTE, "file": "item", "content": m.text}),
                "",
                added,
            ),
            (
                "write_document_files",
                json!({"document_id": NOTE, "files": [
                    {"file": "two", "content": "Fine.\n"}, {"file": "item", "content": m.text}]}),
                "file 2: ",
                LINE,
            ),
        ] {
            let refused = error(&client, tool, args).await.unwrap();
            assert_eq!(refused["code"], "invalid_argument", "{tool}: {refused}");
            assert_eq!(refused["field"], "content", "{tool}: {refused}");
            let said = m.refusal(line);
            assert_eq!(
                refused["message"],
                format!("invalid content: {file}{said}. Nothing was written"),
                "{tool}"
            );
        }
        let now = all_there_is(&client).await.unwrap();
        assert_eq!(now, before, "{}", m.marker);
    }
    server.stop().await.unwrap();
}

/// D-06: only a mistake that the write makes is refused.
#[tokio::test]
async fn every_tool_takes_an_edit_beside_each_old_mistake() {
    let (server, client) = asking().await.unwrap();
    let mut revision = 2;
    for m in &MISTAKES {
        old_text::put_in_vault(&server.root, m.text).unwrap();
        let first = m.text.lines().next().unwrap();
        let longer = format!("{}\nMore.\n", m.text);
        let edits = json!([{"old": first, "new": format!("New. {first}")}]);
        for (tool, args) in [
            ("update_document", json!({"content": longer})),
            (
                "update_document",
                json!({"file": "item", "content": longer}),
            ),
            ("edit_document", json!({"edits": edits})),
            ("edit_document", json!({"file": "item", "edits": edits})),
            ("append_to_document", json!({"content": "Last.\n"})),
            (
                "append_to_document",
                json!({"file": "item", "content": "Last.\n"}),
            ),
            (
                "write_document_files",
                json!({"files": [{"file": "item", "content": longer}]}),
            ),
        ] {
            let mut args = args;
            args["document_id"] = json!(NOTE);
            args["expected_revision"] = json!(revision);
            let written = ok(&client, tool, args).await.unwrap();
            revision += 1;
            assert_eq!(written["revision"], revision, "{tool}: {written}");
        }
        for file in [json!({}), json!({"file": "item"})] {
            let mut args = file;
            args["document_id"] = json!(NOTE);
            let now = ok(&client, "get_document", args).await.unwrap();
            let text = now["markdown"].as_str().unwrap();
            assert!(text.contains(m.marker), "{text}");
        }
    }
    server.stop().await.unwrap();
}
