//! Store tests of the check on a question's marker (JD-179 STEP-04, D-06 and
//! D-07): the writes that bring a text refuse a new mistake and write
//! nothing, an old one stops no change to the rest, and what only brings
//! back or moves a text is not checked.

use super::super::*;
use super::{Fixture, actor, fields, fixture, invalid_parts, new_doc, read, replacement, update};
use crate::document::front_matter::Fields;
use serde_json::json;

const BAD: &str = "Now? <!-- ua:D-1 yes/no -->\n";
const GOOD: &str = "Now? <!-- ua:D-1 yesno -->\n";
const MAIN: &str = "joedocs/plans/Plan/Plan.md";
const ITEM: &str = "joedocs/plans/Plan/item.md";

/// JD-1 "Plan" with its file `item`, both asking a question, at revision 2.
fn plan() -> Fixture {
    let mut fx = fixture();
    let new = NewDocument {
        multifile: true,
        content: GOOD.into(),
        front_matter: fields(json!({"planner_model": "unknown"})),
        ..new_doc("Plan")
    };
    fx.store.create(&actor(), new).unwrap();
    fx.store
        .create_file(&actor(), &new_file("item", GOOD))
        .unwrap();
    fx
}

fn new_file(file: &str, content: &str) -> NewFile {
    NewFile {
        document_id: "JD-1".into(),
        file: file.into(),
        content: content.into(),
        front_matter: Fields::new(),
        expected_revision: None,
        summary: None,
    }
}

fn writes(files: &[(&str, &str)]) -> WriteFiles {
    WriteFiles {
        document_id: "JD-1".into(),
        files: files
            .iter()
            .map(|(file, content)| FileWrite {
                file: (*file).into(),
                content: (*content).into(),
                front_matter: Fields::new(),
            })
            .collect(),
        expected_revision: None,
        summary: None,
    }
}

/// Puts [`BAD`] in the place of [`GOOD`] in both files, as a `JoeDocs` that did
/// not check them wrote it, and has a revision of each keep it.
fn with_old_mistakes(fx: &mut Fixture) {
    for (path, table) in [(MAIN, "documents"), (ITEM, "document_files")] {
        let text = read(fx, path).replace(GOOD, BAD);
        fs::write(fx.paths.home.join(path), &text).unwrap();
        let sum = super::super::documents::sha256(text.as_bytes());
        let sql = format!("UPDATE {table} SET content_sha256 = ?1");
        assert_eq!(fx.store.conn.execute(&sql, [sum]).unwrap(), 1);
    }
    let set = fields(json!({"tags": ["old"]}));
    let by = actor();
    fx.store
        .change_front_matter(&by, "JD-1", &set, &[], None)
        .unwrap();
    fx.store
        .change_file_front_matter(&by, "JD-1", "item", &set, &[], None)
        .unwrap();
}

fn revision(fx: &Fixture) -> u64 {
    fx.store.document_info("JD-1").unwrap().revision
}

/// Every write that brings a text, each making its file's whole text or
/// its end `text`, by its name.
fn all_writes(fx: &mut Fixture, text: &str) -> Vec<(&'static str, Result<(), Error>)> {
    let by = actor();
    let store = &mut fx.store;
    let now = store.document_info("JD-1").unwrap().revision;
    let to = [replacement(GOOD, text)];
    vec![
        (
            "create",
            store
                .create(
                    &by,
                    NewDocument {
                        content: text.into(),
                        front_matter: fields(json!({"planner_model": "unknown"})),
                        ..new_doc("Another")
                    },
                )
                .map(drop),
        ),
        (
            "update",
            store.update(&by, update("JD-1", text, now)).map(drop),
        ),
        ("edit", store.edit(&by, "JD-1", &to, None, None).map(drop)),
        (
            "append",
            store.append(&by, "JD-1", text, None, None).map(drop),
        ),
        (
            "create_file",
            store.create_file(&by, &new_file("new", text)).map(drop),
        ),
        (
            "update_file",
            store
                .update_file(&by, "JD-1", "item", text, &Fields::new(), None, None)
                .map(drop),
        ),
        (
            "edit_file",
            store
                .edit_file(&by, "JD-1", "item", &to, None, None)
                .map(drop),
        ),
        (
            "append_file",
            store
                .append_file(&by, "JD-1", "item", text, None, None)
                .map(drop),
        ),
    ]
}

#[test]
fn a_write_that_brings_a_mistake_is_refused_and_writes_nothing() {
    let mut fx = plan();
    let log = super::git_log(&fx);
    for (name, result) in all_writes(&mut fx, BAD) {
        let (field, message) = invalid_parts(result);
        assert_eq!(field, "content", "{name}");
        // The appends come after the question that is there.
        let line = if name.starts_with("append") { 3 } else { 1 };
        assert!(
            message.starts_with(&format!(
                "line {line}: <!-- ua:D-1 yes/no --> has the word \"yes/no\""
            )),
            "{name}: {message}"
        );
        assert!(
            message.ends_with(". Nothing was written"),
            "{name}: {message}"
        );
    }
    let files = writes(&[("item", "Fine.\n"), ("two", BAD)]);
    let (field, message) = invalid_parts(fx.store.write_files(&actor(), &files));
    assert_eq!(field, "content");
    assert!(
        message.starts_with("file 2: line 1: <!-- ua:D-1 yes/no --> has the word"),
        "{message}"
    );
    assert_eq!(revision(&fx), 2);
    assert_eq!(super::git_log(&fx), log);
    assert!(read(&fx, MAIN).ends_with(GOOD));
    assert!(read(&fx, ITEM).ends_with(GOOD));
}

#[test]
fn an_old_mistake_stops_no_change_to_the_rest() {
    let mut fx = plan();
    with_old_mistakes(&mut fx);
    let by = actor();
    let kept = format!("{BAD}\nMore.\n");
    let store = &mut fx.store;
    store.update(&by, update("JD-1", &kept, 4)).unwrap();
    let edits = [replacement("More.", "Even more.")];
    store.edit(&by, "JD-1", &edits, None, None).unwrap();
    store
        .append(&by, "JD-1", "Still more.\n", None, None)
        .unwrap();
    store
        .update_file(&by, "JD-1", "item", &kept, &Fields::new(), None, None)
        .unwrap();
    store
        .edit_file(&by, "JD-1", "item", &edits, None, None)
        .unwrap();
    store
        .append_file(&by, "JD-1", "item", "Still more.\n", None, None)
        .unwrap();
    store.write_files(&by, &writes(&[("item", &kept)])).unwrap();

    // One more of the same is new, and so is the old one in another file.
    let twice = format!("{BAD}\n{BAD}");
    for result in [
        store.update(&by, update("JD-1", &twice, 11)).map(drop),
        store.append(&by, "JD-1", BAD, None, None).map(drop),
        store
            .append_file(&by, "JD-1", "item", BAD, None, None)
            .map(drop),
        store.write_files(&by, &writes(&[("two", BAD)])).map(drop),
        store.create_file(&by, &new_file("two", BAD)).map(drop),
    ] {
        assert_eq!(invalid_parts(result).0, "content");
    }
    assert_eq!(revision(&fx), 11);
}

#[test]
fn what_only_brings_back_or_moves_a_text_is_not_checked() {
    let mut fx = plan();
    with_old_mistakes(&mut fx);
    let by = actor();
    let store = &mut fx.store;
    // Revision 4 holds both mistakes; 5 to 7 have none.
    store.update(&by, update("JD-1", GOOD, 4)).unwrap();
    store
        .update_file(&by, "JD-1", "item", GOOD, &Fields::new(), None, None)
        .unwrap();
    store
        .append(&by, "JD-1", "See ((item)).\n", None, None)
        .unwrap();

    store.restore_version(&by, "JD-1", 4, None, None).unwrap();
    assert!(read(&fx, MAIN).contains(BAD));
    assert!(read(&fx, ITEM).contains(BAD));
    let store = &mut fx.store;
    store.archive_file(&by, "JD-1", "item", None, None).unwrap();
    store.restore_file(&by, "JD-1", "item", 4).unwrap();
    store.archive(&by, "JD-1", "test").unwrap();
    store.unarchive(&by, "JD-1").unwrap();
    store.move_document(&by, "JD-1", "ideas", None).unwrap();
    store.move_document(&by, "JD-1", "plans", None).unwrap();
    store
        .create(
            &by,
            NewDocument {
                multifile: true,
                content: "See ((JD-1/item)).\n".into(),
                front_matter: fields(json!({"planner_model": "unknown"})),
                ..new_doc("Other")
            },
        )
        .unwrap();
    // A file moves to another document, and links are written anew.
    store.move_file(&by, "JD-1", "item", "JD-2", None).unwrap();
    let relink = RenameOptions {
        rewrite_links: true,
    };
    store
        .rename_with(&by, "JD-1", "Newer", None, relink)
        .unwrap();
    let set = fields(json!({"tags": ["new"]}));
    store
        .change_front_matter(&by, "JD-1", &set, &[], None)
        .unwrap();
    assert!(read(&fx, "joedocs/plans/Newer/Newer.md").contains(BAD));
    assert!(read(&fx, "joedocs/plans/Other/item.md").contains(BAD));
}
