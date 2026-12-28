//! Store tests of the approvals a key's write states (JD-173 STEP-03): what
//! happens when the record cannot be written, and whose writes state none.
//! What each tool records is tested over MCP, in `tests/mcp/approvals.rs`.

use super::super::*;
use super::{Fixture, actor, fields, fixture, new_doc, read};
use crate::auth::OsRandom;
use crate::document::front_matter::Fields;
use serde_json::json;

const MAIN: &str = "joedocs/plans/Plan/Plan.md";
const NONE: [String; 0] = [];

fn named(name: &str) -> Fields {
    fields(json!({"status": "approved", "approved_by": name}))
}

/// JD-1 "Plan", in review.
fn plan(multifile: bool) -> Fixture {
    let mut fx = fixture();
    let new = NewDocument {
        multifile,
        status: Some("review".into()),
        front_matter: fields(json!({"planner_model": "unknown"})),
        ..new_doc("Plan")
    };
    fx.store.create(&actor(), new).unwrap();
    fx
}

fn records(fx: &Fixture) -> usize {
    db::document_approvals(&fx.store.conn, "JD-1")
        .unwrap()
        .len()
}

#[test]
fn a_write_stands_with_a_warning_when_its_approval_cannot_be_recorded() {
    let mut fx = plan(true);
    // Somebody put a file where the record goes.
    let stray = fx.store.paths.home.join("joedocs/plans/Plan/~approvals");
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("1.md"), "mine").unwrap();
    let key = actor().with_key("k1");
    let done = fx
        .store
        .change_front_matter(&key, "JD-1", &named("Joe"), &[], None);
    let done = done.unwrap();
    assert_eq!(done.revision, 2);
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert!(
        done.warnings[0].starts_with("approved_by was written, but the approval"),
        "{:?}",
        done.warnings
    );
    assert!(read(&fx, MAIN).contains("approved_by: Joe\n"));
    assert_eq!(records(&fx), 0);
    assert_eq!(std::fs::read_to_string(stray.join("1.md")).unwrap(), "mine");

    // With the file gone, the next approval is recorded as the first.
    std::fs::remove_file(stray.join("1.md")).unwrap();
    let done = fx
        .store
        .change_front_matter(&key, "JD-1", &named("Ann"), &[], None);
    assert_eq!(done.unwrap().warnings, NONE);
    assert_eq!(records(&fx), 1);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn only_a_keys_write_states_an_approval() {
    let mut fx = plan(true);
    fx.store
        .create_user("joe", "$argon2id$x", &OsRandom)
        .unwrap();
    // A person editing the keys, and a command run on the server.
    let person = Actor::new("joe", "joedocs-web").with_user(fx.store.user("joe").unwrap().id);
    for (by, name) in [(person, "Joe"), (Actor::new("admin", "joedocs-cli"), "Ann")] {
        let done = fx
            .store
            .change_front_matter(&by, "JD-1", &named(name), &[], None);
        assert_eq!(done.unwrap().warnings, NONE);
    }
    assert_eq!(records(&fx), 0);
}

#[test]
fn a_single_file_document_keeps_no_record_until_it_is_converted() {
    let mut fx = plan(false);
    let key = actor().with_key("k1");
    let done = fx
        .store
        .change_front_matter(&key, "JD-1", &named("Joe"), &[], None);
    assert_eq!(done.unwrap().warnings, NONE);
    assert_eq!(records(&fx), 0);
}
