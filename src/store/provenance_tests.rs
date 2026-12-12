//! Store tests of approval provenance (JD-128 STEP-06): `status_changed`
//! and `status_changed_by` stamped by the server at creation and on every
//! main-file status change, in the file and in the row; kept by writes that
//! keep the status; refused from clients; rebuilt by `reindex`.

use super::super::*;
use super::{Fixture, actor, fields, fixture, new_doc, read};
use crate::clock::format_timestamp;
use crate::document::front_matter::Fields;
use serde_json::{Value, json};

fn now(fx: &Fixture) -> String {
    format_timestamp(fx.clock.now())
}

fn status(status: &str) -> Fields {
    fields(json!({ "status": status }))
}

/// The row's stamp columns.
fn columns(fx: &Fixture, id: &str) -> (Option<String>, Option<String>) {
    let row = crate::db::get_document(&fx.store.conn, id)
        .unwrap()
        .unwrap();
    (row.status_changed_at, row.status_changed_by)
}

/// The main file's stamp keys.
fn keys(fx: &Fixture, id: &str) -> (Value, Value) {
    let path = fx.store.get(id, None).unwrap().document.path;
    let parsed = read(fx, &path);
    let fields = crate::document::front_matter::parse(&parsed)
        .unwrap()
        .fields;
    (
        fields.get("status_changed").cloned().unwrap_or(Value::Null),
        fields
            .get("status_changed_by")
            .cloned()
            .unwrap_or(Value::Null),
    )
}

fn stamped(fx: &Fixture, id: &str, at: &str, by: &str) {
    assert_eq!(
        columns(fx, id),
        (Some(at.to_owned()), Some(by.to_owned())),
        "columns"
    );
    assert_eq!(keys(fx, id), (json!(at), json!(by)), "keys");
}

#[test]
fn provenance_is_stamped_at_creation_in_the_file_and_the_row() {
    let mut fx = fixture();
    let at = now(&fx);
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    stamped(&fx, &made.id, &at, "laptop");
    assert_eq!(made.front_matter["status_changed"], json!(at));
    // Rendered with the server's keys, before the custom ones.
    let text = read(&fx, &made.path);
    let order: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split(':').next())
        .filter(|key| ["client", "status_changed", "status_changed_by"].contains(key))
        .collect();
    assert_eq!(order, ["client", "status_changed", "status_changed_by"]);
}

#[test]
fn provenance_follows_status_changes_and_stays_otherwise() {
    let mut fx = fixture();
    let created = now(&fx);
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.clock.advance(60);
    // Keeping the status keeps the stamp.
    let kept = fx
        .store
        .change_front_matter(
            &actor(),
            &made.id,
            &fields(json!({"status": "draft", "x_note": "n"})),
            &[],
            Some(made.revision),
        )
        .unwrap();
    let kept = fx
        .store
        .edit(
            &Actor::new("desktop", "codex"),
            &made.id,
            &[Replacement {
                old: "Body".into(),
                new: "Text".into(),
            }],
            Some(kept.revision),
            None,
        )
        .unwrap();
    stamped(&fx, &made.id, &created, "laptop");
    fx.clock.advance(60);
    let changed_at = now(&fx);
    let changed = fx
        .store
        .change_front_matter(
            &Actor::new("desktop", "codex"),
            &made.id,
            &status("review"),
            &[],
            Some(kept.revision),
        )
        .unwrap();
    stamped(&fx, &made.id, &changed_at, "desktop");
    // A restore that changes the status stamps it too.
    fx.clock.advance(60);
    let restored_at = now(&fx);
    fx.store
        .restore_version(&actor(), &made.id, 1, Some(changed.revision), None)
        .unwrap();
    stamped(&fx, &made.id, &restored_at, "laptop");
}

#[test]
fn provenance_is_stamped_by_a_multi_file_restore() {
    let mut fx = fixture();
    let made = fx
        .store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                ..new_doc("Plan")
            },
        )
        .unwrap();
    let changed = fx
        .store
        .change_front_matter(&actor(), &made.id, &status("review"), &[], None)
        .unwrap();
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .restore_version(
            &Actor::new("desktop", "codex"),
            &made.id,
            1,
            Some(changed.revision),
            None,
        )
        .unwrap();
    stamped(&fx, &made.id, &at, "desktop");
}

#[test]
fn clients_cannot_set_or_remove_the_provenance_keys() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    for key in ["status_changed", "status_changed_by"] {
        let set = fx.store.change_front_matter(
            &actor(),
            &made.id,
            &fields(json!({ key: "forged" })),
            &[],
            None,
        );
        let remove =
            fx.store
                .change_front_matter(&actor(), &made.id, &Fields::new(), &[key.into()], None);
        let created = fx.store.create(
            &actor(),
            NewDocument {
                front_matter: fields(json!({ key: "forged" })),
                ..new_doc(&format!("Forged {key}"))
            },
        );
        for result in [set, remove, created] {
            match result {
                Err(Error::Invalid { field, message }) => {
                    assert_eq!(field, "front_matter");
                    assert!(message.contains("owned by the server"), "{message}");
                }
                other => panic!("{key}: expected a refusal, got {other:?}"),
            }
        }
    }
    let view = fx.store.key_list_view(None, "plans", None).unwrap();
    assert!(
        view.reserved.contains(&"status_changed"),
        "{:?}",
        view.reserved
    );
    assert!(view.reserved.contains(&"status_changed_by"));
}

#[test]
fn reindex_rebuilds_the_provenance_columns_from_the_files() {
    let mut fx = fixture();
    let at = now(&fx);
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let problems = fx.store.check().unwrap().problems();
    fx.store
        .conn
        .execute(
            "UPDATE documents SET status_changed_at = NULL, status_changed_by = NULL",
            [],
        )
        .unwrap();
    assert_eq!(columns(&fx, &made.id), (None, None));
    // Empty columns, as migration 14 leaves them, are nothing new to check.
    assert_eq!(fx.store.check().unwrap().problems(), problems);
    fx.store.reindex().unwrap();
    stamped(&fx, &made.id, &at, "laptop");
}
