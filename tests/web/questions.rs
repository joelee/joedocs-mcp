//! The questions of a document in the web interface (JD-179): the check on
//! their markers when a text is saved, and in the editor's preview (STEP-04).

use joedocs::document::front_matter::Fields;
use joedocs::store::{Actor, NewDocument, NewFile};

use super::mistakes::{LINE, MISTAKES};
use super::old_text::put_in_vault;
use super::*;

const GOOD: &str = "Now? <!-- ua:D-1 yesno -->\n";
const BAD: &str = "Now? <!-- ua:D-1 yes/no -->\n";
/// The start of what is said of [`BAD`], as HTML writes it.
const WRONG: &str = "line 1: &#60;!-- ua:D-1 yes/no --&#62; has the word &#34;yes/no&#34;, which JoeDocs does not know. Write, for example: ";
const EDIT: &str = "/admin/documents/JD-1/edit";
const FILES: &str = "/admin/documents/JD-1/files";

/// JD-1, a note at revision 2 that asks a question, with the file `item`
/// that asks one too.
fn asking(store: &mut Store) -> TestResult<()> {
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let key = Actor::new("mm-claude", "claude-code").with_key("key-1");
    store.create(
        &key,
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Note".into(),
            content: GOOD.into(),
            multifile: true,
            ..NewDocument::default()
        },
    )?;
    store.create_file(
        &key,
        &NewFile {
            document_id: "JD-1".into(),
            file: "item".into(),
            content: GOOD.into(),
            front_matter: Fields::new(),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

/// The form that saves `text`, as a browser sends it.
fn saving<'f>(fields: &[(&'f str, &'f str)], text: &'f str) -> Vec<(&'f str, &'f str)> {
    [fields, &[("content", text)]].concat()
}

#[tokio::test]
async fn a_save_with_a_mistake_in_a_marker_is_refused_and_keeps_the_text() -> TestResult<()> {
    let (server, initial, _) = start_with_two_users_configured(|_| {}, asking).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &initial).await?;
    let new = [
        ("project", "joedocs"),
        ("type", "notes"),
        ("title", "New"),
        ("status", "draft"),
    ];
    let uploaded = [("uploaded", "from disk.md"), ("left_out", "[]")];
    let main = [("revision", "2"), ("status", "draft")];
    let forms: [(&str, Vec<(&str, &str)>); 6] = [
        ("/admin/documents", new.to_vec()),
        ("/admin/documents", [new.as_slice(), &uploaded].concat()),
        (EDIT, main.to_vec()),
        (EDIT, vec![("revision", "2"), ("file", "item")]),
        (FILES, vec![("path", "two")]),
        (FILES, [[("path", "two")].as_slice(), &uploaded].concat()),
    ];
    for m in &MISTAKES {
        let text = format!("{}\nMore & more.\n", m.text);
        // As a browser sends the text.
        let sent = text.replace('\n', "\r\n");
        let said = escaped(&format!(
            "invalid content: {}. Nothing was written",
            m.refusal(LINE)
        ));
        let notice = format!("<p class=\"notice error\" role=\"alert\">{said}</p>");
        for (address, fields) in &forms {
            let form = saving(fields, &sent);
            let refused = server
                .post_form(address, &alice, Some(&csrf), &form)
                .await?;
            assert_eq!(refused.status, 400, "{address} {form:?}: {}", refused.body);
            assert!(
                refused.body.contains(&notice),
                "{address} {form:?}: {}",
                refused.body
            );
            assert_eq!(field_of(&refused, "content"), text);
        }
        let store = beside(&server)?;
        let note = store.document_info("JD-1")?;
        assert_eq!((note.revision, note.files), (2, 1), "{}", m.marker);
        assert!(store.document_info("JD-2").is_err(), "{}", m.marker);
    }

    // With the marker put right, the same page saves it.
    let sent = format!("{GOOD}\nMore & more.\n").replace('\n', "\r\n");
    let saved = server
        .post_form(EDIT, &alice, Some(&csrf), &saving(&main, &sent))
        .await?;
    assert_eq!(saved.status, 303, "{}", saved.body);
    server.stop().await
}

/// D-06: only a mistake that the save makes is refused.
#[tokio::test]
async fn the_editor_takes_an_edit_beside_each_old_mistake() -> TestResult<()> {
    let (server, initial, _) = start_with_two_users_configured(|_| {}, asking).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &initial).await?;
    let mut revision = 2;
    for m in &MISTAKES {
        put_in_vault(server.dir.path(), m.text)?;
        let sent = format!("New.\n\n{}\nMore.\n", m.text).replace('\n', "\r\n");
        for field in [("status", "draft"), ("file", "item")] {
            let read = revision.to_string();
            let form = saving(&[("revision", &read), field], &sent);
            let saved = server.post_form(EDIT, &alice, Some(&csrf), &form).await?;
            assert_eq!(saved.status, 303, "{field:?} {}: {}", m.marker, saved.body);
            revision += 1;
            assert_eq!(beside(&server)?.document_info("JD-1")?.revision, revision);
        }
    }
    server.stop().await
}

#[tokio::test]
async fn the_preview_says_what_a_save_would_refuse() -> TestResult<()> {
    let (server, initial, _) = start_with_two_users_configured(|_| {}, asking).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &initial).await?;
    // Which text of the store each editor's text takes the place of. The
    // others write no document.
    for (address, checks) in [
        ("/admin/documents/new", Some("data-checks=\"new\"")),
        (
            "/admin/documents/JD-1/files/new",
            Some("data-checks=\"new\""),
        ),
        (EDIT, Some("data-checks=\"stored\"")),
        (
            "/admin/documents/JD-1/edit?file=item",
            Some("data-checks=\"stored\" data-file=\"item\""),
        ),
        ("/admin/documents/JD-1/comments/new", None),
    ] {
        let page = server.get(address, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{address}: {}", page.body);
        assert!(page.body.contains("data-editor"), "{address}");
        match checks {
            Some(checks) => assert!(page.body.contains(checks), "{address}: {}", page.body),
            None => assert!(
                !page.body.contains("data-checks"),
                "{address}: {}",
                page.body
            ),
        }
    }
    let preview = async |more: &[(&str, &str)], text: &str| -> TestResult<String> {
        let form = [&[("project", "joedocs"), ("content", text)], more].concat();
        let shown = server
            .post_form("/admin/preview", &alice, Some(&csrf), &form)
            .await?;
        assert_eq!(shown.status, 200, "{more:?}: {}", shown.body);
        Ok(shown.body)
    };
    let notice = format!(
        "<p class=\"notice error editor-mistake\">Saving this text will be refused: {WRONG}"
    )
    .replace("&#60;", "&lt;")
    .replace("&#62;", "&gt;")
    .replace("&#34;", "&quot;");
    let document = ("document", "JD-1");
    let stored = ("checks", "stored");
    let item = ("file", "item");
    for more in [
        vec![("checks", "new")],
        vec![("checks", "new"), document],
        vec![stored, document],
        vec![stored, document, item],
    ] {
        let shown = preview(&more, BAD).await?;
        assert!(shown.starts_with(&notice), "{more:?}: {shown}");
        assert!(shown.contains("<p>Now? </p>"), "{more:?}: {shown}");
        let shown = preview(&more, GOOD).await?;
        assert!(shown.starts_with("<p>"), "{more:?}: {shown}");
    }
    // A comment's preview says nothing of it.
    for more in [vec![], vec![document]] {
        assert!(!preview(&more, BAD).await?.contains("notice"), "{more:?}");
    }
    // Neither does that of a text which had the mistake before.
    put_in_vault(server.dir.path(), BAD)?;
    let more = format!("{BAD}\nMore.\n");
    for file in [vec![stored, document], vec![stored, document, item]] {
        assert!(!preview(&file, &more).await?.contains("notice"), "{file:?}");
        let twice = preview(&file, &format!("{BAD}\n{BAD}")).await?;
        assert!(
            twice.starts_with(&notice.replace("line 1", "line 3")),
            "{file:?}: {twice}"
        );
    }
    // In a new file it is new.
    let shown = preview(&[("checks", "new"), document], &more).await?;
    assert!(shown.starts_with(&notice), "{shown}");
    server.stop().await
}
