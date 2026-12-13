//! Store tests of the status workflow (JD-128 STEP-05): transitions,
//! starting statuses and reasons, on every write that sets a main file's
//! status, and nothing checked while the workflow is off.

use super::super::*;
use super::{Fixture, actor, fields, fixture, git_for, new_doc, update};
use crate::document::front_matter::Fields;
use serde_json::json;

/// `fx` with its store opened again with the workflow on or off.
fn workflow(fx: &mut Fixture, enabled: bool) {
    let mut config = Config::default();
    config.status_workflow.enabled = enabled;
    fx.store = Store::open(
        fx.paths.clone(),
        Settings::from_config(&config),
        Box::new(git_for(&fx.paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
}

fn on() -> Fixture {
    let mut fx = fixture();
    workflow(&mut fx, true);
    fx
}

fn commits(fx: &Fixture) -> usize {
    git_for(&fx.paths).log().unwrap().len()
}

fn refused(result: Result<Changed, Error>) -> (&'static str, String) {
    match result {
        Err(Error::Invalid { field, message }) => (field, message),
        other => panic!("expected an invalid argument, got {other:?}"),
    }
}

fn status(status: &str) -> Fields {
    fields(json!({ "status": status }))
}

/// A plan, single-file unless `multifile`, moved to `to` through the
/// allowed path from draft; returns its ID and revision.
fn plan_at(fx: &mut Fixture, title: &str, multifile: bool, to: &[&str]) -> (String, u64) {
    let made = fx
        .store
        .create(
            &actor(),
            NewDocument {
                multifile,
                ..new_doc(title)
            },
        )
        .unwrap();
    let mut revision = made.revision;
    for next in to {
        revision = fx
            .store
            .change_front_matter_with_summary(
                &actor(),
                &made.id,
                &status(next),
                &[],
                Some(revision),
                Some("move on"),
            )
            .unwrap()
            .revision;
    }
    (made.id, revision)
}

#[test]
fn an_allowed_change_with_a_reason_is_written_with_that_reason() {
    let mut fx = on();
    let (id, revision) = plan_at(&mut fx, "Plan", false, &[]);
    let changed = fx
        .store
        .change_front_matter_with_summary(
            &actor(),
            &id,
            &status("review"),
            &[],
            Some(revision),
            Some("Ready for review"),
        )
        .unwrap();
    assert_eq!(changed.front_matter["status"], json!("review"));
    let history = fx.store.history(&id, 1, 1).unwrap();
    assert!(
        history.revisions[0].summary.ends_with(": Ready for review"),
        "{}",
        history.revisions[0].summary
    );
}

#[test]
fn a_disallowed_change_is_refused_naming_the_allowed_statuses_and_writes_nothing() {
    let mut fx = on();
    let (id, revision) = plan_at(&mut fx, "Plan", false, &[]);
    let before = commits(&fx);
    let (field, message) = refused(fx.store.change_front_matter_with_summary(
        &actor(),
        &id,
        &status("done"),
        &[],
        Some(revision),
        Some("Skip ahead"),
    ));
    assert_eq!(field, "status");
    assert!(message.contains("draft"), "{message}");
    assert!(
        message.contains("review, approved, rejected, parked"),
        "{message}"
    );
    assert_eq!(commits(&fx), before);
    assert_eq!(fx.store.get(&id, None).unwrap().document.revision, revision);
    // update_document takes the same check.
    let (field, _) = refused(fx.store.update(
        &actor(),
        Update {
            front_matter: status("done"),
            summary: Some("Skip ahead".into()),
            ..update(&id, "New body\n", revision)
        },
    ));
    assert_eq!(field, "status");
    assert_eq!(commits(&fx), before);
}

#[test]
fn a_status_change_needs_a_reason_and_an_unchanged_status_does_not() {
    let mut fx = on();
    let (id, revision) = plan_at(&mut fx, "Plan", false, &[]);
    for reason in [None, Some("   ")] {
        let (field, message) = refused(fx.store.change_front_matter_with_summary(
            &actor(),
            &id,
            &status("review"),
            &[],
            Some(revision),
            reason,
        ));
        assert_eq!(field, "summary");
        assert!(message.contains("reason"), "{message}");
    }
    let (field, _) = refused(fx.store.update(
        &actor(),
        Update {
            front_matter: status("review"),
            ..update(&id, "New body\n", revision)
        },
    ));
    assert_eq!(field, "summary");
    // The same status, or a write that leaves it alone, needs none.
    let kept = fx
        .store
        .change_front_matter(
            &actor(),
            &id,
            &fields(json!({ "status": "draft", "x_note": "kept" })),
            &[],
            Some(revision),
        )
        .unwrap();
    fx.store
        .update(&actor(), update(&id, "Another body\n", kept.revision))
        .unwrap();
}

#[test]
fn a_types_table_decides_for_its_type() {
    let mut fx = on();
    let (plan, revision) = plan_at(&mut fx, "Plan", false, &["review", "done"]);
    let (field, _) = refused(fx.store.change_front_matter_with_summary(
        &actor(),
        &plan,
        &status("draft"),
        &[],
        Some(revision),
        Some("Reopen"),
    ));
    assert_eq!(field, "status");
    let issue = fx
        .store
        .create(
            &actor(),
            NewDocument {
                doc_type: Some("issues".into()),
                front_matter: fields(json!({"kind": "bug", "severity": "low",
                    "repository": "o/r", "found_in": "0.7.0", "reported_by": "user"})),
                ..new_doc("Issue")
            },
        )
        .unwrap();
    let done = fx
        .store
        .change_front_matter_with_summary(
            &actor(),
            &issue.id,
            &status("done"),
            &[],
            Some(issue.revision),
            Some("Fixed"),
        )
        .unwrap();
    fx.store
        .change_front_matter_with_summary(
            &actor(),
            &issue.id,
            &status("draft"),
            &[],
            Some(done.revision),
            Some("It came back"),
        )
        .unwrap();
}

#[test]
fn restoring_a_revision_with_another_status_is_checked() {
    for multifile in [false, true] {
        let mut fx = on();
        // r1 draft, r2 review, r3 approved, r4 in-progress.
        let (id, revision) = plan_at(
            &mut fx,
            "Plan",
            multifile,
            &["review", "approved", "in-progress"],
        );
        let before = commits(&fx);
        // in-progress -> draft is not allowed.
        let (field, message) = refused(fx.store.restore_version(
            &actor(),
            &id,
            1,
            Some(revision),
            Some("Back to the start"),
        ));
        assert_eq!(field, "status", "multifile {multifile}");
        assert!(message.contains("in-progress"), "{message}");
        assert_eq!(commits(&fx), before);
        // in-progress -> review is, with a reason.
        let (field, _) = refused(
            fx.store
                .restore_version(&actor(), &id, 2, Some(revision), None),
        );
        assert_eq!(field, "summary", "multifile {multifile}");
        let restored = fx
            .store
            .restore_version(&actor(), &id, 2, Some(revision), Some("Review again"))
            .unwrap();
        assert_eq!(restored.front_matter["status"], json!("review"));
    }
}

#[test]
fn a_new_document_must_start_in_an_initial_status() {
    let mut fx = on();
    let before = commits(&fx);
    let (field, message) = refused(fx.store.create(
        &actor(),
        NewDocument {
            status: Some("approved".into()),
            ..new_doc("Plan")
        },
    ));
    assert_eq!(field, "status");
    assert!(message.contains("draft"), "{message}");
    assert_eq!(commits(&fx), before);
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    // Reviews start as review or done.
    for (start, ok) in [("review", true), ("done", true), ("draft", false)] {
        let made = fx.store.create(
            &actor(),
            NewDocument {
                doc_type: Some("reviews".into()),
                status: Some(start.into()),
                ..new_doc(&format!("Review {start}"))
            },
        );
        assert_eq!(made.is_ok(), ok, "{start}: {made:?}");
    }
}

#[test]
fn a_sub_files_status_is_not_checked() {
    let mut fx = on();
    let (id, revision) = plan_at(&mut fx, "Plan", true, &[]);
    let file = fx
        .store
        .create_file(
            &actor(),
            &NewFile {
                document_id: id.clone(),
                file: "amendments/01-fixes".into(),
                content: "Fixes\n".into(),
                front_matter: status("draft"),
                expected_revision: Some(revision),
                summary: None,
            },
        )
        .unwrap();
    fx.store
        .change_file_front_matter(
            &actor(),
            &id,
            "amendments/01-fixes",
            &status("done"),
            &[],
            Some(file.revision),
        )
        .unwrap();
}

#[test]
fn with_the_workflow_off_nothing_is_checked() {
    let mut fx = fixture();
    let made = fx
        .store
        .create(
            &actor(),
            NewDocument {
                status: Some("done".into()),
                ..new_doc("Plan")
            },
        )
        .unwrap();
    let changed = fx
        .store
        .change_front_matter(
            &actor(),
            &made.id,
            &status("draft"),
            &[],
            Some(made.revision),
        )
        .unwrap();
    let restored = fx
        .store
        .restore_version(&actor(), &made.id, 1, Some(changed.revision), None)
        .unwrap();
    assert_eq!(restored.front_matter["status"], json!("done"));
}
