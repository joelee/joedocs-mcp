//! Store tests of resolving an attention flag with a comment (JD-159
//! REQ-08).

use super::super::*;
use super::{Fixture, actor, fields, fixture, git_for, new_doc, read};
use crate::document::front_matter::{self, Fields};
use serde_json::json;
use std::sync::atomic::Ordering;

const MAIN: &str = "joedocs/plans/Plan/Plan.md";
const FLAG: &str = "Waiting for your approval";

fn person() -> Actor {
    Actor::new("alice", "joedocs-web").with_user("u1")
}

/// JD-1 "Plan", flagged, with other keys and a sub-file: revision 2.
fn flagged() -> Fixture {
    let mut fx = fixture();
    fx.store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                front_matter: fields(json!({
                    "attention": FLAG, "tags": ["web"], "target_version": "0.7.6",
                    "planner_model": "unknown",
                })),
                ..new_doc("Plan")
            },
        )
        .unwrap();
    fx.store
        .create_file(
            &actor(),
            &NewFile {
                document_id: "JD-1".into(),
                file: "notes".into(),
                content: "Notes\n".into(),
                ..NewFile::default()
            },
        )
        .unwrap();
    fx
}

fn resolve(fx: &mut Fixture, text: &str, content: &str) -> Result<ResolvedAttention, Error> {
    let shown = AttentionShown {
        document_id: "JD-1",
        text,
    };
    fx.store.resolve_attention(&person(), &shown, content)
}

fn main_fields(fx: &Fixture) -> (Fields, String) {
    let text = read(fx, MAIN);
    let parsed = front_matter::parse(&text).unwrap();
    (parsed.fields, parsed.body.to_owned())
}

fn set_flag(fx: &mut Fixture, text: &str) {
    fx.store
        .change_front_matter(
            &actor(),
            "JD-1",
            &fields(json!({ "attention": text })),
            &[],
            None,
        )
        .unwrap();
}

/// The flag each listed comment resolved.
fn resolved(fx: &Fixture) -> Vec<Option<String>> {
    fx.store
        .list_comments(&CommentsRequest {
            document_id: "JD-1",
            since: 0,
            start: 1,
            limit: 50,
        })
        .unwrap()
        .comments
        .into_iter()
        .map(|c| c.resolved_attention)
        .collect()
}

/// `resolve` with these refuses, and nothing at all is written.
fn refused(fx: &mut Fixture, text: &str, content: &str) -> Error {
    let state = |fx: &Fixture| {
        (
            git_for(&fx.paths).log().unwrap().len(),
            read(fx, MAIN),
            fx.store.comments_of("JD-1").unwrap(),
        )
    };
    let before = state(fx);
    let error = resolve(fx, text, content).unwrap_err();
    assert_eq!(state(fx), before, "{error}");
    error
}

#[test]
fn resolve_attention_writes_one_comment_and_one_revision() {
    let mut fx = flagged();
    let (before, body) = main_fields(&fx);
    let commits = git_for(&fx.paths).log().unwrap().len();
    let done = resolve(&mut fx, FLAG, "Go on with option 2.").unwrap();
    assert_eq!(done.comment.comment_id, "JD-1-1");
    let cleared = done.cleared.unwrap();
    assert_eq!(cleared.revision, 3);

    let (after, body_after) = main_fields(&fx);
    assert_eq!(body_after, body);
    assert!(!after.contains_key("attention"));
    for (key, value) in &before {
        let moves = [
            "attention",
            "revision",
            "updated",
            "updated_by",
            "updated_by_key",
            "client",
        ];
        if !moves.contains(&key.as_str()) {
            assert_eq!(after.get(key), Some(value), "{key}");
        }
    }
    assert_eq!(after["updated_by"], "alice");
    assert_eq!(fx.store.attention_text("JD-1").unwrap(), None);

    let text = read(&fx, "joedocs/plans/Plan/~comments/1.md");
    let comment = front_matter::parse(&text).unwrap();
    assert_eq!(comment.body, "Go on with option 2.");
    assert_eq!(comment.fields["resolved_attention"], FLAG);
    assert_eq!(comment.fields["created_by_user"], "u1");
    let known: Vec<&str> = COMMENT_KEYS
        .into_iter()
        .filter(|k| comment.fields.contains_key(*k))
        .collect();
    let written: Vec<&str> = comment.fields.keys().map(String::as_str).collect();
    assert_eq!(written, known);

    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 2);
    assert_eq!(log[commits].subject, "Comment JD-1-1 on JD-1");
    assert!(
        log[commits + 1]
            .subject
            .ends_with("Attention resolved in JD-1-1"),
        "{}",
        log[commits + 1].subject
    );
    assert_eq!(resolved(&fx), [Some(FLAG.to_owned())]);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn resolve_attention_refuses_a_flag_that_changed_or_went() {
    let mut fx = flagged();
    let error = refused(&mut fx, "Something else", "Yes.");
    assert!(
        matches!(&error, Error::AttentionChanged { now: Some(now), .. } if now == FLAG),
        "{error}"
    );
    assert!(error.to_string().contains(FLAG), "{error}");
    for empty in ["", " \n"] {
        let error = refused(&mut fx, FLAG, empty);
        assert!(
            matches!(
                error,
                Error::Invalid {
                    field: "content",
                    ..
                }
            ),
            "{error}"
        );
    }
    fx.store
        .change_front_matter(
            &actor(),
            "JD-1",
            &Fields::new(),
            &["attention".to_owned()],
            None,
        )
        .unwrap();
    let error = refused(&mut fx, FLAG, "Yes.");
    assert!(
        matches!(error, Error::AttentionChanged { now: None, .. }),
        "{error}"
    );
    // A blank flag is none (as on the Board).
    set_flag(&mut fx, " ");
    let error = refused(&mut fx, " ", "Yes.");
    assert!(
        matches!(error, Error::AttentionChanged { now: None, .. }),
        "{error}"
    );
}

#[test]
fn resolve_attention_does_not_mind_another_change_to_the_document() {
    let mut fx = flagged();
    fx.store
        .append(&actor(), "JD-1", "More.\n", None, None)
        .unwrap();
    resolve(&mut fx, FLAG, "Yes.").unwrap().cleared.unwrap();
    let (after, body) = main_fields(&fx);
    assert!(!after.contains_key("attention"));
    assert!(body.contains("More."), "{body}");
}

#[test]
fn resolve_attention_checks_everything_before_it_writes() {
    // A file changed by hand: the main one, a sub-file.
    for path in [MAIN, "joedocs/plans/Plan/notes.md"] {
        let mut fx = flagged();
        let text = read(&fx, path);
        fs::write(fx.paths.home.join(path), text + "By hand.\n").unwrap();
        let error = refused(&mut fx, FLAG, "Yes.");
        assert!(matches!(error, Error::Integrity { .. }), "{path}: {error}");
    }
    // A comment too large, and a document that is no longer allowed its
    // size, which its new revision would not be either.
    let mut fx = flagged();
    let long = "x".repeat(usize::try_from(fx.store.settings().max_document_bytes).unwrap());
    let error = refused(&mut fx, FLAG, &long);
    assert!(matches!(error, Error::TooLarge { .. }), "{error}");
    fx.store
        .append(&actor(), "JD-1", &"y".repeat(5000), None, None)
        .unwrap();
    fx.store.settings.max_document_bytes = 4000;
    let error = refused(&mut fx, FLAG, "Yes.");
    assert!(matches!(error, Error::TooLarge { .. }), "{error}");
    // Nobody to name, and an archived document.
    let mut fx = flagged();
    let shown = AttentionShown {
        document_id: "JD-1",
        text: FLAG,
    };
    let error = fx
        .store
        .resolve_attention(&actor(), &shown, "Yes.")
        .unwrap_err();
    assert!(matches!(error, Error::CommentDenied(_)), "{error}");
    fx.store.archive(&actor(), "JD-1", "done").unwrap();
    let error = resolve(&mut fx, FLAG, "Yes.").unwrap_err();
    assert!(matches!(error, Error::Archived(_)), "{error}");
}

#[test]
fn resolve_attention_keeps_the_comment_when_the_second_commit_fails() {
    let mut fx = flagged();
    let before = read(&fx, MAIN);
    fx.commits_left.store(1, Ordering::SeqCst);
    let done = resolve(&mut fx, FLAG, "Yes.").unwrap();
    fx.commits_left.store(usize::MAX, Ordering::SeqCst);
    assert!(done.cleared.is_err());
    assert_eq!(read(&fx, MAIN), before);
    assert_eq!(
        fx.store.attention_text("JD-1").unwrap().as_deref(),
        Some(FLAG)
    );
    assert_eq!(resolved(&fx), [Some(FLAG.to_owned())]);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
    // And it can be resolved again.
    resolve(&mut fx, FLAG, "Again.").unwrap().cleared.unwrap();
    assert_eq!(fx.store.attention_text("JD-1").unwrap(), None);
}

#[test]
fn resolve_attention_marks_the_comment_for_good() {
    let mut fx = flagged();
    fx.store
        .add_comment(
            &person(),
            &NewComment {
                document_id: "JD-1",
                content: "An ordinary one.",
                reply_to: None,
            },
        )
        .unwrap();
    resolve(&mut fx, FLAG, "Yes.").unwrap().cleared.unwrap();
    let marked = [None, Some(FLAG.to_owned())];
    assert_eq!(resolved(&fx), marked);
    fx.store
        .edit_comment(&person(), "JD-1-2", "Yes, please.")
        .unwrap();
    assert_eq!(resolved(&fx), marked);
    let admin = Actor::new("ops", "joedocs-cli");
    fx.store
        .remove_comment(&admin, "JD-1-2", "off topic")
        .unwrap();
    assert_eq!(resolved(&fx), [None, None]);
    fx.store.restore_comment(&admin, "JD-1-2").unwrap();
    assert_eq!(resolved(&fx), marked);
    fx.store.reindex().unwrap();
    assert_eq!(resolved(&fx), marked);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}
