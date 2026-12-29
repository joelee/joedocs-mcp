//! Store tests of what a person does with a request for approval (JD-173
//! STEP-02): approve it, send feedback, and withdraw an approval, each with
//! an authenticator code where one is due.

use super::super::*;
use super::sign_in::{active_user, now_code};
use super::{Fixture, actor, fields, fixture, git_for, new_doc, read};
use crate::db::{ApprovalAction, ApprovalRow};
use crate::document::front_matter::{self, Fields};
use serde_json::json;

const MAIN: &str = "joedocs/plans/Plan/Plan.md";
const AMENDMENT: &str = "amendments/01-more";
const ASKED: &str = "Approve this plan";
const ASKED_AMENDMENT: &str = "Approve amendment 01";

/// The people of these tests, each with an authenticator secret: `alice`
/// is a global admin, `bob` an admin of joedocs only, `wendy` a writer.
struct People {
    alice: Vec<u8>,
    bob: Vec<u8>,
    wendy: Vec<u8>,
}

fn person(fx: &Fixture, name: &str) -> Actor {
    Actor::new(name, "joedocs-web").with_user(fx.store.user(name).unwrap().id)
}

/// JD-1 "Plan" (revision 2) with a sub-file, each asking for an approval.
fn asked() -> (Fixture, People) {
    let mut fx = fixture();
    let alice = active_user(&mut fx, "alice");
    let bob = active_user(&mut fx, "bob");
    let wendy = active_user(&mut fx, "wendy");
    for (name, role) in [("bob", Role::Admin), ("wendy", Role::Writer)] {
        fx.store.set_user_role(name, GlobalRole::Reader).unwrap();
        fx.store
            .set_project_role("alice", "joedocs", name, Some(role))
            .unwrap();
    }
    fx.store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                status: Some("review".into()),
                front_matter: fields(json!({
                    "approval_requested": ASKED, "planner_model": "unknown",
                })),
                ..new_doc("Plan")
            },
        )
        .unwrap();
    let amendment = NewFile {
        document_id: "JD-1".into(),
        file: AMENDMENT.into(),
        content: "More.\n".into(),
        front_matter: fields(json!({
            "approval_requested": ASKED_AMENDMENT, "planner_model": "unknown",
        })),
        ..NewFile::default()
    };
    fx.store.create_file(&actor(), &amendment).unwrap();
    (fx, People { alice, bob, wendy })
}

fn shown(file: Option<&'static str>) -> RequestShown<'static> {
    RequestShown {
        document_id: "JD-1",
        file,
        text: if file.is_none() {
            ASKED
        } else {
            ASKED_AMENDMENT
        },
        revision: if file.is_none() { 1 } else { 2 },
    }
}

fn front(fx: &Fixture, path: &str) -> Fields {
    front_matter::parse(&read(fx, path)).unwrap().fields
}

fn rows(fx: &Fixture) -> Vec<ApprovalRow> {
    db::document_approvals(&fx.store.conn, "JD-1").unwrap()
}

/// Everything a refused action must leave as it was.
fn state(fx: &Fixture) -> (usize, String, String, usize, usize) {
    (
        git_for(&fx.paths).log().unwrap().len(),
        read(fx, MAIN),
        read(fx, "joedocs/plans/Plan/amendments/01-more.md"),
        rows(fx).len(),
        fx.store.comments_of("JD-1").unwrap().len(),
    )
}

/// `what` refuses, and nothing at all is written.
fn refused<T: std::fmt::Debug>(
    fx: &mut Fixture,
    what: impl FnOnce(&mut Fixture) -> Result<T, Error>,
) -> Error {
    let before = state(fx);
    let error = what(fx).unwrap_err();
    assert_eq!(state(fx), before, "{error}");
    error
}

fn unauthorized(error: &Error) -> bool {
    matches!(error, Error::AdminRefused(AdminRefusal::Unauthorized))
}

fn locked(error: &Error) -> bool {
    matches!(error, Error::AdminRefused(AdminRefusal::Locked { .. }))
}

#[test]
fn approving_writes_the_record_then_the_revision_that_takes_the_request_off() {
    let (mut fx, people) = asked();
    let alice = person(&fx, "alice");
    let code = now_code(&fx, &people.alice);
    let before = read(&fx, MAIN);
    let commits = git_for(&fx.paths).log().unwrap().len();
    let done = fx
        .store
        .approve(&alice, &shown(None), "Go ahead.", Some(&code))
        .unwrap();
    assert_eq!(done.approval, "JD-1-A1");
    let cleared = done.cleared.unwrap();
    assert_eq!((cleared.revision, cleared.file), (3, None));

    let [record] = &rows(&fx)[..] else {
        panic!("one record");
    };
    assert_eq!(record.action, ApprovalAction::Approve);
    assert_eq!(record.request.as_deref(), Some(ASKED));
    assert_eq!((record.file.as_deref(), record.revision), (None, Some(1)));
    assert_eq!(
        record.commit_id,
        db::get_revision(&fx.store.conn, "JD-1", 1)
            .unwrap()
            .map(|r| r.commit_id)
    );
    assert_eq!(record.role.as_deref(), Some("admin"));
    assert_eq!(record.verified.as_deref(), Some("code"));
    assert_eq!(record.author, "alice");
    assert_eq!(record.author_user.as_deref(), alice.user_id());
    assert_eq!(record.note, "Go ahead.");

    // Its text is as it was, and so is the status.
    let after = read(&fx, MAIN);
    let body = |text: &str| front_matter::parse(text).unwrap().body.to_owned();
    assert_eq!(body(&after), body(&before));
    let now = front(&fx, MAIN);
    assert_eq!(now["status"], "review");
    assert!(!now.contains_key("approval_requested"));
    let approvals = fx.store.approvals("JD-1").unwrap();
    assert_eq!(approvals[0].text, Some(ApprovedText::Unchanged));

    // The record is written first, and only then the revision.
    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 2);
    let subjects: Vec<&str> = log
        .iter()
        .rev()
        .take(2)
        .map(|c| c.subject.as_str())
        .collect();
    assert!(subjects[0].contains("Approved in JD-1-A1"), "{subjects:?}");
    assert_eq!(subjects[1], "Approve JD-1 revision 1 (JD-1-A1)");

    // The amendment still asks, and is approved on its own.
    fx.clock.advance(30);
    let code = now_code(&fx, &people.alice);
    let done = fx
        .store
        .approve(&alice, &shown(Some(AMENDMENT)), "", Some(&code))
        .unwrap();
    assert_eq!(done.approval, "JD-1-A2");
    let cleared = done.cleared.unwrap();
    assert_eq!(cleared.file.as_deref(), Some(AMENDMENT));
    let file = front(&fx, "joedocs/plans/Plan/amendments/01-more.md");
    assert!(!file.contains_key("approval_requested"));
    let second = &rows(&fx)[1];
    assert_eq!(second.file.as_deref(), Some(AMENDMENT));
    assert_eq!((second.revision, second.note.as_str()), (Some(2), ""));
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn only_what_was_asked_and_shown_is_approved() {
    let (mut fx, people) = asked();
    let alice = person(&fx, "alice");
    let approve = |fx: &mut Fixture, shown: &RequestShown<'_>| {
        let code = now_code(fx, &people.alice);
        fx.store.approve(&alice, shown, "", Some(&code))
    };
    // Another request than the one shown.
    let error = refused(&mut fx, |fx| {
        let shown = RequestShown {
            text: "Sign off this plan",
            ..shown(None)
        };
        approve(fx, &shown)
    });
    assert!(
        matches!(&error, Error::RequestChanged { now: Some(now), revision: 1, .. } if now == ASKED),
        "{error:?}"
    );
    // The file is at a newer revision.
    fx.store
        .append(&actor(), "JD-1", "More.", None, None)
        .unwrap();
    let error = refused(&mut fx, |fx| approve(fx, &shown(None)));
    assert!(
        matches!(&error, Error::RequestChanged { revision: 3, .. }),
        "{error:?}"
    );
    // That is no change of the amendment.
    approve(&mut fx, &shown(Some(AMENDMENT))).unwrap();
    // Nothing is asked of it any more, nor of a file that does not exist.
    fx.clock.advance(30);
    let error = refused(&mut fx, |fx| {
        let shown = RequestShown {
            revision: 4,
            ..shown(Some(AMENDMENT))
        };
        approve(fx, &shown)
    });
    assert!(
        matches!(&error, Error::RequestChanged { now: None, .. }),
        "{error:?}"
    );
    let error = refused(&mut fx, |fx| approve(fx, &shown(Some("nothing"))));
    assert!(matches!(error, Error::FileNotFound { .. }), "{error:?}");
    // An archived document is not approved.
    fx.store.archive(&actor(), "JD-1", "Enough").unwrap();
    let code = now_code(&fx, &people.alice);
    let error = fx
        .store
        .approve(&alice, &shown(None), "", Some(&code))
        .unwrap_err();
    assert!(matches!(error, Error::Archived(_)), "{error:?}");
}

#[test]
fn only_an_admin_of_the_project_who_is_signed_in_approves() {
    let (mut fx, people) = asked();
    let wendy = person(&fx, "wendy");
    let code = now_code(&fx, &people.wendy);
    let error = refused(&mut fx, |fx| {
        fx.store.approve(&wendy, &shown(None), "", Some(&code))
    });
    assert!(
        matches!(&error, Error::RoleRequired(text) if text.contains("joedocs")),
        "{error:?}"
    );
    // An API key and an admin token are nobody's word.
    for nobody in [
        actor().with_key("k1"),
        Actor::new("alice", "joedocs-web"),
        Actor::new("alice", "joedocs-web").with_user("gone"),
    ] {
        let error = refused(&mut fx, |fx| {
            fx.store.approve(&nobody, &shown(None), "", Some("123456"))
        });
        assert!(matches!(error, Error::RoleRequired(_)), "{error:?}");
    }
    let bob = person(&fx, "bob");
    let code = now_code(&fx, &people.bob);
    let done = fx.store.approve(&bob, &shown(None), "", Some(&code));
    assert_eq!(done.unwrap().approval, "JD-1-A1");
    // A disabled user is not signed in, whatever a page still holds.
    fx.store.disable_user("bob").unwrap();
    fx.clock.advance(30);
    let code = now_code(&fx, &people.bob);
    let error = refused(&mut fx, |fx| {
        fx.store
            .approve(&bob, &shown(Some(AMENDMENT)), "", Some(&code))
    });
    assert!(matches!(error, Error::RoleRequired(_)), "{error:?}");
}

#[test]
fn a_code_is_needed_works_once_and_locks_after_five_wrong_ones() {
    let (mut fx, people) = asked();
    let alice = person(&fx, "alice");
    let last_login = fx.store.user("alice").unwrap().last_login_at;
    let main = shown(None);
    // None given: refused, and not counted.
    for code in [None, Some(""), Some("  ")] {
        let error = refused(&mut fx, |fx| fx.store.approve(&alice, &main, "", code));
        assert!(
            matches!(&error, Error::Invalid { field: "code", .. }),
            "{error:?}"
        );
    }
    let count = |fx: &Fixture| db::throttle_rows(&fx.store.conn).unwrap();
    assert_eq!(count(&fx), 0);
    // A refused form does not use a right code up.
    let code = now_code(&fx, &people.alice);
    let changed = RequestShown {
        revision: 9,
        ..main
    };
    refused(&mut fx, |fx| {
        fx.store.approve(&alice, &changed, "", Some(&code))
    });
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..4 {
        let error = refused(&mut fx, |fx| {
            fx.store.approve(&alice, &main, "", Some(wrong))
        });
        assert!(unauthorized(&error), "{error:?}");
    }
    assert_eq!(count(&fx), 1);
    // A right one clears the count, and is not a sign-in.
    fx.store.approve(&alice, &main, "", Some(&code)).unwrap();
    assert_eq!(count(&fx), 0);
    assert_eq!(fx.store.user("alice").unwrap().last_login_at, last_login);
    // It works once.
    let amendment = shown(Some(AMENDMENT));
    for n in 1..=5 {
        let error = refused(&mut fx, |fx| {
            fx.store.approve(&alice, &amendment, "", Some(&code))
        });
        assert!(unauthorized(&error), "{n}: {error:?}");
    }
    // Five in a row lock the user, also for signing in.
    fx.clock.advance(30);
    let code = now_code(&fx, &people.alice);
    let error = refused(&mut fx, |fx| {
        fx.store.approve(&alice, &amendment, "", Some(&code))
    });
    assert!(locked(&error), "{error:?}");
    assert!(fx.store.sign_in_begin("alice").unwrap().locked().is_some());
    fx.clock.advance(900);
    let code = now_code(&fx, &people.alice);
    fx.store
        .approve(&alice, &amendment, "", Some(&code))
        .unwrap();
}

#[test]
fn with_the_setting_off_no_code_is_asked_for_and_the_record_says_so() {
    let (mut fx, _) = asked();
    fx.store.settings.approvals_require_totp = false;
    let alice = person(&fx, "alice");
    fx.store.approve(&alice, &shown(None), "", None).unwrap();
    fx.store
        .withdraw_approval(&alice, "JD-1-A1", "Too early.", None)
        .unwrap();
    for record in rows(&fx) {
        assert_eq!(record.verified.as_deref(), Some("session"));
    }
    // It is on unless the configuration says otherwise.
    assert!(Settings::from_config(&Config::default()).approvals_require_totp);
}

#[test]
fn feedback_is_a_comment_that_names_the_request_and_approves_nothing() {
    let (mut fx, _) = asked();
    let wendy = person(&fx, "wendy");
    let error = refused(&mut fx, |fx| {
        fx.store.send_feedback(&wendy, &shown(None), "  ")
    });
    assert!(
        matches!(
            error,
            Error::Invalid {
                field: "content",
                ..
            }
        ),
        "{error:?}"
    );
    let done = fx
        .store
        .send_feedback(&wendy, &shown(Some(AMENDMENT)), "Split step 2.")
        .unwrap();
    assert_eq!(done.comment.comment_id, "JD-1-1");
    assert_eq!(done.cleared.unwrap().file.as_deref(), Some(AMENDMENT));
    let comment = front(&fx, "joedocs/plans/Plan/~comments/1.md");
    assert_eq!(comment["answered_request"], ASKED_AMENDMENT);
    assert_eq!(comment["answered_file"], AMENDMENT);
    let done = fx
        .store
        .send_feedback(&wendy, &shown(None), "Not yet.")
        .unwrap();
    assert_eq!(done.cleared.unwrap().revision, 4);
    let comment = front(&fx, "joedocs/plans/Plan/~comments/2.md");
    assert_eq!(comment["answered_request"], ASKED);
    let keys: Vec<&str> = comment.keys().map(String::as_str).collect();
    let known: Vec<&str> = COMMENT_KEYS
        .into_iter()
        .filter(|key| comment.contains_key(*key))
        .collect();
    assert_eq!(keys, known);
    assert!(!comment.contains_key("answered_file"));
    assert_eq!(front(&fx, MAIN)["status"], "review");
    assert_eq!(rows(&fx), []);
    // It is answered.
    let error = refused(&mut fx, |fx| {
        fx.store.send_feedback(&wendy, &shown(None), "Again.")
    });
    assert!(
        matches!(error, Error::RequestChanged { now: None, .. }),
        "{error:?}"
    );
    // The comments carry the request, and keep it when edited.
    let listed = fx
        .store
        .list_comments(&CommentsRequest {
            document_id: "JD-1",
            since: 0,
            start: 1,
            limit: 50,
        })
        .unwrap()
        .comments;
    let answered: Vec<_> = listed
        .into_iter()
        .map(|c| (c.answered_request.unwrap(), c.answered_file))
        .collect();
    assert_eq!(
        answered,
        [
            (ASKED_AMENDMENT.to_owned(), Some(AMENDMENT.to_owned())),
            (ASKED.to_owned(), None)
        ]
    );
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn feedback_needs_a_writer_and_the_text_they_were_shown() {
    let (mut fx, _) = asked();
    active_user(&mut fx, "rae");
    fx.store.set_user_role("rae", GlobalRole::Reader).unwrap();
    let rae = person(&fx, "rae");
    let error = refused(&mut fx, |fx| {
        fx.store.send_feedback(&rae, &shown(None), "Hm.")
    });
    assert!(matches!(error, Error::RoleRequired(_)), "{error:?}");
    // The main file is another text now, with the same request.
    let wendy = person(&fx, "wendy");
    fx.store
        .append(&actor(), "JD-1", "More.", None, None)
        .unwrap();
    let error = refused(&mut fx, |fx| {
        fx.store.send_feedback(&wendy, &shown(None), "Not yet.")
    });
    assert!(
        matches!(&error, Error::RequestChanged { now: Some(text), revision: 3, .. } if text == ASKED),
        "{error:?}"
    );
    let now = RequestShown {
        revision: 3,
        ..shown(None)
    };
    // A change to another file does not matter.
    fx.store
        .append_file(&actor(), "JD-1", AMENDMENT, "More.", None, None)
        .unwrap();
    fx.store.send_feedback(&wendy, &now, "Not yet.").unwrap();
}

/// The comment's file says what the sender was on the project (JD-174
/// MED-06), and nothing done to the comment or the index loses it.
#[test]
fn feedback_records_the_role_of_who_sent_it() {
    let (mut fx, _) = asked();
    let (wendy, alice) = (person(&fx, "wendy"), person(&fx, "alice"));
    fx.store
        .send_feedback(&wendy, &shown(None), "Not yet.")
        .unwrap();
    fx.store
        .send_feedback(&alice, &shown(Some(AMENDMENT)), "Split step 2.")
        .unwrap();
    fx.store
        .add_comment(
            &alice,
            &NewComment {
                document_id: "JD-1",
                content: "Just a comment.",
                reply_to: None,
            },
        )
        .unwrap();
    let roles = |fx: &Fixture| -> Vec<Option<String>> {
        let listed = fx.store.list_comments(&CommentsRequest {
            document_id: "JD-1",
            since: 0,
            start: 1,
            limit: 50,
        });
        let listed = listed.unwrap().comments.into_iter();
        listed.map(|c| c.answered_role).collect()
    };
    let sent = [Some("writer".to_owned()), Some("admin".to_owned()), None];
    assert_eq!(roles(&fx), sent);
    // It is what they were then, not what they are.
    fx.store.set_user_role("wendy", GlobalRole::Admin).unwrap();
    fx.store
        .edit_comment(&wendy, "JD-1-1", "Not yet, no.")
        .unwrap();
    let admin = Actor::new("admin", "cli");
    fx.store
        .remove_comment(&admin, "JD-1-2", "Mistake")
        .unwrap();
    assert_eq!(roles(&fx)[1], None);
    fx.store.restore_comment(&admin, "JD-1-2").unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(roles(&fx), sent);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

/// The other way round (JD-174 R2-MED-01): who was an admin may rewrite the
/// feedback as a writer. It keeps the role it was sent with, so what tells
/// a reader is that it was edited.
#[test]
fn feedback_edited_by_a_former_admin_says_that_it_was_edited() {
    let (mut fx, _) = asked();
    let alice = person(&fx, "alice");
    for request in [shown(None), shown(Some(AMENDMENT))] {
        fx.store
            .send_feedback(&alice, &request, "Split step 2.")
            .unwrap();
    }
    // The store keeps one global admin.
    fx.store.set_user_role("wendy", GlobalRole::Admin).unwrap();
    fx.store.set_user_role("alice", GlobalRole::Writer).unwrap();
    fx.store
        .edit_comment(&alice, "JD-1-1", "Drop step 2.")
        .unwrap();
    let request = CommentsRequest {
        document_id: "JD-1",
        since: 0,
        start: 1,
        limit: 50,
    };
    let listed = fx.store.list_comments(&request).unwrap().comments;
    let listed: Vec<_> = listed
        .iter()
        .map(|c| {
            let role = c.answered_role.as_deref();
            (c.content.as_deref(), role, c.row.edited_by.as_deref())
        })
        .collect();
    let admin = Some("admin");
    assert_eq!(
        listed,
        [
            (Some("Drop step 2."), admin, Some("alice")),
            (Some("Split step 2."), admin, None)
        ]
    );
}

/// What a key records of JD-1-A1, as STEP-03 writes it.
fn repeated_by_a_key(fx: &mut Fixture) {
    let first = rows(fx)[0].clone();
    let _lock = begin_write(&fx.store.paths, &fx.store.conn, fx.store.history.as_ref()).unwrap();
    let row = super::super::documents::live_row(&fx.store.conn, &"JD-1".parse().unwrap());
    let record = ApprovalRow {
        follows: Some(1),
        stated_approver: Some("Bob".into()),
        stated_in: Some("approved_by".into()),
        role: None,
        verified: None,
        note: String::new(),
        ..first
    };
    fx.store
        .record_approval_locked(&actor().with_key("k1"), &row.unwrap(), record)
        .unwrap();
}

#[test]
fn an_approval_is_withdrawn_once_by_its_approver_or_an_admin() {
    let (mut fx, people) = asked();
    let (alice, bob, wendy) = (
        person(&fx, "alice"),
        person(&fx, "bob"),
        person(&fx, "wendy"),
    );
    let code = now_code(&fx, &people.bob);
    fx.store
        .approve(&bob, &shown(None), "", Some(&code))
        .unwrap();
    let code = now_code(&fx, &people.alice);
    fx.store
        .approve(&alice, &shown(Some(AMENDMENT)), "", Some(&code))
        .unwrap();
    repeated_by_a_key(&mut fx);
    fx.clock.advance(30);
    let withdraw = |fx: &mut Fixture, who: &Actor, secret: &[u8], id: &str, why: &str| {
        let code = now_code(fx, secret);
        fx.store.withdraw_approval(who, id, why, Some(&code))
    };
    let field = |error: &Error| match error {
        Error::Invalid { field, message } => (*field, message.clone()),
        other => panic!("{other:?}"),
    };
    // A reason is needed, and a code.
    let error = refused(&mut fx, |fx| {
        withdraw(fx, &alice, &people.alice, "JD-1-A1", " ")
    });
    assert_eq!(field(&error).0, "reason");
    let error = refused(&mut fx, |fx| {
        fx.store.withdraw_approval(&alice, "JD-1-A1", "Oops", None)
    });
    assert_eq!(field(&error).0, "code");
    // A writer who did not approve it may not.
    let error = refused(&mut fx, |fx| {
        withdraw(fx, &wendy, &people.wendy, "JD-1-A1", "Oops")
    });
    assert!(matches!(error, Error::RoleRequired(_)), "{error:?}");
    // The one that repeats another names it.
    let error = refused(&mut fx, |fx| {
        withdraw(fx, &alice, &people.alice, "JD-1-A3", "Oops")
    });
    assert!(field(&error).1.contains("withdraw JD-1-A1"), "{error}");
    for (id, not_found) in [("JD-1-A9", true), ("JD-1-3", false)] {
        let error = refused(&mut fx, |fx| {
            withdraw(fx, &alice, &people.alice, id, "Oops")
        });
        assert_eq!(
            matches!(error, Error::ApprovalNotFound(_)),
            not_found,
            "{error:?}"
        );
    }

    // Another admin withdraws bob's, and the record that repeats it ends too.
    let revision = fx.store.get("JD-1", None).unwrap().document.revision;
    let done = withdraw(&mut fx, &alice, &people.alice, "JD-1-A1", " Too early. ").unwrap();
    assert_eq!(done, "JD-1-A4");
    let last = rows(&fx).pop().unwrap();
    assert_eq!(last.action, ApprovalAction::Withdraw);
    assert_eq!(
        (last.withdraws, last.note.as_str()),
        (Some(1), "Too early.")
    );
    assert_eq!(last.verified.as_deref(), Some("code"));
    assert_eq!(
        fx.store.get("JD-1", None).unwrap().document.revision,
        revision
    );
    let ended: Vec<_> = fx
        .store
        .approvals("JD-1")
        .unwrap()
        .into_iter()
        .map(|a| a.withdrawn_by)
        .collect();
    assert_eq!(ended, [Some(4), None, Some(4), None]);
    assert_eq!(fx.store.standing_approvals("JD-1").unwrap(), 1);
    // Once only, and a withdrawal is not withdrawn.
    fx.clock.advance(30);
    for (id, says) in [("JD-1-A1", "JD-1-A4"), ("JD-1-A4", "is a withdrawal")] {
        let error = refused(&mut fx, |fx| {
            withdraw(fx, &alice, &people.alice, id, "Oops")
        });
        assert!(field(&error).1.contains(says), "{error}");
    }
    // The records are as they were written.
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn a_record_whose_revision_fails_stays_and_the_request_is_still_there() {
    let (mut fx, people) = asked();
    let alice = person(&fx, "alice");
    let code = now_code(&fx, &people.alice);
    fx.commits_left
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let done = fx
        .store
        .approve(&alice, &shown(None), "", Some(&code))
        .unwrap();
    assert!(done.cleared.is_err());
    assert_eq!(rows(&fx).len(), 1);
    assert_eq!(front(&fx, MAIN)["approval_requested"], ASKED);
}

#[test]
fn an_approver_whose_role_is_lower_now_still_withdraws_their_own() {
    let (mut fx, people) = asked();
    let alice = person(&fx, "alice");
    let code = now_code(&fx, &people.alice);
    fx.store
        .approve(&alice, &shown(None), "", Some(&code))
        .unwrap();
    fx.clock.advance(30);
    fx.store.set_user_role("bob", GlobalRole::Admin).unwrap();
    fx.store.set_user_role("alice", GlobalRole::Reader).unwrap();
    let code = now_code(&fx, &people.alice);
    let done = fx
        .store
        .withdraw_approval(&alice, "JD-1-A1", "Mine", Some(&code));
    assert_eq!(done.unwrap(), "JD-1-A2");
    assert_eq!(rows(&fx)[1].role.as_deref(), Some("reader"));
}

/// The pages name every request of a document, the main file's first, and
/// who made it: the write that brought its text, not a later one.
#[test]
fn a_documents_requests_say_who_asked() {
    let (mut fx, _) = asked();
    let list = |fx: &Fixture| fx.store.approval_requests("JD-1").unwrap();
    let requested = |file: Option<&str>, text: &str, revision| ApprovalRequested {
        file: file.map(str::to_owned),
        text: text.into(),
        revision,
    };
    let both = [
        requested(None, ASKED, 1),
        requested(Some(AMENDMENT), ASKED_AMENDMENT, 2),
    ];
    assert_eq!(list(&fx), both);
    let by = |fx: &Fixture, request: &ApprovalRequested| {
        let asked = fx.store.who_asked("JD-1", request).unwrap().unwrap();
        (asked.author, asked.revision)
    };
    // A later write that keeps the request is not the one that asked.
    let other = Actor::new("other-key", "codex").with_key("k2");
    let tags = fields(json!({"tags": ["a"]}));
    fx.store
        .change_front_matter(&other, "JD-1", &tags, &[], None)
        .unwrap();
    let main = &list(&fx)[0];
    assert_eq!((main.revision, by(&fx, main)), (3, ("laptop".into(), 1)));
    assert_eq!(by(&fx, &both[1]), ("laptop".into(), 2));
    // Another text is another request.
    let again = fields(json!({"approval_requested": "Approve revision 4"}));
    fx.store
        .change_front_matter(&other, "JD-1", &again, &[], None)
        .unwrap();
    let main = &list(&fx)[0];
    assert_eq!(by(&fx, main), ("other-key".into(), 4));
    // One that is not there has no asker; a blank one is no request.
    let gone = fx.store.who_asked("JD-1", &both[0]).unwrap();
    assert!(gone.is_none(), "{gone:?}");
    let blank = fields(json!({"approval_requested": " "}));
    fx.store
        .change_front_matter(&other, "JD-1", &blank, &[], None)
        .unwrap();
    assert_eq!(list(&fx), both[1..]);
}

/// The withdraw page asks before it shows its form, with the store's words.
#[test]
fn only_a_standing_approval_can_be_withdrawn() {
    let (mut fx, people) = asked();
    let alice = person(&fx, "alice");
    let code = now_code(&fx, &people.alice);
    fx.store
        .approve(&alice, &shown(None), "", Some(&code))
        .unwrap();
    assert_eq!(fx.store.withdrawable("JD-1-A1").unwrap().id, "JD-1-A1");
    fx.clock.advance(30);
    let code = now_code(&fx, &people.alice);
    fx.store
        .withdraw_approval(&alice, "JD-1-A1", "Too soon", Some(&code))
        .unwrap();
    for (id, why) in [
        ("JD-1-A1", "is withdrawn already, by JD-1-A2"),
        ("JD-1-A2", "is a withdrawal"),
    ] {
        let error = fx.store.withdrawable(id).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
    }
    let error = fx.store.withdrawable("JD-1-A3").unwrap_err();
    assert!(matches!(error, Error::ApprovalNotFound(_)), "{error}");
}

/// What somebody does to a file outside the server.
type ByHand = fn(&std::path::Path);

/// JD-174 MED-05: a record that somebody changed, removed or added by hand
/// stops the next one, and the code that came with it still works.
#[test]
fn records_changed_by_hand_stop_every_action_and_use_up_no_code() {
    let folder = "joedocs/plans/Plan/~approvals";
    let by_hand: [(&str, ByHand); 3] = [
        ("1.md", |path| {
            std::fs::write(path, "mine").unwrap();
        }),
        ("1.md", |path| std::fs::remove_file(path).unwrap()),
        ("9.md", |path| std::fs::write(path, "mine").unwrap()),
    ];
    for (name, change) in by_hand {
        let (mut fx, people) = asked();
        let alice = person(&fx, "alice");
        let code = now_code(&fx, &people.alice);
        fx.store
            .approve(&alice, &shown(None), "", Some(&code))
            .unwrap();
        fx.clock.advance(30);
        let code = now_code(&fx, &people.alice);
        let path = fx.paths.home.join(folder).join(name);
        let kept = std::fs::read(&path).ok();
        change(&path);
        let more = shown(Some(AMENDMENT));
        for action in 0..3 {
            let error = refused(&mut fx, |fx| match action {
                0 => fx
                    .store
                    .withdraw_approval(&alice, "JD-1-A1", "Too soon", Some(&code))
                    .map(drop),
                1 => fx.store.approve(&alice, &more, "", Some(&code)).map(drop),
                _ => fx.store.send_feedback(&alice, &more, "No.").map(drop),
            });
            let at = format!("{folder}/{name}");
            assert!(
                matches!(&error, Error::Integrity { path, .. } if *path == at),
                "{name} {action}: {error:?}"
            );
        }
        match kept {
            Some(kept) => std::fs::write(&path, kept).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
        fx.store
            .withdraw_approval(&alice, "JD-1-A1", "Too soon", Some(&code))
            .unwrap();
    }
}

/// A request that comes back with its file was asked by who brought it.
#[test]
fn a_restored_files_request_names_who_restored_it() {
    let (mut fx, _) = asked();
    fx.store
        .archive_file(&actor(), "JD-1", AMENDMENT, None, None)
        .unwrap();
    let other = Actor::new("other-key", "codex").with_key("k2");
    fx.store.restore_file(&other, "JD-1", AMENDMENT, 2).unwrap();
    let requests = fx.store.approval_requests("JD-1").unwrap();
    let asked = fx.store.who_asked("JD-1", &requests[1]).unwrap().unwrap();
    assert_eq!((asked.author.as_str(), asked.revision), ("other-key", 4));
}
