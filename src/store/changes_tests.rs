//! Store tests of what changed since a position (JD-164 STEP-03).

use super::super::*;
use super::{Fixture, actor, fields, fixture, update};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn new_doc(title: &str) -> NewDocument {
    NewDocument {
        multifile: true,
        ..super::new_doc(title)
    }
}

fn at(id: &str, revision: u64, last_comment: u64) -> Position {
    Position {
        document_id: id.into(),
        revision: Some(revision),
        last_comment: Some(last_comment),
        last_approval: Some(0),
        last_answers: Some(0),
    }
}

/// `id` with no position: "where does it stand now?".
fn first(id: &str) -> Followed {
    Followed {
        at: Position {
            document_id: id.into(),
            ..Position::default()
        },
        reviews: Vec::new(),
    }
}

fn from(at: Position) -> Followed {
    Followed {
        at,
        reviews: Vec::new(),
    }
}

/// A check by a caller who may read every project but `secret`.
fn check(fx: &Fixture, documents: &[Followed]) -> Changes {
    check_within(fx, documents, None)
}

/// [`check`], for changes at most `seconds` old.
fn check_within(fx: &Fixture, documents: &[Followed], seconds: Option<u64>) -> Changes {
    let max_age = seconds.map(Duration::from_secs);
    fx.store
        .changes_since(documents, max_age, &|project| project != "secret")
        .unwrap()
}

/// The next check, from where `last` left off.
fn next(fx: &Fixture, last: &Changes) -> Changes {
    let sent: Vec<Followed> = last.documents.iter().map(|d| d.now.clone()).collect();
    check(fx, &sent)
}

fn set(fx: &mut Fixture, id: &str, change: serde_json::Value, remove: &[&str]) -> u64 {
    let remove: Vec<String> = remove.iter().map(|k| (*k).to_owned()).collect();
    fx.store
        .change_front_matter(&actor(), id, &fields(change), &remove, None)
        .unwrap()
        .revision
}

/// A comment by `by`, with an API key: only a key or a user comments.
fn comment(fx: &mut Fixture, by: &Actor, id: &str, reply_to: Option<&str>) -> String {
    fx.store
        .add_comment(
            &by.clone().with_key("k1"),
            &NewComment {
                document_id: id,
                content: "COMMENT-TEXT",
                reply_to,
            },
        )
        .unwrap()
        .comment_id
}

/// JD-1, a plan, at revision 1.
fn plan() -> Fixture {
    let mut fx = fixture();
    fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx
}

fn review(fx: &mut Fixture, title: &str, of: &str) -> String {
    let front_matter = fields(json!({
        "related_plans": [of], "reviewer_model": "unknown",
    }));
    fx.store
        .create(
            &Actor::new("reviewer", "codex"),
            NewDocument {
                doc_type: Some("reviews".into()),
                status: Some("review".into()),
                front_matter,
                ..new_doc(title)
            },
        )
        .unwrap()
        .id
}

#[test]
fn a_check_with_no_position_says_where_a_document_stands() {
    let mut fx = plan();
    comment(&mut fx, &actor(), "JD-1", None);
    review(&mut fx, "Review", "JD-1");
    let answer = check(&fx, &[first("JD-1")]);
    assert_eq!(answer.changes, []);
    let now = Followed {
        at: at("JD-1", 1, 1),
        reviews: vec![at("JD-2", 1, 0)],
    };
    assert_eq!(
        answer.documents,
        [Stands {
            since: now.clone(),
            now,
            standing: Standing::Live,
        }]
    );
    let again = next(&fx, &answer);
    assert_eq!(again, answer, "nothing is reported while nothing changes");
}

#[test]
fn a_new_revision_and_its_files_are_reported_once() {
    let mut fx = plan();
    let start = check(&fx, &[first("JD-1")]);
    fx.store
        .create_file(
            &actor(),
            &NewFile {
                document_id: "JD-1".into(),
                file: "builder/log".into(),
                content: "Log\n".into(),
                ..NewFile::default()
            },
        )
        .unwrap();
    fx.store
        .update(&Actor::new("web", "browser"), update("JD-1", "Again\n", 1))
        .unwrap();
    let reads = fx.reads.load(Ordering::SeqCst);
    let answer = next(&fx, &start);
    assert_eq!(fx.reads.load(Ordering::SeqCst), reads + 1, "one old file");
    let change = &answer.changes[0];
    let now = fx.store.now();
    assert_eq!(answer.changes.len(), 1);
    assert_eq!(
        (change.document_id.as_str(), change.doc_type.as_str()),
        ("JD-1", "plans")
    );
    assert_eq!(
        change.revisions,
        [
            NewRevision {
                revision: 2,
                action: "create_file".into(),
                main_file: false,
                files: vec!["builder/log".into()],
                author: "laptop".into(),
                client: "claude-code".into(),
                at: now.clone(),
            },
            NewRevision {
                revision: 3,
                action: "update".into(),
                main_file: true,
                files: Vec::new(),
                author: "web".into(),
                client: "browser".into(),
                at: now,
            },
        ]
    );
    assert!(!change.new && !change.archived && !change.more_revisions && !change.more_comments);
    assert_eq!((&change.status, change.attention), (&None, None));
    assert_eq!(answer.documents[0].now.at, at("JD-1", 3, 0));
    assert_eq!(next(&fx, &answer).changes, []);
}

#[test]
fn a_change_to_another_file_reads_no_history() {
    let mut fx = plan();
    let start = check(&fx, &[first("JD-1")]);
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
    let reads = fx.reads.load(Ordering::SeqCst);
    assert_eq!(next(&fx, &start).changes.len(), 1);
    assert_eq!(fx.reads.load(Ordering::SeqCst), reads);
}

#[test]
fn new_comments_are_reported_with_what_they_answer() {
    let mut fx = plan();
    comment(&mut fx, &actor(), "JD-1", None);
    let start = check(&fx, &[first("JD-1")]);
    let second = fx.store.now();
    comment(&mut fx, &Actor::new("reviewer", "codex"), "JD-1", None);
    fx.clock.advance(60);
    let third = fx.store.now();
    comment(&mut fx, &actor(), "JD-1", Some("JD-1-2"));
    let removed = comment(&mut fx, &actor(), "JD-1", None);
    fx.store
        .remove_comment(&Actor::new("admin", "cli"), &removed, "spam")
        .unwrap();
    let answer = next(&fx, &start);
    let change = &answer.changes[0];
    assert_eq!(change.at(), Some(third.as_str()), "the newest");
    assert_eq!(change.revisions, []);
    assert_eq!(
        change.comments,
        [
            NewCommentMade {
                number: 2,
                author: "reviewer".into(),
                client: "codex".into(),
                at: second,
                reply_to: None,
                resolved_attention: false,
            },
            NewCommentMade {
                number: 3,
                author: "laptop".into(),
                client: "claude-code".into(),
                at: third.clone(),
                reply_to: Some(2),
                resolved_attention: false,
            },
        ],
        "a comment removed since is not listed"
    );
    assert_eq!(answer.documents[0].now.at, at("JD-1", 1, 4));

    // Only a removed comment is new: nothing to report, but it is passed.
    let removed = comment(&mut fx, &actor(), "JD-1", None);
    fx.store
        .remove_comment(&Actor::new("admin", "cli"), &removed, "spam")
        .unwrap();
    let after = next(&fx, &answer);
    assert_eq!(after.changes, []);
    assert_eq!(after.documents[0].now.at, at("JD-1", 1, 5));
}

#[test]
fn a_status_change_and_the_attention_flag_are_reported() {
    let mut fx = plan();
    let start = check(&fx, &[first("JD-1")]);
    set(
        &mut fx,
        "JD-1",
        json!({"status": "review", "attention": "FLAG-TEXT"}),
        &[],
    );
    let flagged = next(&fx, &start);
    let change = &flagged.changes[0];
    assert_eq!(
        change.status,
        Some(StatusChange {
            from: Some("draft".into()),
            to: "review".into(),
        })
    );
    assert_eq!(change.attention, Some(AttentionChange::Set));

    set(&mut fx, "JD-1", json!({"attention": "FLAG-TEXT 2"}), &[]);
    let changed = next(&fx, &flagged);
    assert_eq!(changed.changes[0].status, None);
    assert_eq!(changed.changes[0].attention, Some(AttentionChange::Changed));

    // A person resolves it with a comment: the comment says so, and the
    // flag is gone.
    let person = Actor::new("alice", "joedocs-web").with_user("u1");
    let shown = AttentionShown {
        document_id: "JD-1",
        text: "FLAG-TEXT 2",
    };
    let resolved = fx
        .store
        .resolve_attention(&person, &shown, "COMMENT-TEXT")
        .unwrap();
    assert!(resolved.cleared.is_ok());
    let removed = next(&fx, &changed);
    let change = &removed.changes[0];
    assert_eq!(change.attention, Some(AttentionChange::Removed));
    assert_eq!(change.comments.len(), 1);
    assert!(change.comments[0].resolved_attention);
    assert_eq!(change.comments[0].author, "alice");

    // Set and removed again between two checks: nothing to say of it.
    set(&mut fx, "JD-1", json!({"attention": "x"}), &[]);
    set(&mut fx, "JD-1", json!({}), &["attention"]);
    let answer = next(&fx, &removed);
    assert_eq!(answer.changes[0].attention, None);
    assert_eq!(answer.changes[0].revisions.len(), 2);
}

#[test]
fn no_answer_holds_text_from_a_document() {
    let mut fx = plan();
    let start = check(&fx, &[first("JD-1")]);
    fx.store
        .change_front_matter_with_summary(
            &actor(),
            "JD-1",
            &fields(json!({"attention": "FLAG-TEXT"})),
            &[],
            None,
            Some("SUMMARY-TEXT"),
        )
        .unwrap();
    fx.store
        .rename(&actor(), "JD-1", "TITLE-TEXT", None)
        .unwrap();
    fx.store
        .update(&actor(), update("JD-1", "BODY-TEXT\n", 3))
        .unwrap();
    comment(&mut fx, &actor(), "JD-1", None);
    review(&mut fx, "REVIEW-TITLE-TEXT", "JD-1");
    let answer = next(&fx, &start);
    assert_eq!(answer.changes.len(), 2);
    let shown = format!("{answer:?}");
    assert!(!shown.contains("-TEXT"), "{shown}");
}

#[test]
fn a_later_review_and_its_rounds_come_with_the_plan() {
    let mut fx = plan();
    fx.store.add_project("other", "OT", None).unwrap();
    let start = check(&fx, &[first("JD-1")]);
    let id = review(&mut fx, "Review", "JD-1");
    // Neither names the plan as a review of this project does.
    fx.store
        .create(
            &actor(),
            NewDocument {
                project: "other".into(),
                doc_type: Some("reviews".into()),
                front_matter: fields(json!({
                    "related_plans": ["JD-1"], "reviewer_model": "unknown",
                })),
                ..new_doc("Elsewhere")
            },
        )
        .unwrap();
    fx.store
        .create(
            &actor(),
            NewDocument {
                front_matter: fields(json!({"related_plans": ["JD-1"]})),
                doc_type: Some("notes".into()),
                ..new_doc("Note")
            },
        )
        .unwrap();
    let answer = next(&fx, &start);
    assert_eq!(answer.changes.len(), 1, "{answer:?}");
    let change = &answer.changes[0];
    assert_eq!((change.document_id.as_str(), change.new), ("JD-2", true));
    assert_eq!(change.doc_type, "reviews");
    assert_eq!(change.review_of.as_deref(), Some("JD-1"));
    assert_eq!(change.revisions.len(), 1);
    assert_eq!(
        change.status,
        Some(StatusChange {
            from: None,
            to: "review".into(),
        })
    );
    assert_eq!(answer.documents[0].now.reviews, [at(&id, 1, 0)]);

    // Round 2, and a comment on the review.
    fx.store
        .update(&actor(), update(&id, "Round 2\n", 1))
        .unwrap();
    comment(&mut fx, &actor(), &id, None);
    let round = next(&fx, &answer);
    assert_eq!(round.changes.len(), 1);
    let change = &round.changes[0];
    assert_eq!((change.document_id.as_str(), change.new), ("JD-2", false));
    assert_eq!((change.revisions.len(), change.comments.len()), (1, 1));

    // The two plans it reviews share one report.
    fx.store.create(&actor(), new_doc("Plan 2")).unwrap();
    set(
        &mut fx,
        &id,
        json!({"related_plans": ["JD-1", "JD-4"]}),
        &[],
    );
    let mut sent = vec![round.documents[0].now.clone(), first("JD-4")];
    sent[1].at = at("JD-4", 1, 0);
    let both = check(&fx, &sent);
    assert_eq!(both.changes.len(), 1, "{both:?}");
    assert!(!both.changes[0].new);
    assert_eq!(both.documents[1].now.reviews, [at(&id, 3, 1)]);

    // Archived: said once, then no longer followed.
    fx.store.archive(&actor(), &id, "done").unwrap();
    let archived = next(&fx, &both);
    assert_eq!(archived.changes.len(), 1);
    assert!(archived.changes[0].archived);
    assert_eq!(archived.documents[0].now.reviews, []);
    assert_eq!(next(&fx, &archived).changes, []);
}

/// `of` at `position`, with `reviews` as its reviews.
fn with_reviews(position: Position, reviews: &[Position]) -> Followed {
    Followed {
        at: position,
        reviews: reviews.to_vec(),
    }
}

/// The IDs, revisions and comment numbers reported.
fn reported(answer: &Changes) -> Vec<(&str, Vec<u64>, Vec<u64>)> {
    let entry = |change: &'_ DocumentChange| {
        let revisions = change.revisions.iter().map(|r| r.revision).collect();
        let comments = change.comments.iter().map(|c| c.number).collect();
        (revisions, comments)
    };
    let changes = answer.changes.iter();
    changes
        .map(|change| {
            let (revisions, comments) = entry(change);
            (change.document_id.as_str(), revisions, comments)
        })
        .collect()
}

/// The answers to `documents` in the order given and in the other one,
/// which report the same; the next check of each is quiet.
fn check_both_ways(fx: &Fixture, documents: &[Followed]) -> Changes {
    let answer = check(fx, documents);
    let mut turned = documents.to_vec();
    turned.reverse();
    let other = check(fx, &turned);
    assert_eq!(reported(&other), reported(&answer), "in the other order");
    for answer in [&answer, &other] {
        assert_eq!(next(fx, answer).changes, [], "{answer:?}");
    }
    answer
}

/// JD-164 AMD02-D-07: a review sent on its own beside its plan counts from
/// the numbers sent with it, else from the plan's.
#[test]
fn an_id_alone_hides_no_change_in_a_review_of_a_plan() {
    let mut fx = plan();
    review(&mut fx, "Review", "JD-1");
    let plan = check(&fx, &[first("JD-1")]).documents.remove(0).now;
    comment(&mut fx, &actor(), "JD-2", None);
    let answer = check_both_ways(&fx, &[plan.clone(), first("JD-2")]);
    assert_eq!(reported(&answer), [("JD-2", vec![], vec![1])]);
    assert_eq!(answer.changes[0].review_of.as_deref(), Some("JD-1"));
    assert!(!answer.changes[0].new);

    fx.store
        .update(&actor(), update("JD-2", "Round 2\n", 1))
        .unwrap();
    let sent = |revision, last_comment| {
        let mut review = first("JD-2");
        (review.at.revision, review.at.last_comment) = (revision, last_comment);
        [plan.clone(), review]
    };
    for (revision, last_comment, expected) in [
        (None, None, Some((vec![2], vec![1]))),
        (Some(2), None, Some((vec![], vec![1]))),
        (None, Some(1), Some((vec![2], vec![]))),
        (Some(2), Some(1), None),
        (Some(1), Some(1), Some((vec![2], vec![]))),
    ] {
        let answer = check_both_ways(&fx, &sent(revision, last_comment));
        let expected = expected.map(|(revisions, comments)| ("JD-2", revisions, comments));
        assert_eq!(
            reported(&answer),
            expected.into_iter().collect::<Vec<_>>(),
            "{revision:?} {last_comment:?}"
        );
    }

    // Nothing says where the caller knows it from: from now on.
    let answer = check_both_ways(&fx, &[first("JD-1"), first("JD-2")]);
    assert_eq!(answer.changes, []);
}

/// JD-164 AMD02-D-07: a review the plan's position does not hold is new,
/// also when its ID is sent.
#[test]
fn an_id_alone_leaves_a_new_review_new() {
    let mut fx = plan();
    let id = review(&mut fx, "Review", "JD-1");
    comment(&mut fx, &actor(), &id, None);
    let plan = from(at("JD-1", 1, 0));
    let alone = check(&fx, std::slice::from_ref(&plan));
    let answer = check_both_ways(&fx, &[plan.clone(), first(&id)]);
    assert_eq!(answer.changes, alone.changes);
    assert!(answer.changes[0].new);
    assert_eq!(reported(&answer), [("JD-2", vec![1], vec![1])]);

    // With a number of its own it is one the caller has seen.
    let mut seen = first(&id);
    seen.at.revision = Some(1);
    let answer = check_both_ways(&fx, &[plan, seen]);
    assert_eq!(reported(&answer), [("JD-2", vec![], vec![1])]);
    assert!(!answer.changes[0].new);
}

/// JD-164 AMD02-D-07: of two plans that hold a review at different
/// positions, the earlier of each number counts.
#[test]
fn a_review_two_plans_share_counts_from_the_earlier_position() {
    let mut fx = plan();
    let id = review(&mut fx, "Review", "JD-1");
    fx.store.create(&actor(), new_doc("Plan 2")).unwrap();
    let both = json!({"related_plans": ["JD-1", "JD-3"]});
    set(&mut fx, &id, both, &[]);
    set(&mut fx, &id, json!({"x_n": 1}), &[]);
    comment(&mut fx, &actor(), &id, None);
    comment(&mut fx, &actor(), &id, None);
    let plans = [
        with_reviews(at("JD-1", 1, 0), &[at(&id, 1, 2)]),
        with_reviews(at("JD-3", 1, 0), &[at(&id, 2, 1)]),
    ];
    let expected = [("JD-2", vec![2, 3], vec![2])];
    assert_eq!(reported(&check_both_ways(&fx, &plans)), expected);
    let [one, two] = plans.clone();
    let answer = check_both_ways(&fx, &[one, first(&id), two]);
    assert_eq!(reported(&answer), expected);

    // Known through one plan, it is not new to the other.
    let [one, _] = plans;
    let answer = check_both_ways(&fx, &[one, from(at("JD-3", 1, 0))]);
    assert_eq!(reported(&answer), [("JD-2", vec![2, 3], vec![])]);
    assert!(!answer.changes[0].new);
}

/// JD-164 AMD02-D-08, and a document sent twice.
#[test]
fn a_number_too_high_is_found_wherever_it_is_sent() {
    let mut fx = plan();
    let id = review(&mut fx, "Review", "JD-1");
    let start = |reviews: &[Position]| with_reviews(at("JD-1", 1, 0), reviews);
    for ahead in [at(&id, 2, 0), at(&id, 1, 1)] {
        for own in [first(&id), from(at(&id, 1, 0)), from(ahead.clone())] {
            let plan = start(std::slice::from_ref(&ahead));
            let answer = check_both_ways(&fx, &[plan, own]);
            assert_eq!(answer.ahead, ["JD-2"], "named once");
        }
        let answer = check(&fx, &[start(&[at(&id, 1, 0)]), from(ahead)]);
        assert_eq!(answer.ahead, ["JD-2"]);
    }

    set(&mut fx, "JD-1", json!({"x_n": 1}), &[]);
    let twice = [start(&[at(&id, 1, 0)]), first("JD-1")];
    let answer = check_both_ways(&fx, &twice);
    assert_eq!(reported(&answer), [("JD-1", vec![2], vec![])]);
    assert_eq!(answer.documents.len(), 2);
}

#[test]
fn an_archived_or_unreadable_document_is_marked() {
    let mut fx = plan();
    fx.store.add_project("secret", "SE", None).unwrap();
    fx.store
        .create(
            &actor(),
            NewDocument {
                project: "secret".into(),
                ..new_doc("Secret")
            },
        )
        .unwrap();
    let start = check(&fx, &[first("JD-1")]);
    set(&mut fx, "JD-1", json!({"status": "review"}), &[]);
    fx.store.archive(&actor(), "JD-1", "REASON-TEXT").unwrap();
    let answer = next(&fx, &start);
    let change = &answer.changes[0];
    assert!(change.archived);
    let actions: Vec<_> = change.revisions.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(actions, ["front_matter", "archive"]);
    assert_eq!(answer.documents[0].standing, Standing::Archived);
    assert_eq!(answer.documents[0].now.at, at("JD-1", 3, 0));
    let again = next(&fx, &answer);
    assert_eq!(again.changes, []);
    assert_eq!(again.documents[0].standing, Standing::Archived);

    // Back in the vault: compared with the revision before the archive.
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    let back = next(&fx, &again);
    assert!(!back.changes[0].archived);
    assert_eq!(back.changes[0].status, None);
    assert_eq!(back.documents[0].standing, Standing::Live);

    // A project the caller may not read, and a document that is not there.
    let sent = [from(at("SE-1", 9, 9)), from(at("JD-9", 9, 9))];
    let hidden = check(&fx, &sent);
    assert_eq!((&hidden.changes, &hidden.ahead), (&vec![], &vec![]));
    for (stands, id) in hidden.documents.iter().zip(["SE-1", "JD-9"]) {
        assert_eq!(stands.standing, Standing::Unavailable);
        assert_eq!(stands.now, first(id));
    }
    // Nor through a review it claims to know.
    let mut claims = from(at("JD-1", 4, 0));
    claims.reviews = vec![at("SE-1", 99, 0), at("JD-9", 99, 0)];
    let answer = check(&fx, &[claims]);
    assert_eq!((answer.changes, answer.ahead), (vec![], vec![]));
    assert_eq!(answer.documents[0].now.reviews, []);
}

#[test]
fn a_position_ahead_of_the_document_is_named_and_counts_as_none() {
    let mut fx = plan();
    comment(&mut fx, &actor(), "JD-1", None);
    let ahead = check(&fx, &[from(at("JD-1", 2, 0))]);
    assert_eq!(ahead.ahead, ["JD-1"]);
    assert_eq!(ahead.changes, []);
    assert_eq!(ahead.documents[0].now.at, at("JD-1", 1, 1));
    assert_eq!(check(&fx, &[from(at("JD-1", 1, 2))]).ahead, ["JD-1"]);
    let malformed = fx.store.changes_since(&[first("plan")], None, &|_| true);
    assert!(matches!(malformed, Err(Error::Invalid { .. })));
}

#[test]
fn more_than_the_most_listed_are_cut_to_the_newest() {
    let mut fx = plan();
    for n in 0..=MAX_LISTED_CHANGES as u64 {
        set(&mut fx, "JD-1", json!({"x_n": n}), &[]);
        comment(&mut fx, &actor(), "JD-1", None);
    }
    let answer = check(&fx, &[from(at("JD-1", 1, 0))]);
    let change = &answer.changes[0];
    assert!(change.more_revisions && change.more_comments);
    let revisions: Vec<_> = change.revisions.iter().map(|r| r.revision).collect();
    let numbers: Vec<_> = change.comments.iter().map(|c| c.number).collect();
    let most = MAX_LISTED_CHANGES as u64;
    assert_eq!(revisions, (3..=most + 2).collect::<Vec<_>>());
    assert_eq!(numbers, (2..=most + 1).collect::<Vec<_>>());
    let exact = check(&fx, &[from(at("JD-1", 2, 1))]);
    assert!(!exact.changes[0].more_revisions && !exact.changes[0].more_comments);
    assert_eq!(exact.changes[0].revisions.len(), MAX_LISTED_CHANGES);

    // The newest reviews, oldest first.
    for n in 0..=MAX_FOLLOWED_REVIEWS {
        review(&mut fx, &format!("Review {n}"), "JD-1");
    }
    let reviews = check(&fx, &[first("JD-1")]).documents.remove(0).now.reviews;
    assert_eq!(reviews.len(), MAX_FOLLOWED_REVIEWS);
    assert_eq!(reviews[0].document_id, "JD-3");
}

/// JD-164 STEP-05: an age limit passes over what is older, in the document
/// and in its reviews, and says where the check then counted from.
#[test]
fn an_age_limit_passes_over_older_changes() {
    let mut fx = plan();
    review(&mut fx, "Review", "JD-1");
    let start = check(&fx, &[first("JD-1")]);
    let sent = [start.documents[0].now.clone()];
    set(&mut fx, "JD-1", json!({"tags": ["old"]}), &[]);
    comment(&mut fx, &actor(), "JD-1", None);
    comment(&mut fx, &actor(), "JD-2", None);
    fx.clock.advance(600);
    set(&mut fx, "JD-1", json!({"tags": ["new"]}), &[]);
    comment(&mut fx, &actor(), "JD-1", None);

    let answer = check_within(&fx, &sent, Some(300));
    assert!(answer.passed_over);
    let [change] = &answer.changes[..] else {
        panic!("{:?}", answer.changes);
    };
    assert_eq!(change.document_id, "JD-1");
    let revisions: Vec<u64> = change.revisions.iter().map(|r| r.revision).collect();
    let comments: Vec<u64> = change.comments.iter().map(|c| c.number).collect();
    assert_eq!((revisions, comments), (vec![3], vec![2]));
    let since = Followed {
        at: at("JD-1", 2, 1),
        reviews: vec![at("JD-2", 1, 1)],
    };
    assert_eq!(answer.documents[0].since, since);
    let again = check(&fx, &[since]);
    assert_eq!(again.changes, answer.changes, "it counts from there");

    // One that reaches back far enough, or further than time does, is as
    // none.
    let all = check(&fx, &sent);
    assert_eq!(all.changes.len(), 2);
    assert_eq!(all.documents[0].since, sent[0]);
    for seconds in [3600, u64::MAX / 1000] {
        assert_eq!(check_within(&fx, &sent, Some(seconds)), all);
    }
    // With no position there is nothing to pass over.
    assert!(!check_within(&fx, &[first("JD-1")], Some(300)).passed_over);
}

/// A document the caller may not read is not given away by the age of what
/// is in it, nor by a position ahead of it.
#[test]
fn an_age_limit_says_nothing_of_a_hidden_review() {
    let mut fx = plan();
    fx.store.add_project("secret", "SE", None).unwrap();
    fx.store
        .create(
            &actor(),
            NewDocument {
                project: "secret".into(),
                ..new_doc("Hidden")
            },
        )
        .unwrap();
    fx.clock.advance(600);
    for hidden in [at("SE-1", 0, 0), at("SE-1", 9, 9), at("SE-9", 0, 0)] {
        let sent = Followed {
            at: at("JD-1", 1, 0),
            reviews: vec![hidden],
        };
        let answer = check_within(&fx, &[sent], Some(300));
        assert_eq!((answer.passed_over, answer.ahead), (false, vec![]));
        assert_eq!(answer.documents[0].since, from(at("JD-1", 1, 0)));
    }
}

/// An approval of the main file of `id` that `by`, an API key, states.
fn approval(fx: &mut Fixture, id: &str, by: &str) {
    let named = fields(json!({"approved_by": by}));
    let key = actor().with_key("k1");
    let done = fx.store.change_front_matter(&key, id, &named, &[], None);
    assert_eq!(done.unwrap().warnings, [] as [String; 0]);
}

/// The numbers of the approvals reported for each document.
fn approvals(answer: &Changes) -> Vec<(&str, Vec<u64>)> {
    let numbers = |change: &DocumentChange| change.approvals.iter().map(|a| a.number).collect();
    let changes = answer.changes.iter();
    changes
        .map(|change| (change.document_id.as_str(), numbers(change)))
        .collect()
}

/// JD-173 REQ-07: approvals count from their own number, as comments do,
/// in a document and in a review of it.
#[test]
fn approvals_count_from_their_own_number() {
    let mut fx = plan();
    review(&mut fx, "Review", "JD-1");
    let start = check(&fx, &[first("JD-1")]);
    approval(&mut fx, "JD-1", "Ann");
    approval(&mut fx, "JD-1", "Bo");
    approval(&mut fx, "JD-2", "Ann");
    let answer = next(&fx, &start);
    assert_eq!(
        approvals(&answer),
        [("JD-1", vec![1, 2]), ("JD-2", vec![1])]
    );
    assert_eq!(next(&fx, &answer).changes, []);

    // The number alone, with every revision known.
    let known = |last_approval| Position {
        last_approval,
        ..at("JD-1", 3, 0)
    };
    for (last_approval, expected) in [
        (Some(0), vec![("JD-1", vec![1, 2])]),
        (Some(1), vec![("JD-1", vec![2])]),
        (Some(2), vec![]),
        (None, vec![]),
    ] {
        let answer = check(&fx, &[from(known(last_approval))]);
        let of_plan: Vec<_> = approvals(&answer)
            .into_iter()
            .filter(|(id, _)| *id == "JD-1")
            .collect();
        assert_eq!(of_plan, expected, "{last_approval:?}");
        // The review is new to one who knows the plan without it.
        assert!(answer.changes.iter().any(|c| c.new), "{answer:?}");
    }
    // Only the approval number says that the caller knows the plan.
    let only = Position {
        last_approval: Some(1),
        ..first("JD-1").at
    };
    let answer = check(&fx, &[from(only)]);
    assert_eq!(approvals(&answer), [("JD-1", vec![2]), ("JD-2", vec![1])]);
    assert_eq!(answer.changes[0].revisions, []);

    // One that is too high places the document ahead.
    let answer = check(&fx, &[from(known(Some(3)))]);
    assert_eq!(answer.ahead, ["JD-1"]);
}

#[test]
fn approvals_are_cut_and_aged_as_comments_are() {
    let mut fx = plan();
    for n in 0..=MAX_LISTED_CHANGES {
        approval(&mut fx, "JD-1", &format!("Person {n}"));
    }
    let most = MAX_LISTED_CHANGES as u64;
    let answer = check(&fx, &[from(at("JD-1", 1, 0))]);
    assert!(answer.changes[0].more_approvals);
    assert_eq!(
        approvals(&answer),
        [("JD-1", (2..=most + 1).collect::<Vec<_>>())]
    );
    let sent = answer.documents[0].now.clone();
    fx.clock.advance(600);
    approval(&mut fx, "JD-1", "The last");
    let position = from(at("JD-1", 1, 0));
    let answer = check_within(&fx, &[position], Some(300));
    assert!(answer.passed_over);
    assert_eq!(approvals(&answer), [("JD-1", vec![most + 2])]);
    assert!(!answer.changes[0].more_approvals);
    assert_eq!(answer.documents[0].since, sent);
    let newest = crate::clock::format_timestamp(fx.clock.now());
    assert_eq!(answer.changes[0].at(), Some(newest.as_str()));

    // One already known stays known, however little the limit passes over.
    let known = answer.documents[0].now.clone();
    let again = check_within(&fx, &[known], Some(300));
    assert_eq!((again.changes, again.passed_over), (vec![], false));
}
