//! The questions of a document over MCP (JD-179): the check on their markers
//! in every tool that writes a text (STEP-04).

use super::*;

const GOOD: &str = "Now? <!-- ua:D-1 yesno -->\n";
const BAD: &str = "Now? <!-- ua:D-1 yes/no -->\n";

#[tokio::test]
async fn every_tool_that_writes_a_text_refuses_a_mistake_in_a_marker() {
    let server = start().await.unwrap();
    let client = server.client(&server.writer).await.unwrap();
    let new = |title: &str, content: &str| json!({"project": "joedocs", "type": "notes", "title": title, "content": content});
    let made = ok(&client, "new_document", new("Note", GOOD))
        .await
        .unwrap();
    let id = made["document_id"].clone();
    let file = json!({"document_id": id, "file": "item", "content": GOOD});
    ok(&client, "new_document_file", file).await.unwrap();

    let edits = json!([{"old": GOOD, "new": BAD}]);
    for (tool, args, at) in [
        ("new_document", new("Other", BAD), "line 1: "),
        (
            "update_document",
            json!({"document_id": id, "content": BAD, "expected_revision": 2}),
            "line 1: ",
        ),
        (
            "update_document",
            json!({"document_id": id, "file": "item", "content": BAD, "expected_revision": 2}),
            "line 1: ",
        ),
        (
            "edit_document",
            json!({"document_id": id, "edits": edits}),
            "line 1: ",
        ),
        (
            "edit_document",
            json!({"document_id": id, "file": "item", "edits": edits}),
            "line 1: ",
        ),
        (
            "append_to_document",
            json!({"document_id": id, "content": BAD}),
            "line 3: ",
        ),
        (
            "append_to_document",
            json!({"document_id": id, "file": "item", "content": BAD}),
            "line 3: ",
        ),
        (
            "new_document_file",
            json!({"document_id": id, "file": "two", "content": BAD}),
            "line 1: ",
        ),
        (
            "write_document_files",
            json!({"document_id": id, "files": [
                {"file": "two", "content": "Fine.\n"}, {"file": "item", "content": BAD}]}),
            "file 2: line 1: ",
        ),
    ] {
        let refused = error(&client, tool, args).await.unwrap();
        assert_eq!(refused["code"], "invalid_argument", "{tool}: {refused}");
        assert_eq!(refused["field"], "content", "{tool}: {refused}");
        assert_eq!(
            refused["message"],
            format!(
                "invalid content: {at}<!-- ua:D-1 yes/no --> has the word \"yes/no\", which JoeDocs does not know. Write, for example: <!-- ua:D-1 yesno -->. Nothing was written"
            ),
            "{tool}"
        );
    }
    let now = ok(&client, "get_document", json!({"document_id": id}))
        .await
        .unwrap();
    assert_eq!(now["document"]["revision"], 2);
    let files = ok(&client, "list_document_files", json!({"document_id": id}))
        .await
        .unwrap();
    assert_eq!(files["files"].as_array().unwrap().len(), 2, "{files}");
}
