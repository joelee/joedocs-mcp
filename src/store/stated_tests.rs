//! Store tests of the approvals a key's write states (JD-173 STEP-03): what
//! happens when the record cannot be written, and whose writes state none.
//! What each tool records is tested over MCP, in `tests/mcp/approvals.rs`.

use super::super::*;
use super::sign_in::active_user;
use super::{Fixture, actor, fields, fixture, git_for, new_doc, read};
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

const AMENDMENT: &str = "amendments/01-more";

/// JD-1 "Plan" (revision 2) in review, with an amendment, and `alice`, an
/// admin who approves without a code.
fn asking() -> (Fixture, Actor) {
    let mut fx = plan(true);
    fx.store.settings.approvals_require_totp = false;
    active_user(&mut fx, "alice");
    let alice = Actor::new("alice", "joedocs-web").with_user(fx.store.user("alice").unwrap().id);
    let amendment = NewFile {
        document_id: "JD-1".into(),
        file: AMENDMENT.into(),
        content: "More.\n".into(),
        front_matter: fields(json!({"planner_model": "unknown"})),
        ..NewFile::default()
    };
    fx.store.create_file(&actor(), &amendment).unwrap();
    (fx, alice)
}

/// `file` asks `text`, and `alice` approves it.
fn approve(fx: &mut Fixture, alice: &Actor, file: Option<&str>, text: &str) -> String {
    let set = fields(json!({"approval_requested": text}));
    let asked = write(fx, file, &set, None).unwrap();
    let shown = RequestShown {
        document_id: "JD-1",
        file,
        text,
        revision: asked.revision,
    };
    let done = fx.store.approve(alice, &shown, "", None).unwrap();
    done.cleared.unwrap();
    done.approval
}

/// A key sets `set` on `file`, naming `approval`.
fn write(
    fx: &mut Fixture,
    file: Option<&str>,
    set: &Fields,
    approval: Option<&str>,
) -> Result<Changed, Error> {
    let change = FrontMatterChange {
        document_id: "JD-1",
        file,
        set,
        remove: &[],
        expected_revision: None,
        summary: None,
        approval,
    };
    fx.store
        .change_front_matter_as(&actor().with_key("k1"), &change)
}

/// The write is refused, why, and nothing at all is written.
fn refused(fx: &mut Fixture, file: Option<&str>, set: &Fields, approval: &str) -> Error {
    let state = |fx: &Fixture| {
        (
            git_for(&fx.paths).log().unwrap().len(),
            fx.store.get("JD-1", None).unwrap().document,
            fx.store.approvals("JD-1").unwrap(),
        )
    };
    let before = state(fx);
    let error = write(fx, file, set, Some(approval)).unwrap_err();
    assert_eq!(state(fx), before, "{error}");
    error
}

/// [`refused`] for the argument `approval`, for `why`.
fn refused_for(fx: &mut Fixture, file: Option<&str>, set: &Fields, approval: &str, why: &str) {
    match refused(fx, file, set, approval) {
        Error::Invalid { field, message } => {
            assert_eq!((field, message.as_str()), ("approval", why));
        }
        other => panic!("{other:?}"),
    }
}

fn follows(fx: &Fixture) -> Vec<Option<u64>> {
    let records = db::document_approvals(&fx.store.conn, "JD-1").unwrap();
    records.iter().map(|record| record.follows).collect()
}

/// JD-174 MAJ-01: the approval that an agent read can end before it writes.
#[test]
fn a_write_that_names_a_withdrawn_approval_changes_nothing() {
    let (mut fx, alice) = asking();
    for (file, asked, set) in [
        (None, "Approve this plan", named("Joe")),
        (Some(AMENDMENT), "Approve amendment 01", named("Joe")),
        (
            None,
            "Sign off this plan",
            fields(json!({"status": "done", "signed_off_by": "Joe"})),
        ),
    ] {
        let id = approve(&mut fx, &alice, file, asked);
        let withdrawal = fx
            .store
            .withdraw_approval(&alice, &id, "Too early.", None)
            .unwrap();
        let why = format!("{id} was withdrawn, by {withdrawal}");
        refused_for(&mut fx, file, &set, &id, &why);
    }
}

/// JD-174 MED-01: a record follows the approval that the write names.
#[test]
fn a_record_follows_the_approval_that_its_write_names_and_no_other() {
    let (mut fx, alice) = asking();
    let signed = fields(json!({"status": "done", "signed_off_by": "Joe"}));
    let plan = approve(&mut fx, &alice, None, "Approve this plan");
    refused_for(
        &mut fx,
        None,
        &signed,
        &plan,
        "JD-1-A1 answers \"Approve this plan\", so it goes with approved_by, not with \
         signed_off_by",
    );
    // Without a name the write works, and is on its own.
    write(&mut fx, None, &signed, None).unwrap();
    assert_eq!(follows(&fx), [None, None]);
    write(&mut fx, None, &named("Joe"), Some(&plan)).unwrap();
    assert_eq!(follows(&fx), [None, None, Some(1)]);

    let off = approve(&mut fx, &alice, None, "SIGN OFF: this plan");
    assert_eq!(off, "JD-1-A4");
    refused_for(
        &mut fx,
        None,
        &named("Ann"),
        &off,
        "JD-1-A4 answers \"SIGN OFF: this plan\", so it goes with signed_off_by, not with \
         approved_by",
    );
    write(&mut fx, None, &signed, Some(&off)).unwrap();
    assert_eq!(follows(&fx), [None, None, Some(1), None, Some(4)]);

    // "Sign offers" is no sign-off, and a renamed file is still the file.
    let more = approve(&mut fx, &alice, Some(AMENDMENT), "Sign offers off");
    fx.store
        .rename_file(&actor(), "JD-1", AMENDMENT, "amendments/01-b", None)
        .unwrap();
    write(&mut fx, Some("amendments/01-b"), &named("Joe"), Some(&more)).unwrap();
    assert_eq!(follows(&fx)[5..], [None, Some(6)]);
    let mut kept = fx.store.check().unwrap();
    assert_eq!(kept.problems(), 0, "{kept:?}");
    fx.store.reindex().unwrap();
    kept = fx.store.check().unwrap();
    assert_eq!(kept.problems(), 0, "{kept:?}");
    assert_eq!(follows(&fx)[5..], [None, Some(6)]);
}

#[test]
fn an_approval_that_does_not_fit_the_write_is_refused() {
    let (mut fx, alice) = asking();
    let joe = named("Joe");
    let plan = approve(&mut fx, &alice, None, "Approve this plan");
    let more = approve(&mut fx, &alice, Some(AMENDMENT), "Approve amendment 01");
    write(&mut fx, Some(AMENDMENT), &joe, Some(&more)).unwrap();
    fx.store
        .withdraw_approval(&alice, &more, "Too early.", None)
        .unwrap();
    let ann = named("Ann");
    for (file, set, id, why) in [
        (
            None,
            &joe,
            "JD-1-1",
            "\"JD-1-1\" is not an approval ID such as JD-89-A3",
        ),
        (None, &joe, "JD-2-A1", "JD-2-A1 is no approval of JD-1"),
        (None, &joe, "JD-1-A4", "JD-1-A4 is a withdrawal"),
        (
            Some(AMENDMENT),
            &ann,
            "JD-1-A3",
            "JD-1-A3 was recorded by an API key, not given in the web interface",
        ),
        (
            Some(AMENDMENT),
            &ann,
            "JD-1-A1",
            "JD-1-A1 approves the main file, not amendments/01-more",
        ),
        (
            None,
            &fields(json!({"x_mine": 1})),
            "JD-1-A1",
            "the change states no new decision in approved_by or signed_off_by",
        ),
        (
            None,
            &fields(json!({"approved_by": "Joe", "signed_off_by": "Joe"})),
            "JD-1-A1",
            "the change states two decisions: make one change for each",
        ),
    ] {
        refused_for(&mut fx, file, set, id, why);
    }
    match refused(&mut fx, None, &joe, "JD-1-A9") {
        Error::ApprovalNotFound(id) => assert_eq!(id, "JD-1-A9"),
        other => panic!("{other:?}"),
    }
    let again = approve(&mut fx, &alice, Some(AMENDMENT), "Approve amendment 01");
    let why = "JD-1-A5 approves amendments/01-more, not the main file";
    refused_for(&mut fx, None, &joe, &again, why);

    // Recorded once; and a text that changed was not approved.
    write(&mut fx, None, &joe, Some(&plan)).unwrap();
    let why = "JD-1-A1 is recorded already, as JD-1-A6";
    refused_for(&mut fx, None, &ann, &plan, why);
    fx.store
        .append_file(&actor(), "JD-1", AMENDMENT, "Even more.", None, None)
        .unwrap();
    let why = "the text of amendments/01-more changed after JD-1-A5 approved it";
    refused_for(&mut fx, Some(AMENDMENT), &ann, &again, why);
}
