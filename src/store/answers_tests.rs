//! Store tests of the answers to a document's questions (JD-179 STEP-05):
//! where a set stands and which moves it allows, what a form shows after a
//! question changed, what waits, what a person has not sent yet, and that
//! all of it but that comes back from the vault.

use super::super::*;
use super::sign_in::active_user;
use super::{FixedClock, Fixture, actor, fields, fixture, git_for, new_doc, read, replacement};
use crate::db::AnswerSet;
use crate::document::front_matter;
use serde_json::json;

const COLOUR: &str = "Which colour? <!-- ua:D-01 select:Red,Green,Blue default:Blue -->";
const PLACE: &str = "Where should the count be shown? <!-- ua:D-02 required -->";
const DAYS: &str = "How many days are kept? <!-- ua:D-03 type:number default:30 -->";
const BUILD: &str = "Build it now? <!-- ua:D-04 yesno -->";
const COMMENTS: &str = "joedocs/plans/Plan/~comments";

fn person(fx: &Fixture, name: &str) -> Actor {
    Actor::new(name, "joedocs-web").with_user(user(fx, name))
}

fn user(fx: &Fixture, name: &str) -> String {
    fx.store.user(name).unwrap().id
}

/// An agent, by the key `k1`.
fn agent() -> Actor {
    actor().with_key("k1")
}

fn body() -> String {
    format!("{COLOUR}\n\n{PLACE}\n\n{DAYS}\n\n{BUILD}\n")
}

/// JD-1 "Plan" (revision 2) with four questions, and its file `item` with
/// one. `alice` is a global admin, `wendy` a writer on joedocs, `carl` may
/// comment there and `rita` only read.
fn asking() -> Fixture {
    let mut fx = fixture();
    active_user(&mut fx, "alice");
    for (name, role) in [
        ("wendy", Role::Writer),
        ("carl", Role::CommentOnly),
        ("rita", Role::Reader),
    ] {
        active_user(&mut fx, name);
        fx.store.set_user_role(name, GlobalRole::Reader).unwrap();
        fx.store
            .set_project_role("alice", "joedocs", name, Some(role))
            .unwrap();
    }
    create(&mut fx, "Plan", &body());
    add_file(
        &mut fx,
        "JD-1",
        "item",
        "Ship it? <!-- ua:S-1 yesno required -->\n",
    );
    fx
}

fn create(fx: &mut Fixture, title: &str, content: &str) {
    let new = NewDocument {
        multifile: true,
        content: content.into(),
        front_matter: fields(json!({"planner_model": "unknown"})),
        ..new_doc(title)
    };
    fx.store.create(&actor(), new).unwrap();
}

fn add_file(fx: &mut Fixture, id: &str, file: &str, content: &str) {
    let new = NewFile {
        document_id: id.into(),
        file: file.into(),
        content: content.into(),
        ..NewFile::default()
    };
    fx.store.create_file(&actor(), &new).unwrap();
}

/// JD-1's page at its latest revision.
fn page<'a>(fx: &Fixture, file: Option<&'a str>) -> AnswerPage<'a> {
    AnswerPage {
        document_id: "JD-1",
        file,
        revision: fx.store.document_info("JD-1").unwrap().revision,
    }
}

fn form_of(fx: &Fixture, who: &str, file: Option<&str>) -> AnswerForm {
    let page = page(fx, file);
    fx.store.answer_form(&user(fx, who), &page).unwrap()
}

fn form(fx: &Fixture, who: &str) -> AnswerForm {
    form_of(fx, who, None)
}

fn change(id: &str, answer: Option<&str>, comment: &str) -> AnswerChange {
    AnswerChange {
        question: id.into(),
        answer: answer.map(str::to_owned),
        comment: comment.into(),
        // Later than now is now.
        at: i64::MAX,
        links: None,
    }
}

/// Saves answers of `who` to `page`, over their newest set. Without links
/// of their own, those of the form as it is now go along, as a page that was
/// just opened sends them.
fn save_on(
    fx: &mut Fixture,
    who: &str,
    page: AnswerPage<'_>,
    changes: &[AnswerChange],
) -> Result<AnswerForm, Error> {
    let mut changes = changes.to_vec();
    if let Ok(now) = fx.store.answer_form(&user(fx, who), &page) {
        for change in &mut changes {
            let asked = now.questions.iter();
            let asked = asked.filter(|q| q.question.id == change.question);
            let links = asked.map(|q| q.links.clone()).next();
            change.links = change.links.take().or(links);
        }
    }
    let request = SaveAnswers {
        base: form_of(fx, who, None).base,
        page,
        changes,
    };
    let request = if let Some(file) = page.file {
        SaveAnswers {
            base: fx
                .store
                .answer_form(
                    &user(fx, who),
                    &AnswerPage {
                        file: Some(file),
                        ..page
                    },
                )?
                .base,
            ..request
        }
    } else {
        request
    };
    let by = person(fx, who);
    fx.store.save_answers(&by, &request)
}

/// Answers questions of the main file, each `(ID, answer)`.
fn answer(fx: &mut Fixture, who: &str, answers: &[(&str, &str)]) -> AnswerForm {
    let page = page(fx, None);
    let changes: Vec<_> = answers
        .iter()
        .map(|(id, a)| change(id, Some(a), ""))
        .collect();
    save_on(fx, who, page, &changes).unwrap()
}

fn try_send(fx: &mut Fixture, who: &str, feedback: bool) -> Result<String, Error> {
    let state = form(fx, who).state;
    let request = SendAnswers {
        page: page(fx, None),
        state: &state,
        feedback,
    };
    let by = person(fx, who);
    fx.store
        .send_answers(&by, &request)
        .map(|sent| sent.comment_id)
}

/// Answers the needed question and submits.
fn submit(fx: &mut Fixture, who: &str) -> String {
    answer(fx, who, &[("D-02", "On the icon")]);
    try_send(fx, who, false).unwrap()
}

fn respond(
    fx: &mut Fixture,
    id: &str,
    response: AnswersResponse<'_>,
) -> Result<ChangedAnswers, Error> {
    fx.store.respond_to_answers(&agent(), id, response)
}

fn accept(fx: &mut Fixture, id: &str) -> Result<ChangedAnswers, Error> {
    respond(fx, id, AnswersResponse::Accept)
}

fn give_back(fx: &mut Fixture, id: &str) -> Result<ChangedAnswers, Error> {
    respond(fx, id, AnswersResponse::Return("Which icon?"))
}

fn revoke(fx: &mut Fixture, who: &str, id: &str) -> Result<ChangedAnswers, Error> {
    let by = person(fx, who);
    fx.store.revoke_answers(&by, id)
}

fn edit(fx: &mut Fixture, old: &str, new: &str) {
    fx.store
        .edit(&actor(), "JD-1", &[replacement(old, new)], None, None)
        .unwrap();
}

/// The sets of JD-1 with their numbers.
fn stands(fx: &Fixture) -> Vec<(u64, AnswerStatus)> {
    let sets = fx.store.answer_sets("JD-1").unwrap();
    sets.iter()
        .map(|set| (set.set.number, set.status))
        .collect()
}

fn status(fx: &Fixture, id: &str) -> AnswerStatus {
    let number = id.parse::<CommentId>().unwrap().number();
    let all = stands(fx);
    all.into_iter().find(|(n, _)| *n == number).unwrap().1
}

/// What `form` shows for question `id`.
fn shown(form: &AnswerForm, id: &str) -> ShownAnswer {
    let question = form.questions.iter().find(|q| q.question.id == id);
    question.unwrap().shown.clone()
}

/// The questions JD-1 waits for, a file's as `file/ID`.
fn waiting(fx: &Fixture) -> Vec<String> {
    let waiting = fx.store.questions_waiting("JD-1").unwrap();
    let name = |q: &WaitingQuestion| match &q.file {
        Some(file) => format!("{file}/{}", q.id),
        None => q.id.clone(),
    };
    waiting.questions.iter().map(name).collect()
}

/// Everything a refused call must leave as it was.
fn state(fx: &Fixture) -> (usize, Vec<AnswerSet>, usize, u64) {
    let unsent = "SELECT count(*) FROM unsent_answers";
    (
        git_for(&fx.paths).log().unwrap().len(),
        db::answer_sets_of(&fx.store.conn, "JD-1").unwrap(),
        fx.store
            .conn
            .query_row(unsent, [], |row| row.get(0))
            .unwrap(),
        fx.store.last_answers("JD-1").unwrap(),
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

/// `error` is a conflict with answers that stand as `status`.
fn conflicts(error: &Error, wanted: Option<AnswerStatus>) -> bool {
    matches!(error, Error::AnswersConflict { status, .. } if *status == wanted)
}

fn invalid(error: &Error, wanted: &str) -> bool {
    matches!(error, Error::Invalid { field, .. } if *field == wanted)
}

fn denied(error: &Error) -> bool {
    matches!(error, Error::CommentDenied(_))
}

/// JD-1 with a set of `wendy`'s, JD-1-1, that stands as `status`.
fn standing_as(status: AnswerStatus) -> Fixture {
    let mut fx = asking();
    let id = if status == AnswerStatus::Feedback {
        answer(&mut fx, "wendy", &[("D-01", "Red")]);
        try_send(&mut fx, "wendy", true).unwrap()
    } else {
        submit(&mut fx, "wendy")
    };
    match status {
        AnswerStatus::Submitted | AnswerStatus::Feedback => {}
        AnswerStatus::Returned => drop(give_back(&mut fx, &id).unwrap()),
        AnswerStatus::Accepted => drop(accept(&mut fx, &id).unwrap()),
        AnswerStatus::Outdated => edit(&mut fx, "Which colour?", "Which paint?"),
        AnswerStatus::Revoked => drop(revoke(&mut fx, "wendy", &id).unwrap()),
    }
    assert_eq!(self::status(&fx, &id), status);
    fx
}

const ALL: [AnswerStatus; 6] = [
    AnswerStatus::Submitted,
    AnswerStatus::Feedback,
    AnswerStatus::Returned,
    AnswerStatus::Accepted,
    AnswerStatus::Outdated,
    AnswerStatus::Revoked,
];

/// What someone may do to a set, by its name.
type Move = fn(&mut Fixture) -> Result<(), Error>;

#[test]
fn a_set_moves_as_the_diagram_says_and_no_other_way() {
    use AnswerStatus::{Accepted, Feedback, Outdated, Returned, Revoked, Submitted};
    let sent = [Submitted, Feedback, Returned];
    let moves: [(&str, Move, AnswerStatus, &[AnswerStatus]); 3] = [
        (
            "accept",
            |fx| accept(fx, "JD-1-1").map(drop),
            Accepted,
            &sent,
        ),
        (
            "return",
            |fx| give_back(fx, "JD-1-1").map(drop),
            Returned,
            &sent,
        ),
        (
            "revoke",
            |fx| revoke(fx, "wendy", "JD-1-1").map(drop),
            Revoked,
            &sent,
        ),
    ];
    for from in ALL {
        for (name, make, to, allowed) in moves {
            let mut fx = standing_as(from);
            // What the same key did already is told again.
            let again = (from, name) == (Accepted, "accept");
            if allowed.contains(&from) || again {
                make(&mut fx).unwrap();
                assert_eq!(status(&fx, "JD-1-1"), to, "{name} from {from}");
            } else {
                let error = refused(&mut fx, make);
                assert!(
                    conflicts(&error, Some(from)),
                    "{name} from {from}: {error:?}"
                );
            }
        }
        // A newer set replaces what is not locked, and only that.
        let mut fx = standing_as(from);
        let page = page(&fx, None);
        let new = [
            change("D-01", Some("Green"), ""),
            change("D-02", Some("There"), ""),
        ];
        if [Feedback, Outdated, Revoked].contains(&from) {
            save_on(&mut fx, "wendy", page, &new).unwrap();
            assert_eq!(try_send(&mut fx, "wendy", false).unwrap(), "JD-1-2");
            let before = if from == Revoked { Revoked } else { Outdated };
            assert_eq!(stands(&fx), [(1, before), (2, Submitted)], "{from}");
        } else {
            let error = refused(&mut fx, |fx| save_on(fx, "wendy", page, &new));
            assert!(conflicts(&error, Some(from)), "{from}: {error:?}");
            let error = refused(&mut fx, |fx| try_send(fx, "wendy", false));
            assert!(conflicts(&error, Some(from)), "{from}: {error:?}");
        }
        // Any set but a revoked one is outdated once a question is added.
        let mut fx = standing_as(from);
        edit(
            &mut fx,
            BUILD,
            &format!("{BUILD}\n\nWhat else? <!-- ua:D-05 -->"),
        );
        let then = if from == Revoked { Revoked } else { Outdated };
        assert_eq!(status(&fx, "JD-1-1"), then, "{from}");
    }
}

#[test]
fn a_refusal_says_where_the_answers_stand_and_why() {
    let mut fx = standing_as(AnswerStatus::Accepted);
    let says = |error: &Error, words: &str| assert!(error.to_string().contains(words), "{error}");
    let error = refused(&mut fx, |fx| revoke(fx, "wendy", "JD-1-1"));
    says(
        &error,
        "the answers in JD-1-1 cannot be revoked: laptop accepted them",
    );
    let other = actor().with_key("k2");
    let error = refused(&mut fx, |fx| {
        fx.store
            .respond_to_answers(&other, "JD-1-1", AnswersResponse::Accept)
    });
    says(&error, "laptop accepted them");
    edit(&mut fx, "Which colour?", "Which paint?");
    let error = refused(&mut fx, |fx| accept(fx, "JD-1-1"));
    says(&error, "they are outdated: D-01 changed or came since");
    answer(&mut fx, "wendy", &[("D-01", "Red")]);
    try_send(&mut fx, "wendy", false).unwrap();
    let error = refused(&mut fx, |fx| accept(fx, "JD-1-1"));
    says(&error, "JD-1-2 replaced them");
    revoke(&mut fx, "wendy", "JD-1-2").unwrap();
    let error = refused(&mut fx, |fx| accept(fx, "JD-1-2"));
    says(&error, "they are revoked");
}

#[test]
fn only_an_agent_responds_and_only_the_person_revokes() {
    let mut fx = standing_as(AnswerStatus::Submitted);
    let alice = person(&fx, "alice");
    let error = refused(&mut fx, |fx| {
        fx.store
            .respond_to_answers(&alice, "JD-1-1", AnswersResponse::Accept)
    });
    assert!(denied(&error), "{error:?}");
    let error = refused(&mut fx, |fx| revoke(fx, "alice", "JD-1-1"));
    assert!(denied(&error), "{error:?}");
    let error = refused(&mut fx, |fx| fx.store.revoke_answers(&agent(), "JD-1-1"));
    assert!(denied(&error), "{error:?}");
    // One who may no longer comment does not.
    let reader = Some(Role::Reader);
    fx.store
        .set_project_role("alice", "joedocs", "wendy", reader)
        .unwrap();
    let error = refused(&mut fx, |fx| revoke(fx, "wendy", "JD-1-1"));
    assert!(matches!(error, Error::RoleRequired(_)), "{error:?}");

    // An ordinary comment is no set, and one that is not there is none.
    let plain = NewComment {
        document_id: "JD-1",
        content: "**Answers to the questions of JD-1:** D-01: Red",
        reply_to: None,
    };
    fx.store.add_comment(&alice, &plain).unwrap();
    let error = refused(&mut fx, |fx| accept(fx, "JD-1-2"));
    assert!(invalid(&error, "comment_id"), "{error:?}");
    let error = refused(&mut fx, |fx| accept(fx, "JD-1-9"));
    assert!(matches!(error, Error::CommentNotFound(_)), "{error:?}");
    for question in ["", " \n", &"x".repeat(10_001)] {
        let back = AnswersResponse::Return(question);
        let error = refused(&mut fx, |fx| respond(fx, "JD-1-1", back));
        assert!(invalid(&error, "question"), "{error:?}");
    }
}

#[test]
fn a_repeated_call_is_told_the_same_and_a_new_question_replaces_the_old() {
    let mut fx = standing_as(AnswerStatus::Submitted);
    let first = give_back(&mut fx, "JD-1-1").unwrap();
    fx.clock.advance(60);
    let before = state(&fx);
    let again = give_back(&mut fx, "JD-1-1").unwrap();
    assert_eq!((again.at, state(&fx)), (first.at, before));
    let other = AnswersResponse::Return("Which day?");
    respond(&mut fx, "JD-1-1", other).unwrap();
    let set = fx.store.answer_sets("JD-1").unwrap().remove(0).set;
    assert_eq!(set.row.returned.unwrap().1, "Which day?");

    let first = accept(&mut fx, "JD-1-1").unwrap();
    fx.clock.advance(60);
    let before = state(&fx);
    let again = accept(&mut fx, "JD-1-1").unwrap();
    assert_eq!((again.at, state(&fx)), (first.at, before));
}

#[test]
fn of_an_accept_and_a_revoke_at_the_same_moment_exactly_one_succeeds() {
    for round in 0..6 {
        let fx = standing_as(AnswerStatus::Submitted);
        let wendy = person(&fx, "wendy");
        let open = || {
            Store::open(
                fx.paths.clone(),
                fx.store.settings.clone(),
                Box::new(git_for(&fx.paths)),
                Arc::new(FixedClock::at(1_793_000_500)),
            )
            .unwrap()
        };
        let (mut one, mut other) = (open(), open());
        let start = std::sync::Barrier::new(2);
        let (accepted, revoked) = std::thread::scope(|scope| {
            let accept = scope.spawn(|| {
                start.wait();
                one.respond_to_answers(&agent(), "JD-1-1", AnswersResponse::Accept)
            });
            let revoke = scope.spawn(|| {
                start.wait();
                other.revoke_answers(&wendy, "JD-1-1")
            });
            (accept.join().unwrap(), revoke.join().unwrap())
        });
        let (status, lost) = match (accepted, revoked) {
            (Ok(done), Err(error)) | (Err(error), Ok(done)) => (done.set.status, error),
            both => panic!("round {round}: {both:?}"),
        };
        assert!(conflicts(&lost, Some(status)), "{lost:?}");
        assert_eq!(self::status(&fx, "JD-1-1"), status);
        assert_eq!(fx.store.check().unwrap().problems(), 0);
    }
}

/// What `form` shows for a question: the answer, where it comes from,
/// whether it is under Other, and the answer from before a change.
fn seen(form: &AnswerForm, id: &str) -> (String, AnswerFrom, bool, Option<String>) {
    let shown = shown(form, id);
    let earlier = shown.earlier.map(|earlier| earlier.given.answer);
    (shown.answer, shown.from, shown.other, earlier)
}

#[test]
fn a_new_form_shows_suggestions_and_what_must_be_answered() {
    use AnswerFrom::{Nothing, Suggested};
    let fx = asking();
    let form = form(&fx, "carl");
    assert_eq!((form.base, form.status, form.locked), (0, None, false));
    assert_eq!(seen(&form, "D-01"), ("Blue".into(), Suggested, false, None));
    assert_eq!(seen(&form, "D-02"), (String::new(), Nothing, false, None));
    assert_eq!(seen(&form, "D-03"), ("30".into(), Suggested, false, None));
    assert_eq!(seen(&form, "D-04"), (String::new(), Nothing, false, None));
    let open: Vec<&str> = form.open().map(|q| q.question.id.as_str()).collect();
    assert_eq!(open, ["D-02"]);
}

#[test]
fn a_form_after_a_change_follows_every_row_of_the_table() {
    use AnswerFrom::{Nothing, Own, Previous, Suggested};
    let mut fx = asking();
    answer(
        &mut fx,
        "wendy",
        &[
            ("D-01", "Red"),
            ("D-02", "On the icon"),
            ("D-03", "14"),
            ("D-04", "yes"),
        ],
    );
    let id = try_send(&mut fx, "wendy", false).unwrap();
    accept(&mut fx, &id).unwrap();
    // The choice is gone; the words changed and the old answer still fits;
    // the kind changed, and takes the old answer no longer; unchanged; new.
    let to = [
        ("select:Red,Green,Blue", "select:Black,Green,Blue"),
        ("should the count be shown", "is the count shown"),
        (
            "yesno -->",
            "yesno -->\n\nWhich day? <!-- ua:D-05 default:Monday -->\n\nWhy? <!-- ua:D-06 -->",
        ),
        (
            "How many days are kept? <!-- ua:D-03 type:number default:30 -->",
            "Are days kept? <!-- ua:D-03 yesno default:no -->",
        ),
    ];
    let edits: Vec<_> = to.iter().map(|(old, new)| replacement(old, new)).collect();
    fx.store.edit(&actor(), "JD-1", &edits, None, None).unwrap();
    let form = form(&fx, "wendy");
    assert_eq!(
        (form.status, form.locked),
        (Some(AnswerStatus::Outdated), false)
    );
    assert_eq!(
        seen(&form, "D-01"),
        ("Red".into(), Previous, true, Some("Red".into()))
    );
    let earlier = shown(&form, "D-01").earlier.unwrap();
    assert!(earlier.gone && earlier.fits);
    assert_eq!(
        seen(&form, "D-02"),
        (
            "On the icon".into(),
            Previous,
            false,
            Some("On the icon".into())
        )
    );
    let earlier = shown(&form, "D-02").earlier.unwrap();
    assert!(!earlier.gone && earlier.fits);
    assert_eq!(earlier.given.asked.text, "Where should the count be shown?");
    assert_eq!(
        seen(&form, "D-03"),
        (String::new(), Nothing, false, Some("14".into()))
    );
    assert!(!shown(&form, "D-03").earlier.unwrap().fits);
    assert_eq!(seen(&form, "D-04"), ("yes".into(), Own, false, None));
    assert_eq!(
        seen(&form, "D-05"),
        ("Monday".into(), Suggested, false, None)
    );
    assert_eq!(seen(&form, "D-06"), (String::new(), Nothing, false, None));
    let open: Vec<&str> = form.open().map(|q| q.question.id.as_str()).collect();
    assert_eq!(open, ["D-01", "D-02", "D-03"]);

    // Nothing goes until each is looked at; then everything does.
    let error = refused(&mut fx, |fx| try_send(fx, "wendy", false));
    assert!(
        error
            .to_string()
            .contains("D-01, D-02, D-03 must be answered"),
        "{error}"
    );
    answer(
        &mut fx,
        "wendy",
        &[("D-01", "Red"), ("D-02", "On the icon"), ("D-03", "")],
    );
    try_send(&mut fx, "wendy", false).unwrap();
    let set = &fx.store.answer_sets("JD-1").unwrap()[1].set;
    let said: Vec<_> = set
        .row
        .answers
        .iter()
        .map(|a| (a.answer.as_deref(), a.confirmed))
        .collect();
    let wanted = [
        (Some("Red"), true),
        (Some("On the icon"), true),
        (None, true),
        (Some("yes"), true),
        (Some("Monday"), false),
        (None, false),
    ];
    assert_eq!(said, wanted);
    assert_eq!(set.row.answers[0].previous, None);
}

#[test]
fn an_answer_nobody_confirmed_is_carried_over_a_second_change() {
    let mut fx = standing_as(AnswerStatus::Submitted);
    edit(&mut fx, "Where should", "Where, now, should");
    answer(&mut fx, "wendy", &[("D-01", "Green")]);
    try_send(&mut fx, "wendy", true).unwrap();
    let sent = fx.store.answer_sets("JD-1").unwrap()[1].set.clone();
    let place = &sent.row.answers[1];
    assert_eq!(
        (place.answer.as_deref(), place.confirmed),
        (Some("On the icon"), false)
    );
    let before = place.previous.as_ref().unwrap();
    assert_eq!(before.asked.text, "Where should the count be shown?");
    // The next form still asks them to look at it, with the first words.
    let next = shown(&form(&fx, "wendy"), "D-02").earlier.unwrap();
    assert_eq!(next.given.asked.text, "Where should the count be shown?");
}

#[test]
fn the_same_question_is_told_from_a_changed_one() {
    let mut fx = asking();
    create(&mut fx, "Other", "Body\n");
    add_file(&mut fx, "JD-2", "items/one", "One\n");
    add_file(&mut fx, "JD-2", "items/two", "Two\n");
    let linked = "Does [[Other]] go with ((JD-2/items/one)), or [[Nowhere]]? <!-- ua:D-05 -->";
    edit(&mut fx, BUILD, linked);
    submit(&mut fx, "wendy");
    let same = |fx: &Fixture, why: &str| {
        assert_eq!(status(fx, "JD-1-1"), AnswerStatus::Submitted, "{why}");
    };
    // Broken into lines, a marker written differently, text around it.
    edit(
        &mut fx,
        "Where should the count be shown?",
        "Where should the\ncount  be\nshown?",
    );
    same(&fx, "reflowed");
    edit(
        &mut fx,
        "<!-- ua:D-02 required -->",
        "<!--  ua:D-02   required  -->",
    );
    edit(&mut fx, COLOUR, &format!("Some words.\n\n{COLOUR}"));
    same(&fx, "text around it");
    // Another suggestion, or whether it is needed, is not another question.
    edit(&mut fx, "default:Blue", "default:Red");
    edit(&mut fx, "ua:D-02   required ", "ua:D-02 ");
    same(&fx, "suggestion");

    // A linked document or file renamed is the same one.
    let rewrite = RenameOptions {
        rewrite_links: true,
    };
    fx.store
        .rename_with(&actor(), "JD-2", "Another", None, rewrite)
        .unwrap();
    assert!(read(&fx, "joedocs/plans/Plan/Plan.md").contains("[[Another]]"));
    same(&fx, "document renamed, link rewritten");
    fx.store.rename(&actor(), "JD-2", "Third", None).unwrap();
    same(&fx, "document renamed, link to its old title");
    fx.store
        .rename_file_with(&actor(), "JD-2", "items/one", "items/first", None, rewrite)
        .unwrap();
    assert!(read(&fx, "joedocs/plans/Plan/Plan.md").contains("((JD-2/items/first))"));
    same(&fx, "file renamed, link rewritten");

    // Another file at the same place in the words is not.
    edit(&mut fx, "((JD-2/items/first))", "((JD-2/items/two))");
    let set = fx.store.answer_sets("JD-1").unwrap().remove(0);
    assert_eq!(
        (set.status, set.changed),
        (AnswerStatus::Outdated, vec!["D-05".into()])
    );
    edit(&mut fx, "((JD-2/items/two))", "((JD-2/items/first))");
    same(&fx, "changed back");
    edit(&mut fx, "[[Nowhere]]", "[[Elsewhere]]");
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Outdated);
    edit(&mut fx, "[[Elsewhere]]", "[[Nowhere]]");
    // One word, or the order of the choices.
    edit(&mut fx, "Which colour?", "What colour?");
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Outdated);
    edit(&mut fx, "What colour?", "Which colour?");
    edit(&mut fx, "Red,Green,Blue", "Green,Red,Blue");
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Outdated);
}

/// JD-179 AMD01-AC-06: a link that gains or loses its target makes another
/// question; one to something archived still leads there.
#[test]
fn a_link_that_gains_or_loses_its_target_changes_the_question() {
    use AnswerStatus::{Outdated, Submitted};
    let mut fx = asking();
    create(&mut fx, "Other", "Body\n");
    create(&mut fx, "Shelved", "Body\n");
    for file in ["items/one", "items/shelved"] {
        add_file(&mut fx, "JD-2", file, "Text\n");
    }
    let archive = |fx: &mut Fixture, id: &str, file: &str| {
        let gone = fx.store.archive_file(&actor(), id, file, None, None);
        gone.unwrap().revision
    };
    let shelved = archive(&mut fx, "JD-2", "items/shelved");
    fx.store.archive(&actor(), "JD-3", "later").unwrap();
    let linked = "Do [[Other]], [[item]] and ((JD-2/items/one)) go with [[Nowhere]], \
                  [[Shelved]] or ((JD-2/items/shelved))? <!-- ua:D-05 -->";
    edit(&mut fx, BUILD, linked);
    submit(&mut fx, "wendy");
    let is = |fx: &Fixture, wanted: AnswerStatus, why: &str| {
        assert_eq!(status(fx, "JD-1-1"), wanted, "{why}");
    };
    // The link names the title the document had once, also when it is in the
    // archive.
    fx.store.rename(&actor(), "JD-2", "Another", None).unwrap();
    is(&fx, Submitted, "document renamed");
    fx.store.archive(&actor(), "JD-2", "over").unwrap();
    is(&fx, Submitted, "document archived");
    fx.store.unarchive(&actor(), "JD-2").unwrap();
    is(&fx, Submitted, "document restored");

    // What was in the archive when they answered comes back.
    fx.store.unarchive(&actor(), "JD-3").unwrap();
    is(&fx, Submitted, "another document restored");
    fx.store
        .restore_file(&actor(), "JD-2", "items/shelved", shelved - 1)
        .unwrap();
    is(&fx, Submitted, "another file restored");

    let left = archive(&mut fx, "JD-2", "items/one");
    is(&fx, Submitted, "file archived");
    add_file(&mut fx, "JD-2", "items/one", "Another one\n");
    is(&fx, Outdated, "another file at its path");
    archive(&mut fx, "JD-2", "items/one");
    fx.store
        .restore_file(&actor(), "JD-2", "items/one", left - 1)
        .unwrap();
    is(&fx, Submitted, "file restored");
    let rename = |fx: &mut Fixture, from: &str, to: &str| {
        let moved = fx.store.rename_file(&actor(), "JD-2", from, to, None);
        moved.unwrap();
    };
    rename(&mut fx, "items/one", "items/first");
    is(&fx, Outdated, "file gone from where the link leads");
    rename(&mut fx, "items/first", "items/one");
    is(&fx, Submitted, "file back");

    create(&mut fx, "Nowhere", "Body\n");
    is(&fx, Outdated, "document created later");
    fx.store
        .rename(&actor(), "JD-4", "Somewhere", None)
        .unwrap();
    fx.store.archive(&actor(), "JD-4", "over").unwrap();
    is(&fx, Submitted, "nowhere again");

    // A file of the document itself, and the document in the archive.
    archive(&mut fx, "JD-1", "item");
    is(&fx, Submitted, "its own file archived");
    fx.store.archive(&actor(), "JD-1", "over").unwrap();
    is(&fx, Submitted, "the document archived");

    // A file that moved to another document is not in the archive.
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    is(&fx, Submitted, "the document restored");
    fx.store
        .move_file(&actor(), "JD-2", "items/one", "JD-3", None)
        .unwrap();
    is(&fx, Outdated, "file in another document");
}

#[test]
fn a_question_taken_out_outdates_nothing_and_its_answer_is_named() {
    let mut fx = asking();
    answer(&mut fx, "wendy", &[("D-04", "yes"), ("D-02", "There")]);
    try_send(&mut fx, "wendy", false).unwrap();
    edit(&mut fx, BUILD, "Nothing.");
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Submitted);
    revoke(&mut fx, "wendy", "JD-1-1").unwrap();
    let form = form(&fx, "wendy");
    assert_eq!((form.questions.len(), form.gone), (3, vec!["D-04".into()]));
}

/// Answers `item`'s question as `wendy` and submits.
fn submit_item(fx: &mut Fixture, file: &str) -> String {
    let at = page(fx, Some(file));
    save_on(fx, "wendy", at, &[change("S-1", Some("yes"), "")]).unwrap();
    let state = form_of(fx, "wendy", Some(file)).state;
    let by = person(fx, "wendy");
    let request = SendAnswers {
        page: at,
        state: &state,
        feedback: false,
    };
    fx.store.send_answers(&by, &request).unwrap().comment_id
}

#[test]
fn a_set_follows_its_file_and_not_another_one_at_its_path() {
    let mut fx = asking();
    let old_page = page(&fx, Some("item"));
    let id = submit_item(&mut fx, "item");
    fx.store
        .rename_file(&actor(), "JD-1", "item", "items/first", None)
        .unwrap();
    add_file(
        &mut fx,
        "JD-1",
        "item",
        "Ship it? <!-- ua:S-1 yesno required -->\n",
    );
    let set = fx.store.answer_sets("JD-1").unwrap().remove(0);
    assert_eq!(set.file, AnsweredFile::File("items/first".into()));
    assert_eq!(set.status, AnswerStatus::Submitted);
    // The page from before the rename is the renamed file's.
    let wendy = user(&fx, "wendy");
    let form = fx.store.answer_form(&wendy, &old_page).unwrap();
    assert_eq!((form.file.as_deref(), form.base), (Some("items/first"), 1));
    // The new file at the old path has no answers.
    assert_eq!(form_of(&fx, "wendy", Some("item")).base, 0);
    assert_eq!(waiting(&fx), ["D-01", "D-02", "D-03", "D-04", "item/S-1"]);

    // A file that left the document keeps the set as it was.
    fx.store
        .archive_file(&actor(), "JD-1", "items/first", None, None)
        .unwrap();
    let set = fx.store.answer_sets("JD-1").unwrap().remove(0);
    assert_eq!(set.file, AnsweredFile::Gone("item".into()));
    assert_eq!(set.status, AnswerStatus::Submitted);
    accept(&mut fx, &id).unwrap();
    let gone = AnswerPage {
        file: Some("items/first"),
        revision: 3,
        ..old_page
    };
    let error = fx.store.answer_form(&wendy, &gone).unwrap_err();
    assert!(matches!(error, Error::FileNotFound { .. }), "{error:?}");
}

#[test]
fn a_set_of_a_file_moved_out_stays_as_it_was() {
    let mut fx = asking();
    create(&mut fx, "Other", "Body\n");
    submit_item(&mut fx, "item");
    fx.store
        .move_file(&actor(), "JD-1", "item", "JD-2", None)
        .unwrap();
    let set = fx.store.answer_sets("JD-1").unwrap().remove(0);
    assert_eq!(set.file, AnsweredFile::Gone("item".into()));
    assert_eq!(set.status, AnswerStatus::Submitted);
    // Where it went, its question waits.
    let waits = fx.store.questions_waiting("JD-2").unwrap();
    assert_eq!(waits.questions.len(), 1);
    assert_eq!(waits.questions[0].file.as_deref(), Some("item"));
}

#[test]
fn unsent_answers_are_the_persons_own_in_any_browser() {
    let mut fx = asking();
    let commits = git_for(&fx.paths).log().unwrap().len();
    let page = page(&fx, None);
    let changes = [
        change("D-01", Some("Red"), "Like the logo."),
        change("D-04", None, "Ask Sam."),
    ];
    let saved = save_on(&mut fx, "wendy", page, &changes).unwrap();
    assert_eq!(form(&fx, "wendy"), saved);
    let red = shown(&saved, "D-01");
    assert_eq!((red.answer.as_str(), red.from), ("Red", AnswerFrom::Own));
    assert_eq!(red.comment, "Like the logo.");
    let build = shown(&saved, "D-04");
    assert_eq!(
        (build.from, build.comment.as_str()),
        (AnswerFrom::Nothing, "Ask Sam.")
    );
    // Nobody else's form has them, and nothing is committed.
    assert_eq!(
        shown(&form(&fx, "alice"), "D-01").from,
        AnswerFrom::Suggested
    );
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits);
    assert_eq!(waiting(&fx).len(), 5);
    // A comment alone keeps the answer given before.
    save_on(&mut fx, "wendy", page, &[change("D-01", None, "Or not.")]).unwrap();
    let red = shown(&form(&fx, "wendy"), "D-01");
    assert_eq!(
        (red.answer.as_str(), red.comment.as_str()),
        ("Red", "Or not.")
    );
    // An answer emptied stays empty: the suggestion does not come back.
    answer(&mut fx, "wendy", &[("D-03", "")]);
    assert_eq!(
        seen(&form(&fx, "wendy"), "D-03"),
        (String::new(), AnswerFrom::Own, false, None)
    );

    // They follow a rename, and go with an archived document.
    fx.store.rename(&actor(), "JD-1", "Design", None).unwrap();
    assert_eq!(shown(&form(&fx, "wendy"), "D-01").answer, "Red");
    fx.store.archive(&actor(), "JD-1", "over").unwrap();
    assert_eq!(state(&fx).2, 0);
}

/// The store of `fx` as a backup of it brings it back, in `dir`.
fn restored(fx: &Fixture, dir: &std::path::Path) -> Store {
    let file = dir.join("backup.tar.gz");
    crate::backup::create(&fx.store, &file).unwrap();
    let out = dir.join("restored");
    fs::create_dir(&out).unwrap();
    let paths = Paths {
        home: out.join("home"),
        state_dir: out.join("state"),
    };
    let extracted = crate::backup::extract(&file, &paths.state_dir, &paths.home).unwrap();
    let _ = extracted.commit();
    Store::open(
        paths.clone(),
        fx.store.settings.clone(),
        Box::new(git_for(&paths)),
        fx.clock.clone(),
    )
    .unwrap()
}

/// JD-179 AMD01-AC-05: an unsent answer stays with its file when that moves
/// away and another one takes its path.
#[test]
fn unsent_answers_stay_with_their_file() {
    const ITEM: &str = "Ship it? <!-- ua:S-1 yesno required -->\n";
    let mut fx = asking();
    let wendy = user(&fx, "wendy");
    let seen = |store: &Store| {
        ["first", "item"].map(|file| {
            let page = AnswerPage {
                document_id: "JD-1",
                file: Some(file),
                revision: store.document_info("JD-1").unwrap().revision,
            };
            let kept = shown(&store.answer_form(&wendy, &page).unwrap(), "S-1");
            (kept.answer, kept.comment)
        })
    };
    let said = |answer: &str, comment: &str| (answer.to_owned(), comment.to_owned());
    let item = Some("item");
    let old = [change("S-1", Some("yes"), "The old one.")];
    let at = page(&fx, item);
    save_on(&mut fx, "wendy", at, &old).unwrap();
    fx.store
        .rename_file(&actor(), "JD-1", "item", "first", None)
        .unwrap();
    add_file(&mut fx, "JD-1", "item", ITEM);
    let new = [change("S-1", Some("no"), "The new one.")];
    let at = page(&fx, item);
    save_on(&mut fx, "wendy", at, &new).unwrap();
    let kept = [said("yes", "The old one."), said("no", "The new one.")];
    assert_eq!(seen(&fx.store), kept);
    fx.store.reindex().unwrap();
    assert_eq!(seen(&fx.store), kept, "after reindex");
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(seen(&restored(&fx, dir.path())), kept, "after a restore");

    // Sending one file's leaves the other's.
    let state = form_of(&fx, "wendy", item).state;
    let request = SendAnswers {
        page: at,
        state: &state,
        feedback: false,
    };
    let by = person(&fx, "wendy");
    fx.store.send_answers(&by, &request).unwrap();
    let left = shown(&form_of(&fx, "wendy", Some("first")), "S-1");
    assert_eq!((left.answer, left.comment), said("yes", "The old one."));
    // A file that left the document gives way to the one at its path.
    fx.store
        .archive_file(&actor(), "JD-1", "first", None, None)
        .unwrap();
    add_file(&mut fx, "JD-1", "first", ITEM);
    let at = page(&fx, Some("first"));
    let again = save_on(&mut fx, "wendy", at, &new).unwrap();
    assert_eq!(shown(&again, "S-1").answer, "no");
}

/// What can happen to what a question links to, between what a person sees
/// and what they do next.
type Meanwhile = (&'static str, fn(&mut Fixture));

/// Another target, or one more or less: another question.
const ELSEWHERE: [Meanwhile; 3] = [
    ("a document made later", |fx| create(fx, "Guide", "Body\n")),
    ("another document of that name", |fx| {
        fx.store.rename(&actor(), "JD-2", "Old", None).unwrap();
        create(fx, "Other", "Body\n");
    }),
    ("another file at its path", |fx| {
        archive_one(fx);
        add_file(fx, "JD-2", "items/one", "Another one\n");
    }),
];

/// The same target, whatever it is called and wherever it is.
const THE_SAME: [Meanwhile; 6] = [
    ("nothing", |_| ()),
    ("a new revision", |fx| {
        add_file(fx, "JD-2", "items/two", "Text\n");
    }),
    ("the document renamed", |fx| {
        fx.store.rename(&actor(), "JD-2", "Third", None).unwrap();
    }),
    ("the file renamed, with its links", |fx| {
        let rewrite = RenameOptions {
            rewrite_links: true,
        };
        let (from, to) = ("items/one", "items/first");
        fx.store
            .rename_file_with(&actor(), "JD-2", from, to, None, rewrite)
            .unwrap();
    }),
    ("the file archived", archive_one),
    ("the document archived", |fx| {
        fx.store.archive(&actor(), "JD-2", "over").unwrap();
    }),
];

fn archive_one(fx: &mut Fixture) {
    let gone = fx
        .store
        .archive_file(&actor(), "JD-2", "items/one", None, None);
    gone.unwrap();
}

/// JD-1 asks D-05, with a suggestion, and links to a document, to a file and
/// to nothing yet.
fn linking() -> Fixture {
    let mut fx = asking();
    create(&mut fx, "Other", "Body\n");
    add_file(&mut fx, "JD-2", "items/one", "Text\n");
    let linked = "Do [[Other]], ((JD-2/items/one)) and [[Guide]] go together? \
                  <!-- ua:D-05 default:Always -->";
    edit(&mut fx, BUILD, linked);
    fx
}

/// The answer to `id` as a page that shows `form` sends it.
fn given_on(form: &AnswerForm, id: &str, answer: &str) -> AnswerChange {
    let asked = form.questions.iter().find(|q| q.question.id == id);
    AnswerChange {
        links: Some(asked.unwrap().links.clone()),
        ..change(id, Some(answer), "")
    }
}

/// JD-179 AMD02-AC-03: a question whose link leads elsewhere than on the
/// page where it was answered is looked at again, with the answer kept.
#[test]
fn an_answer_is_to_the_links_that_its_page_showed() {
    for (all, from) in [
        (&ELSEWHERE[..], AnswerFrom::Previous),
        (&THE_SAME[..], AnswerFrom::Own),
    ] {
        for (why, meanwhile) in all {
            let mut fx = linking();
            let (seen, at) = (form(&fx, "wendy"), page(&fx, None));
            meanwhile(&mut fx);
            let given = [given_on(&seen, "D-05", "Never")];
            let kept = shown(&save_on(&mut fx, "wendy", at, &given).unwrap(), "D-05");
            assert_eq!((kept.answer.as_str(), kept.from), ("Never", from), "{why}");
            // Once they looked, it is theirs.
            let (seen, at) = (form(&fx, "wendy"), page(&fx, None));
            let given = [given_on(&seen, "D-05", "Never")];
            let kept = shown(&save_on(&mut fx, "wendy", at, &given).unwrap(), "D-05");
            assert_eq!(kept.from, AnswerFrom::Own, "{why}, looked at");
        }
    }
}

/// JD-179 AMD03-AC-02: a suggestion that the person took away does not come
/// back when the question's link leads elsewhere. They look at it again.
#[test]
fn an_emptied_suggestion_stays_away_when_a_link_changes() {
    use AnswerFrom::{Nothing, Own};
    let empty = String::new;
    for (all, wanted) in [
        (&ELSEWHERE[..], (empty(), Nothing, false, Some(empty()))),
        (&THE_SAME[..], (empty(), Own, false, None)),
    ] {
        for (why, meanwhile) in all {
            let mut fx = linking();
            let (before, at) = (form(&fx, "wendy"), page(&fx, None));
            meanwhile(&mut fx);
            let given = [given_on(&before, "D-05", "")];
            let kept = save_on(&mut fx, "wendy", at, &given).unwrap();
            assert_eq!(seen(&kept, "D-05"), wanted, "{why}");
            // Left without an answer again, it is theirs.
            let (now, at) = (form(&fx, "wendy"), page(&fx, None));
            let given = [given_on(&now, "D-05", "")];
            let kept = save_on(&mut fx, "wendy", at, &given).unwrap();
            let own = (empty(), Own, false, None);
            assert_eq!(seen(&kept, "D-05"), own, "{why}, looked at");
        }
    }
}

/// The same when its words, its choices or its kind change (AMD03-D-01), and
/// when they send it as feedback before they looked.
#[test]
fn an_emptied_suggestion_stays_away_when_the_question_changes() {
    use AnswerFrom::{Nothing, Own, Suggested};
    let asks_again = (String::new(), Nothing, false, Some(String::new()));
    let says_nothing = |fx: &mut Fixture, why: &str| {
        let error = refused(fx, |fx| try_send(fx, "wendy", true));
        assert!(invalid(&error, "answers"), "{why}: {error:?}");
    };
    for (old, new) in [
        ("Which colour?", "Which colour, then?"),
        ("select:Red,Green,Blue", "select:Black,Green,Blue"),
        ("select:Red,Green,Blue default:Blue", "yesno default:yes"),
    ] {
        let mut fx = asking();
        answer(&mut fx, "wendy", &[("D-01", "")]);
        edit(&mut fx, old, new);
        let now = form(&fx, "wendy");
        assert_eq!(seen(&now, "D-01"), asks_again, "{new}");
        let open: Vec<&str> = now.open().map(|q| q.question.id.as_str()).collect();
        assert_eq!(open, ["D-01", "D-02"], "{new}");

        try_send(&mut fx, "wendy", true).unwrap();
        let sets = fx.store.answer_sets("JD-1").unwrap();
        let said = &sets[0].set.row.answers[0];
        assert!(said.is_theirs() && !said.confirmed, "{new}: {said:?}");
        let lines = said_lines(said);
        let lines: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(lines, ["Not answered."], "{new}");
        assert!(!sets[0].set.row.answers[1].is_theirs(), "not touched");

        // They are still asked to look, and the agent is told no more by it.
        accept(&mut fx, "JD-1-1").unwrap();
        assert_eq!(seen(&form(&fx, "wendy"), "D-01"), asks_again, "{new}");
        read_back(&mut fx);
        says_nothing(&mut fx, new);
        let left = answer(&mut fx, "wendy", &[("D-01", "")]);
        let own = (String::new(), Own, false, None);
        assert_eq!(seen(&left, "D-01"), own, "{new}, looked at");
        says_nothing(&mut fx, new);
        answer(&mut fx, "wendy", &[("D-02", "On the icon")]);
        try_send(&mut fx, "wendy", false).unwrap();
    }

    // Where nothing is suggested, nothing can come back; and where only the
    // suggestion is another one, the question is the same.
    for (old, new, wanted) in [
        (
            "Which colour? <!-- ua:D-01 select:Red,Green,Blue default:Blue",
            "Which colour, then? <!-- ua:D-01 select:Red,Green,Blue",
            Nothing,
        ),
        ("default:Blue", "default:Green", Own),
    ] {
        let mut fx = asking();
        answer(&mut fx, "wendy", &[("D-01", "")]);
        edit(&mut fx, old, new);
        let now = seen(&form(&fx, "wendy"), "D-01");
        assert_eq!(now, (String::new(), wanted, false, None), "{new}");
    }
    // Nobody emptied this one.
    let mut fx = asking();
    edit(&mut fx, "Which colour?", "Which colour, then?");
    let now = seen(&form(&fx, "wendy"), "D-01");
    assert_eq!(now, ("Blue".into(), Suggested, false, None));
}

/// JD-179 AMD02-D-04: an answer that does not say what its page showed, or
/// says what cannot be, is one to a question that changed; and saying it
/// tells nobody what they may not see.
#[test]
fn an_answer_that_cannot_say_its_links_is_looked_at_again() {
    let mut fx = linking();
    fx.store
        .add_project("secret", "SC", Some("Secret"))
        .unwrap();
    fx.store
        .set_project_role("alice", "secret", "wendy", Some(Role::NoAccess))
        .unwrap();
    let hidden = NewDocument {
        project: "secret".into(),
        multifile: true,
        front_matter: fields(json!({"planner_model": "unknown"})),
        ..new_doc("Hidden")
    };
    fx.store.create(&actor(), hidden).unwrap();
    edit(&mut fx, "[[Guide]]", "((SC-1/items/one))");
    let save = |fx: &mut Fixture, links: Option<Vec<String>>| {
        let given = AnswerChange {
            links,
            ..change("D-05", Some("Never"), "")
        };
        let request = SaveAnswers {
            page: page(fx, None),
            base: 0,
            changes: vec![given],
        };
        let by = person(fx, "wendy");
        shown(&fx.store.save_answers(&by, &request).unwrap(), "D-05")
    };
    let of = |fx: &Fixture, who: &str| {
        let form = form(fx, who);
        let asked = form.questions.iter().find(|q| q.question.id == "D-05");
        asked.unwrap().links.clone()
    };
    let seen = of(&fx, "wendy");
    assert_eq!(seen[0], "JD-2");
    assert_eq!(seen[2], "");
    let with = |i: usize, link: &str| {
        let mut links = seen.clone();
        links[i] = link.to_owned();
        Some(links)
    };
    for links in [
        None,
        Some(Vec::new()),
        Some(seen[..2].to_vec()),
        with(0, "JD-1"),
        with(0, "JD-99"),
        with(0, "nonsense"),
        with(1, "JD-2r2/items/two"),
        with(1, "JD-2r1/items/one"),
        with(2, "SC-1"),
        with(2, "SC-1r2/items/one"),
    ] {
        let kept = save(&mut fx, links.clone());
        assert_eq!(kept.from, AnswerFrom::Previous, "{links:?}");
        assert_eq!(kept.answer, "Never");
    }
    assert_eq!(save(&mut fx, Some(seen.clone())).from, AnswerFrom::Own);

    // What the link leads to now, wendy may not see. alice may.
    add_file(&mut fx, "SC-1", "items/one", "Text\n");
    assert_eq!(of(&fx, "wendy"), seen);
    assert_eq!(of(&fx, "alice")[2], "SC-1r2/items/one");
    let kept = save(&mut fx, Some(seen.clone()));
    assert_eq!(kept.from, AnswerFrom::Own, "nothing they can see changed");
    let told = save(&mut fx, with(2, "SC-1r2/items/one"));
    assert_eq!(told.from, AnswerFrom::Previous, "a guess is not confirmed");
}

/// JD-179 AMD02-AC-04: the check before sending covers what each link leads
/// to, also of a question whose suggestion nobody touched.
#[test]
fn a_link_that_changes_after_the_check_stops_the_sending() {
    let checked = |meanwhile: fn(&mut Fixture)| {
        let mut fx = linking();
        answer(&mut fx, "wendy", &[("D-02", "On the icon")]);
        let (state, at) = (form(&fx, "wendy").state, page(&fx, None));
        meanwhile(&mut fx);
        (fx, state, at)
    };
    let send = |fx: &mut Fixture, page: AnswerPage<'_>, state: &str| {
        let by = person(fx, "wendy");
        let request = SendAnswers {
            page,
            state,
            feedback: false,
        };
        fx.store.send_answers(&by, &request)
    };
    for (why, meanwhile) in ELSEWHERE {
        let (mut fx, state, at) = checked(meanwhile);
        let error = refused(&mut fx, |fx| send(fx, at, &state));
        assert!(conflicts(&error, None), "{why}: {error:?}");
    }
    for (why, meanwhile) in THE_SAME {
        let (mut fx, state, at) = checked(meanwhile);
        if why == "the file renamed, with its links" {
            // The words of the question changed, so it is checked again.
            assert_ne!(form(&fx, "wendy").state, state);
            continue;
        }
        assert!(send(&mut fx, at, &state).is_ok(), "{why}");
    }
}

/// A link of JD-1 by a name that finds nothing in the archive, and the
/// document or file that it leads to.
type Named = (&'static str, &'static str, Option<&'static str>);

const NAMED: [Named; 4] = [
    ("[[one]]", "JD-1", Some("items/one")),
    ("[[The other]]", "JD-2", None),
    ("((JD-2/AMD01))", "JD-2", Some("amendments/01-fix")),
    // wendy may not see this one.
    ("((SC-1/AMD01))", "SC-1", Some("amendments/01-fix")),
];

/// JD-1 asks D-05, which links to each of [`NAMED`] as `link` says, and
/// `wendy` answered all that is needed.
fn answered_by_name(link: &str) -> Fixture {
    let mut fx = asking();
    fx.store
        .add_project("secret", "SC", Some("Secret"))
        .unwrap();
    fx.store
        .set_project_role("alice", "secret", "wendy", Some(Role::NoAccess))
        .unwrap();
    called(&mut fx, "Other", "joedocs", "The other");
    called(&mut fx, "Hidden", "secret", "The hidden one");
    for (_, id, file) in NAMED {
        if let Some(file) = file {
            add_file(&mut fx, id, file, "Text\n");
        }
    }
    edit(&mut fx, BUILD, &format!("Follow {link}? <!-- ua:D-05 -->"));
    let given = [("D-02", "On the icon"), ("D-05", "Yes")];
    answer(&mut fx, "wendy", &given);
    fx
}

/// Makes a document that is also called `alias`.
fn called(fx: &mut Fixture, title: &str, project: &str, alias: &str) {
    let front_matter = json!({"planner_model": "unknown", "aliases": [alias]});
    let new = NewDocument {
        project: project.into(),
        multifile: true,
        front_matter: fields(front_matter),
        ..new_doc(title)
    };
    fx.store.create(&actor(), new).unwrap();
}

fn put_away(fx: &mut Fixture, (_, id, file): Named) {
    match file {
        Some(file) => drop(fx.store.archive_file(&actor(), id, file, None, None)),
        None => drop(fx.store.archive(&actor(), id, "over")),
    }
}

/// JD-179 AMD03-AC-05: what an answer's links led to is known, also when it
/// went to the archive and the name does not find it there.
#[test]
fn a_target_known_by_a_short_name_is_not_forgotten() {
    for named in NAMED {
        let (link, id, file) = named;
        let mut fx = answered_by_name(link);
        let (checked, at) = (form(&fx, "wendy"), page(&fx, None));
        let links = |form: &AnswerForm| {
            let asked = form.questions.iter().find(|q| q.question.id == "D-05");
            asked.unwrap().links.clone()
        };
        let there = fx.store.document_info(id).unwrap().revision;
        put_away(&mut fx, named);
        let now = form(&fx, "wendy");
        assert_eq!(links(&now), links(&checked), "{link}");
        assert_eq!(
            links(&now) == [""],
            id == "SC-1",
            "{link}: {:?}",
            links(&now)
        );
        // A page that is open now can save the same answer again.
        let again = [given_on(&now, "D-05", "Yes")];
        let again = save_on(&mut fx, "wendy", at, &again).unwrap();
        assert_eq!(shown(&again, "D-05").from, AnswerFrom::Own, "{link}");

        let by = person(&fx, "wendy");
        let request = SendAnswers {
            page: at,
            state: &checked.state,
            feedback: false,
        };
        let sent = fx.store.send_answers(&by, &request);
        let sent = sent.unwrap_or_else(|error| panic!("{link}: {error}"));
        accept(&mut fx, &sent.comment_id).unwrap();
        let is = |fx: &Fixture, wanted: AnswerStatus, why: &str| {
            assert_eq!(status(fx, &sent.comment_id), wanted, "{link}: {why}");
        };
        is(&fx, AnswerStatus::Accepted, "in the archive");
        read_back(&mut fx);
        match file {
            Some(file) => {
                let back = fx.store.restore_file(&actor(), id, file, there);
                back.unwrap();
            }
            None => drop(fx.store.unarchive(&actor(), id).unwrap()),
        }
        is(&fx, AnswerStatus::Accepted, "back");
    }
}

/// Something else under that name makes another question, as before.
#[test]
fn another_target_under_a_short_name_asks_for_another_look() {
    for named in NAMED {
        let (link, id, file) = named;
        if id == "SC-1" {
            continue;
        }
        let mut fx = answered_by_name(link);
        let (state, at) = (form(&fx, "wendy").state, page(&fx, None));
        put_away(&mut fx, named);
        match file {
            Some(file) => add_file(&mut fx, id, file, "Another text\n"),
            None => called(&mut fx, "Another", "joedocs", "The other"),
        }
        let error = refused(&mut fx, |fx| {
            let by = person(fx, "wendy");
            let request = SendAnswers {
                page: at,
                state: &state,
                feedback: false,
            };
            fx.store.send_answers(&by, &request)
        });
        assert!(conflicts(&error, None), "{link}: {error:?}");
        let now = shown(&form(&fx, "wendy"), "D-05");
        assert_eq!(now.from, AnswerFrom::Previous, "{link}");
        assert!(now.earlier.is_some(), "{link}");
    }
}

/// JD-179 AMD02-D-02: a form says which file it is of: the same under every
/// name of that file, and another one for a later file at its path.
#[test]
fn a_form_says_which_file_it_is_of() {
    const ITEM: &str = "Ship it? <!-- ua:S-1 yesno required -->\n";
    let mut fx = asking();
    let wendy = user(&fx, "wendy");
    let of = |store: &Store, file: Option<&str>| {
        let page = AnswerPage {
            document_id: "JD-1",
            file,
            revision: store.document_info("JD-1").unwrap().revision,
        };
        store.answer_form(&wendy, &page).unwrap().file_id
    };
    let main = of(&fx.store, None);
    let old = of(&fx.store, Some("item"));
    assert_ne!(old, main);
    fx.store
        .rename_file(&actor(), "JD-1", "item", "first", None)
        .unwrap();
    assert_eq!(of(&fx.store, Some("first")), old);
    add_file(&mut fx, "JD-1", "item", ITEM);
    let new = of(&fx.store, Some("item"));
    assert!(new != old && new != main, "{new:?}");
    let all = |store: &Store| [None, Some("first"), Some("item")].map(|file| of(store, file));
    let ids = [main, old, new];
    fx.store.reindex().unwrap();
    assert_eq!(all(&fx.store), ids, "after reindex");
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(all(&restored(&fx, dir.path())), ids, "after a restore");
}

#[test]
fn unsent_answers_go_with_a_removed_user() {
    let mut fx = asking();
    answer(&mut fx, "wendy", &[("D-01", "Red")]);
    answer(&mut fx, "carl", &[("D-01", "Green")]);
    fx.store.remove_user("wendy").unwrap();
    assert_eq!(state(&fx).2, 1);
    assert_eq!(shown(&form(&fx, "carl"), "D-01").answer, "Green");
}

#[test]
fn a_late_browser_does_not_undo_a_newer_answer() {
    let mut fx = asking();
    let page = page(&fx, None);
    fx.clock.advance(3_600);
    let now = form(&fx, "wendy").now;
    assert_eq!(now, fx.clock.now().as_millisecond());
    let given = |answer: &str, at: i64| AnswerChange {
        at,
        ..change("D-01", Some(answer), answer)
    };
    // The phone's answer is a minute old when it arrives; the computer's,
    // half an hour old, arrives later.
    save_on(&mut fx, "wendy", page, &[given("Red", now - 60_000)]).unwrap();
    save_on(&mut fx, "wendy", page, &[given("Green", now - 1_800_000)]).unwrap();
    let kept = shown(&form(&fx, "wendy"), "D-01");
    assert_eq!(
        (kept.answer.as_str(), kept.comment.as_str()),
        ("Red", "Red")
    );
    save_on(&mut fx, "wendy", page, &[given("Green", now - 59_000)]).unwrap();
    assert_eq!(shown(&form(&fx, "wendy"), "D-01").answer, "Green");
    // No time is too early, and none is later than now: an answer given a
    // second after one from the future is the newer one.
    save_on(&mut fx, "wendy", page, &[given("Red", i64::MIN)]).unwrap();
    assert_eq!(shown(&form(&fx, "wendy"), "D-01").answer, "Green");
    save_on(&mut fx, "wendy", page, &[given("Red", now + 3_600_000)]).unwrap();
    fx.clock.advance(1);
    save_on(&mut fx, "wendy", page, &[given("Blue", now + 1_000)]).unwrap();
    assert_eq!(shown(&form(&fx, "wendy"), "D-01").answer, "Blue");
}

#[test]
fn an_answer_is_for_the_question_the_page_showed() {
    let mut fx = asking();
    let old = page(&fx, None);
    edit(&mut fx, "Which colour?", "Which paint?");
    save_on(&mut fx, "wendy", old, &[change("D-01", Some("Red"), "")]).unwrap();
    let kept = shown(&form(&fx, "wendy"), "D-01");
    assert_eq!(kept.from, AnswerFrom::Previous);
    assert_eq!(kept.earlier.unwrap().given.asked.text, "Which colour?");
    // On the page of today it is an answer to today's words.
    answer(&mut fx, "wendy", &[("D-01", "Red")]);
    assert_eq!(shown(&form(&fx, "wendy"), "D-01").from, AnswerFrom::Own);
    // A question that is no longer asked is still one of the old page's.
    edit(&mut fx, BUILD, "Nothing.");
    let form = save_on(&mut fx, "wendy", old, &[change("D-04", Some("yes"), "")]).unwrap();
    assert_eq!(form.gone, ["D-04"]);
    let now = page(&fx, None);
    let gone = [change("D-04", Some("yes"), "")];
    let error = refused(&mut fx, |fx| save_on(fx, "wendy", now, &gone));
    assert!(invalid(&error, "answers"), "{error:?}");
}

#[test]
fn answers_that_do_not_fit_are_refused_whole() {
    let mut fx = asking();
    let page = page(&fx, None);
    let long = "x".repeat(10_001);
    for bad in [
        change("D-03", Some("many"), ""),
        change("D-04", Some("maybe"), ""),
        change("D-09", Some("Red"), ""),
        change("D-02", Some(&long), ""),
        change("D-02", None, &long),
    ] {
        let changes = [change("D-01", Some("Red"), ""), bad];
        let error = refused(&mut fx, |fx| save_on(fx, "wendy", page, &changes));
        assert!(invalid(&error, "answers"), "{error:?}");
    }
    save_on(&mut fx, "wendy", page, &[change("D-03", Some(" 14 "), "")]).unwrap();
    assert_eq!(shown(&form(&fx, "wendy"), "D-03").answer, "14");
    for revision in [0, 3] {
        let page = AnswerPage { revision, ..page };
        let error = refused(&mut fx, |fx| save_on(fx, "wendy", page, &[]));
        assert!(invalid(&error, "revision"), "{error:?}");
    }
    // A reader, an API key and someone unknown have no answers to give.
    let change = SaveAnswers {
        page,
        base: 0,
        changes: vec![change("D-01", Some("Red"), "")],
    };
    for by in [person(&fx, "rita"), agent()] {
        let error = refused(&mut fx, |fx| fx.store.save_answers(&by, &change));
        assert!(matches!(error, Error::RoleRequired(_)), "{error:?}");
    }
}

#[test]
fn a_window_from_before_a_set_was_sent_saves_nothing_over_it() {
    let mut fx = asking();
    let page = page(&fx, None);
    let id = submit(&mut fx, "wendy");
    revoke(&mut fx, "wendy", &id).unwrap();
    let by = person(&fx, "wendy");
    let old = SaveAnswers {
        page,
        base: 0,
        changes: vec![change("D-01", Some("Red"), "")],
    };
    let error = refused(&mut fx, |fx| fx.store.save_answers(&by, &old));
    assert!(conflicts(&error, Some(AnswerStatus::Revoked)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("you sent JD-1-1 from another window"),
        "{error}"
    );
}

#[test]
fn only_what_was_checked_is_sent() {
    let mut fx = asking();
    let checked = answer(&mut fx, "wendy", &[("D-02", "There")]);
    let request = |state: &str| (state.to_owned(), page(&fx, None));
    let (state, page) = request(&checked.state);
    let send = SendAnswers {
        page,
        state: &state,
        feedback: false,
    };
    let by = person(&fx, "wendy");
    // Another window changed an answer; then a question changed.
    answer(&mut fx, "wendy", &[("D-01", "Red")]);
    let error = refused(&mut fx, |fx| fx.store.send_answers(&by, &send));
    assert!(conflicts(&error, None), "{error:?}");
    let checked = answer(&mut fx, "wendy", &[("D-01", "Red")]).state;
    edit(&mut fx, "default:30", "default:60");
    let send = SendAnswers {
        state: &checked,
        ..send
    };
    let error = refused(&mut fx, |fx| fx.store.send_answers(&by, &send));
    assert!(conflicts(&error, None), "{error:?}");
    // A change beside the questions is none.
    let checked = form(&fx, "wendy").state;
    edit(&mut fx, COLOUR, &format!("Some words.\n\n{COLOUR}"));
    let send = SendAnswers {
        state: &checked,
        ..send
    };
    fx.store.send_answers(&by, &send).unwrap();
}

#[test]
fn feedback_says_something_and_answers_leave_nothing_open() {
    let mut fx = asking();
    let error = refused(&mut fx, |fx| try_send(fx, "wendy", true));
    assert!(invalid(&error, "answers"), "{error:?}");
    let error = refused(&mut fx, |fx| try_send(fx, "wendy", false));
    assert!(
        error.to_string().contains("D-02 must be answered"),
        "{error}"
    );
    let at = page(&fx, None);
    save_on(&mut fx, "wendy", at, &[change("D-01", None, "Why?")]).unwrap();
    try_send(&mut fx, "wendy", true).unwrap();
    assert_eq!(stands(&fx), [(1, AnswerStatus::Feedback)]);
    // Feedback is not locked: the next answers open with it and replace it.
    submit(&mut fx, "wendy");
    let sets = fx.store.answer_sets("JD-1").unwrap();
    assert_eq!(
        (sets[0].status, sets[0].newer),
        (AnswerStatus::Outdated, Some(2))
    );
    assert_eq!(sets[1].set.row.answers[0].comment.as_deref(), Some("Why?"));
    // A document without questions has nothing to answer.
    create(&mut fx, "Other", "Body\n");
    let page = AnswerPage {
        document_id: "JD-2",
        file: None,
        revision: 1,
    };
    let state = fx
        .store
        .answer_form(&user(&fx, "wendy"), &page)
        .unwrap()
        .state;
    let by = person(&fx, "wendy");
    let send = SendAnswers {
        page,
        state: &state,
        feedback: true,
    };
    let error = refused(&mut fx, |fx| fx.store.send_answers(&by, &send));
    assert!(invalid(&error, "file"), "{error:?}");
}

/// JD-179 AMD02-AC-05: a blank says something only when it takes away what
/// the agent would read there: its suggestion, or an answer it accepted.
#[test]
fn a_blank_is_feedback_only_when_it_takes_something_away() {
    let says_nothing = |fx: &mut Fixture| {
        assert!(!form(fx, "wendy").says_something);
        let error = refused(fx, |fx| try_send(fx, "wendy", true));
        assert!(invalid(&error, "answers"), "{error:?}");
    };
    // D-04 has no suggestion: typed, taken out again, and still blank when
    // the page is opened anew.
    let mut fx = asking();
    answer(&mut fx, "wendy", &[("D-04", "yes")]);
    answer(&mut fx, "wendy", &[("D-04", "")]);
    let kept = shown(&form(&fx, "wendy"), "D-04");
    assert_eq!((kept.answer.as_str(), kept.from), ("", AnswerFrom::Own));
    says_nothing(&mut fx);
    // With a comment it says something.
    let at = page(&fx, None);
    save_on(&mut fx, "wendy", at, &[change("D-04", None, "Later.")]).unwrap();
    try_send(&mut fx, "wendy", true).unwrap();

    // D-01 suggests Blue.
    let mut fx = asking();
    let emptied = answer(&mut fx, "wendy", &[("D-01", "")]);
    assert_eq!(shown(&emptied, "D-01").from, AnswerFrom::Own);
    assert!(emptied.says_something);
    try_send(&mut fx, "wendy", true).unwrap();
    let said = |fx: &Fixture, set: usize, id: &str| {
        let sets = fx.store.answer_sets("JD-1").unwrap();
        let answers = sets[set].set.row.answers.clone();
        let said = answers.into_iter().find(|said| said.id == id).unwrap();
        (said.answer, said.confirmed)
    };
    assert_eq!(said(&fx, 0, "D-01"), (None, true), "emptied");
    assert_eq!(said(&fx, 0, "D-02"), (None, false), "not touched");
    assert_eq!(said(&fx, 0, "D-03"), (Some("30".into()), false));

    // After accepted feedback: again nothing by itself, and nothing new when
    // the agent accepted the blank before.
    accept(&mut fx, "JD-1-1").unwrap();
    answer(&mut fx, "wendy", &[("D-04", "yes")]);
    answer(&mut fx, "wendy", &[("D-04", "")]);
    says_nothing(&mut fx);
    answer(&mut fx, "wendy", &[("D-01", "")]);
    says_nothing(&mut fx);
    // D-03 had its suggestion, which the agent went on with.
    answer(&mut fx, "wendy", &[("D-03", "")]);
    try_send(&mut fx, "wendy", true).unwrap();
    assert_eq!(said(&fx, 1, "D-03"), (None, true));
}

/// JD-1 with `wendy`'s feedback JD-1-1, which an agent accepted: D-01 is
/// answered, and D-02, which is needed, is open. She answered D-04 after she
/// sent it and before it was accepted.
fn accepted_feedback() -> Fixture {
    let mut fx = asking();
    let page = page(&fx, None);
    let changes = [
        change("D-01", Some("Red"), "Like the logo."),
        change("D-02", None, "Ask Sam."),
    ];
    save_on(&mut fx, "wendy", page, &changes).unwrap();
    try_send(&mut fx, "wendy", true).unwrap();
    answer(&mut fx, "wendy", &[("D-04", "yes")]);
    accept(&mut fx, "JD-1-1").unwrap();
    fx
}

/// The questions of `form` whose answer an agent accepted, and in which
/// comment.
fn fixed(form: &AnswerForm) -> Vec<(&str, &str)> {
    let questions = form.questions.iter();
    questions
        .filter_map(|q| Some((q.question.id.as_str(), q.accepted_in()?)))
        .collect()
}

/// What set `number` of JD-1 says was accepted before, and in which comment.
fn accepted_before(fx: &Fixture, number: u64) -> Vec<(String, String)> {
    let sets = fx.store.answer_sets("JD-1").unwrap();
    let set = sets.iter().find(|set| set.set.number == number).unwrap();
    let answers = set.set.row.answers.iter();
    answers
        .filter_map(|said| Some((said.id.clone(), said.accepted_in.clone()?)))
        .collect()
}

/// Everything about JD-1's answers that people and agents see, which must
/// be the same when it is read back from the vault.
fn read_back(fx: &mut Fixture) {
    let seen = |fx: &Fixture| {
        (
            fx.store.answer_sets("JD-1").unwrap(),
            waiting(fx),
            form(fx, "wendy"),
        )
    };
    let before = seen(fx);
    fx.store.reindex().unwrap();
    assert_eq!(seen(fx), before);
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn what_accepted_feedback_left_open_is_answered_later() {
    use AnswerStatus::{Accepted, Outdated, Submitted};
    let mut fx = accepted_feedback();
    read_back(&mut fx);
    // What waits on the Board can be answered: the form is open for it, and
    // an answer given before the accept is still there.
    assert_eq!(waiting(&fx), ["D-02", "item/S-1"]);
    let open = form(&fx, "wendy");
    assert!(!open.locked);
    assert_eq!((open.base, open.status), (1, Some(Accepted)));
    assert_eq!(open.accepted, Some(1));
    assert_eq!(fixed(&open), [("D-01", "JD-1-1")]);
    let red = shown(&open, "D-01");
    assert_eq!((red.answer.as_str(), red.from), ("Red", AnswerFrom::Own));
    assert_eq!(red.comment, "Like the logo.");
    assert_eq!(shown(&open, "D-02").comment, "Ask Sam.");
    assert_eq!(shown(&open, "D-03").from, AnswerFrom::Suggested);
    let build = shown(&open, "D-04");
    assert_eq!(
        (build.answer.as_str(), build.from),
        ("yes", AnswerFrom::Own)
    );
    let needed: Vec<_> = open.open().map(|q| q.question.id.as_str()).collect();
    assert_eq!(needed, ["D-02"]);

    // The accepted answer stays: a change to it is refused, with all that
    // came with it.
    let page = page(&fx, None);
    for changes in [
        vec![change("D-01", Some("Green"), "")],
        vec![change("D-01", None, "Or not.")],
        vec![
            change("D-02", Some("There"), ""),
            change("D-01", Some("Red"), ""),
        ],
    ] {
        let error = refused(&mut fx, |fx| save_on(fx, "wendy", page, &changes));
        assert!(conflicts(&error, Some(Accepted)), "{error:?}");
        let message = error.to_string();
        assert!(
            message.contains("D-01") && message.contains("JD-1-1"),
            "{message}"
        );
    }
    let error = refused(&mut fx, |fx| try_send(fx, "wendy", false));
    assert!(
        error.to_string().contains("D-02 must be answered"),
        "{error}"
    );

    // The rest goes as a second set, which holds the accepted answer too.
    answer(&mut fx, "wendy", &[("D-02", "There")]);
    assert_eq!(try_send(&mut fx, "wendy", false).unwrap(), "JD-1-2");
    assert_eq!(stands(&fx), [(1, Accepted), (2, Submitted)]);
    assert_eq!(waiting(&fx), ["item/S-1"]);
    assert_eq!(
        accepted_before(&fx, 2),
        [("D-01".to_owned(), "JD-1-1".to_owned())]
    );
    let comment = read(&fx, &format!("{COMMENTS}/2.md"));
    for says in [
        "**Answers to the questions of JD-1, revision 2:** 2 answered, 1 accepted before, \
         1 not confirmed.\n",
        "  - **Answer, accepted in JD-1-1:** Red\n  - **Comment:** Like the logo.\n",
        "  - **Answer:** There\n",
        "accepted_in: JD-1-1\n",
    ] {
        assert!(comment.contains(says), "{says} in {comment}");
    }
    let sets = fx.store.answer_sets("JD-1").unwrap();
    assert_eq!(sets[0].newer, None, "it is not replaced yet");
    let said = &sets[1].set.row.answers;
    assert_eq!(said[0].answer.as_deref(), Some("Red"));
    assert!(said[0].confirmed);
    assert_eq!(said[1].answer.as_deref(), Some("There"));
    assert_eq!(said[3].answer.as_deref(), Some("yes"));
    let sent = form(&fx, "wendy");
    assert!(sent.locked);
    assert_eq!(sent.status, Some(Submitted));
    assert_eq!(fixed(&sent), [("D-01", "JD-1-1")]);
    read_back(&mut fx);
    let error = refused(&mut fx, |fx| revoke(fx, "wendy", "JD-1-1"));
    assert!(conflicts(&error, Some(Accepted)), "{error:?}");

    // Accepted, it takes the first one's place, and nothing is left to ask.
    accept(&mut fx, "JD-1-2").unwrap();
    assert_eq!(stands(&fx), [(1, Outdated), (2, Accepted)]);
    let sets = fx.store.answer_sets("JD-1").unwrap();
    assert_eq!(sets[0].newer, Some(2));
    let done = form(&fx, "wendy");
    assert!(done.locked);
    assert_eq!((done.base, done.status), (2, Some(Accepted)));
    read_back(&mut fx);
}

#[test]
fn a_second_set_taken_back_leaves_the_accepted_one_standing() {
    use AnswerStatus::{Accepted, Feedback, Outdated, Returned, Revoked, Submitted};
    let mut fx = accepted_feedback();
    // It may leave something open again, and be followed by another.
    answer(&mut fx, "wendy", &[("D-04", "no")]);
    try_send(&mut fx, "wendy", true).unwrap();
    assert_eq!(stands(&fx), [(1, Accepted), (2, Feedback)]);
    assert_eq!(waiting(&fx), ["D-02", "item/S-1"]);
    let open = form(&fx, "wendy");
    assert!(!open.locked);
    assert_eq!((open.base, open.accepted), (2, Some(1)));
    assert_eq!(fixed(&open), [("D-01", "JD-1-1")]);
    answer(&mut fx, "wendy", &[("D-02", "There")]);
    try_send(&mut fx, "wendy", false).unwrap();
    assert_eq!(stands(&fx), [(1, Accepted), (2, Outdated), (3, Submitted)]);

    // Returned, it is closed until it is revoked, as any set.
    give_back(&mut fx, "JD-1-3").unwrap();
    assert_eq!(status(&fx, "JD-1-1"), Accepted);
    assert_eq!(status(&fx, "JD-1-3"), Returned);
    let returned = fx.store.questions_waiting("JD-1").unwrap().returned;
    assert_eq!(returned, [3]);
    assert!(form(&fx, "wendy").locked);
    read_back(&mut fx);

    // Revoked, the first one counts again, and what was written is filled
    // in.
    revoke(&mut fx, "wendy", "JD-1-3").unwrap();
    assert_eq!(stands(&fx), [(1, Accepted), (2, Outdated), (3, Revoked)]);
    assert_eq!(waiting(&fx), ["D-02", "item/S-1"]);
    let open = form(&fx, "wendy");
    assert!(!open.locked);
    assert_eq!((open.base, open.accepted), (3, Some(1)));
    assert_eq!(fixed(&open), [("D-01", "JD-1-1")]);
    assert_eq!(shown(&open, "D-02").answer, "There");
    assert_eq!(shown(&open, "D-04").answer, "no");
    let page = page(&fx, None);
    let green = [change("D-01", Some("Green"), "")];
    let error = refused(&mut fx, |fx| save_on(fx, "wendy", page, &green));
    assert!(conflicts(&error, Some(Accepted)), "{error:?}");
    read_back(&mut fx);

    // Sent again and accepted: an answer keeps the set it was accepted in.
    try_send(&mut fx, "wendy", true).unwrap();
    accept(&mut fx, "JD-1-4").unwrap();
    assert_eq!(status(&fx, "JD-1-1"), Outdated);
    assert_eq!(status(&fx, "JD-1-4"), Accepted);
    assert!(form(&fx, "wendy").locked);
    assert_eq!(accepted_before(&fx, 4).len(), 1);
}

#[test]
fn answers_accepted_in_turn_each_name_their_own_set() {
    let mut fx = asking();
    edit(&mut fx, "type:number default:30", "type:number required");
    answer(&mut fx, "wendy", &[("D-01", "Red")]);
    try_send(&mut fx, "wendy", true).unwrap();
    accept(&mut fx, "JD-1-1").unwrap();
    answer(&mut fx, "wendy", &[("D-02", "There")]);
    try_send(&mut fx, "wendy", true).unwrap();
    accept(&mut fx, "JD-1-2").unwrap();
    let open = form(&fx, "wendy");
    assert_eq!(fixed(&open), [("D-01", "JD-1-1"), ("D-02", "JD-1-2")]);
    // Sending again what the agent has already accepted says nothing.
    assert_eq!(waiting(&fx), ["D-03", "item/S-1"]);
    let error = refused(&mut fx, |fx| try_send(fx, "wendy", true));
    assert!(error.to_string().contains("nothing is answered"), "{error}");
    answer(&mut fx, "wendy", &[("D-03", "14")]);
    try_send(&mut fx, "wendy", false).unwrap();
    let before = [("D-01", "JD-1-1"), ("D-02", "JD-1-2")];
    assert_eq!(
        accepted_before(&fx, 3),
        before.map(|(id, set)| (id.to_owned(), set.to_owned()))
    );
    read_back(&mut fx);
}

#[test]
fn a_question_that_changes_reopens_accepted_answers_at_any_point() {
    type Point = (&'static str, fn(&mut Fixture));
    let points: [Point; 7] = [
        ("accepted", |_| {}),
        ("saved", |fx| {
            answer(fx, "wendy", &[("D-02", "There")]);
        }),
        ("sent", |fx| {
            submit(fx, "wendy");
        }),
        ("returned", |fx| {
            submit(fx, "wendy");
            give_back(fx, "JD-1-2").unwrap();
        }),
        ("revoked", |fx| {
            submit(fx, "wendy");
            revoke(fx, "wendy", "JD-1-2").unwrap();
        }),
        ("accepted again", |fx| {
            submit(fx, "wendy");
            accept(fx, "JD-1-2").unwrap();
        }),
        ("sent as feedback", |fx| {
            answer(fx, "wendy", &[("D-04", "no")]);
            try_send(fx, "wendy", true).unwrap();
        }),
    ];
    for (point, reach) in points {
        let mut fx = accepted_feedback();
        reach(&mut fx);
        let written = shown(&form(&fx, "wendy"), "D-02");
        edit(&mut fx, "Which colour?", "Which paint?");
        for (number, status) in stands(&fx) {
            let revoked = (number, point) == (2, "revoked");
            let wanted = if revoked {
                AnswerStatus::Revoked
            } else {
                AnswerStatus::Outdated
            };
            assert_eq!(status, wanted, "{point}: JD-1-{number}");
        }
        assert!(waiting(&fx).contains(&"D-01".to_owned()), "{point}");
        let open = form(&fx, "wendy");
        assert!(!open.locked, "{point}");
        assert_eq!(open.accepted, None, "{point}");
        assert_eq!(fixed(&open), [], "{point}");
        assert_eq!(shown(&open, "D-01").from, AnswerFrom::Previous, "{point}");
        assert_eq!(shown(&open, "D-02"), written, "{point}");
        read_back(&mut fx);
        // All of it can change now, and none of it is an accepted answer.
        answer(&mut fx, "wendy", &[("D-01", "Green"), ("D-02", "Here")]);
        let id = try_send(&mut fx, "wendy", false).unwrap();
        let number = id.parse::<CommentId>().unwrap().number();
        assert_eq!(accepted_before(&fx, number), [], "{point}");
        accept(&mut fx, &id).unwrap();
        assert!(form(&fx, "wendy").locked, "{point}");
    }
}

/// An accepted set that a changed question outdated is replaced as any other
/// is, at once: what newer answers leave open waits.
#[test]
fn newer_answers_replace_outdated_accepted_ones_at_once() {
    let mut fx = standing_as(AnswerStatus::Accepted);
    edit(&mut fx, "Which colour?", "Which paint?");
    answer(&mut fx, "wendy", &[("D-01", "Red"), ("D-02", "")]);
    try_send(&mut fx, "wendy", true).unwrap();
    let sets = fx.store.answer_sets("JD-1").unwrap();
    assert_eq!(
        (sets[0].status, sets[0].newer),
        (AnswerStatus::Outdated, Some(2))
    );
    assert_eq!(waiting(&fx), ["D-02", "item/S-1"]);
}

#[test]
fn a_question_that_becomes_needed_reopens_the_form_and_nothing_else() {
    let mut fx = standing_as(AnswerStatus::Accepted);
    assert!(form(&fx, "wendy").locked);
    assert_eq!(waiting(&fx), ["item/S-1"]);
    edit(&mut fx, "ua:D-04 yesno", "ua:D-04 yesno required");
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Accepted);
    assert_eq!(waiting(&fx), ["D-04", "item/S-1"]);
    let open = form(&fx, "wendy");
    assert!(!open.locked);
    assert_eq!(fixed(&open), [("D-02", "JD-1-1")]);
    // Optional again, or taken out, it asks nothing more.
    edit(&mut fx, "ua:D-04 yesno required", "ua:D-04 yesno");
    assert!(form(&fx, "wendy").locked);

    // A question that changed and changed back is the one they answered.
    edit(&mut fx, "Which colour?", "Which paint?");
    submit(&mut fx, "wendy");
    edit(&mut fx, "Which paint?", "Which colour?");
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Accepted);
    assert_eq!(status(&fx, "JD-1-2"), AnswerStatus::Outdated);
    let form = form(&fx, "wendy");
    assert!(form.locked);
    assert_eq!(
        (form.base, form.status),
        (1, Some(AnswerStatus::Accepted)),
        "the answers that stand are shown"
    );
}

#[test]
fn accepted_feedback_that_only_comments_stays_until_the_answers_are_accepted() {
    let mut fx = asking();
    let page = page(&fx, None);
    save_on(
        &mut fx,
        "wendy",
        page,
        &[change("D-02", None, "Which count?")],
    )
    .unwrap();
    try_send(&mut fx, "wendy", true).unwrap();
    accept(&mut fx, "JD-1-1").unwrap();
    let open = form(&fx, "wendy");
    assert!(!open.locked);
    assert_eq!((open.accepted, fixed(&open)), (Some(1), vec![]));
    submit(&mut fx, "wendy");
    assert_eq!(
        stands(&fx),
        [(1, AnswerStatus::Accepted), (2, AnswerStatus::Submitted)]
    );
    // Another person's answers are their own.
    submit(&mut fx, "carl");
    accept(&mut fx, "JD-1-3").unwrap();
    assert_eq!(status(&fx, "JD-1-1"), AnswerStatus::Accepted);
    assert_eq!(status(&fx, "JD-1-2"), AnswerStatus::Submitted);
}

#[test]
fn an_accept_or_a_return_keeps_what_is_not_sent() {
    for respond_with in [AnswersResponse::Accept, AnswersResponse::Return("Which?")] {
        let mut fx = asking();
        answer(&mut fx, "wendy", &[("D-01", "Red")]);
        try_send(&mut fx, "wendy", true).unwrap();
        answer(&mut fx, "wendy", &[("D-01", "Green"), ("D-02", "There")]);
        respond(&mut fx, "JD-1-1", respond_with).unwrap();
        assert_eq!(state(&fx).2, 2, "{respond_with:?}");
        if respond_with == AnswersResponse::Accept {
            // The accepted answer stands; the other one can be sent.
            let open = form(&fx, "wendy");
            assert_eq!(shown(&open, "D-01").answer, "Red");
            assert_eq!(shown(&open, "D-02").answer, "There");
            // A changed question brings back what was not sent either.
            edit(&mut fx, "Red,Green", "Red,Green,Pink");
        } else {
            revoke(&mut fx, "wendy", "JD-1-1").unwrap();
        }
        let open = form(&fx, "wendy");
        assert_eq!(shown(&open, "D-01").answer, "Green", "{respond_with:?}");
        assert_eq!(shown(&open, "D-02").answer, "There", "{respond_with:?}");
    }
}

#[test]
fn a_question_waits_until_a_set_that_counts_answers_it() {
    let mut fx = asking();
    assert_eq!(waiting(&fx), ["D-01", "D-02", "D-03", "D-04", "item/S-1"]);
    // Two people: either's answers do.
    let wendys = submit(&mut fx, "wendy");
    assert_eq!(waiting(&fx), ["item/S-1"]);
    let carls = submit(&mut fx, "carl");
    revoke(&mut fx, "wendy", &wendys).unwrap();
    assert_eq!(waiting(&fx), ["item/S-1"]);
    revoke(&mut fx, "carl", &carls).unwrap();
    assert_eq!(waiting(&fx).len(), 5);

    // Feedback answers what is not needed, and says what it left open.
    answer(&mut fx, "wendy", &[("D-01", "Red"), ("D-02", "")]);
    let feedback = try_send(&mut fx, "wendy", true).unwrap();
    let waits = fx.store.questions_waiting("JD-1").unwrap();
    let open: Vec<_> = waits
        .questions
        .iter()
        .map(|q| (q.id.as_str(), q.left_open))
        .collect();
    assert_eq!(open, [("D-02", true), ("S-1", false)]);
    // A returned set waits for its person, and still answers.
    give_back(&mut fx, &feedback).unwrap();
    let waits = fx.store.questions_waiting("JD-1").unwrap();
    assert_eq!((waits.questions.len(), waits.returned), (2, vec![3]));
    // Replaced by that person's newer one, neither counts any more.
    submit(&mut fx, "carl");
    let by = person(&fx, "wendy");
    fx.store.revoke_answers(&by, &feedback).unwrap();
    submit(&mut fx, "wendy");
    let waits = fx.store.questions_waiting("JD-1").unwrap();
    assert_eq!((waits.questions.len(), waits.returned), (1, vec![]));

    // Only the question that changed waits again.
    edit(&mut fx, "Which colour?", "Which paint?");
    assert_eq!(waiting(&fx), ["D-01", "item/S-1"]);
}

/// The Board's list: the live documents of its projects that wait, and are
/// not closed, from the index alone.
#[test]
fn the_documents_that_wait_are_counted_without_reading_them() {
    fn waits(fx: &Fixture, projects: &[&str], closed: &[&str]) -> Vec<(String, usize)> {
        let owned = |all: &[&str]| all.iter().map(|&s| s.to_owned()).collect::<Vec<_>>();
        let found = fx.store.documents_waiting(&owned(projects), &owned(closed));
        let found = found.unwrap().into_iter();
        found.map(|(id, w)| (id, w.questions.len())).collect()
    }
    let mut fx = asking();
    create(&mut fx, "Quiet", "Which? No marker, no question.\n");
    create(&mut fx, "Over", COLOUR);
    fx.store.archive(&actor(), "JD-3", "Over.").unwrap();
    let one = |n: usize| vec![("JD-1".to_owned(), n)];
    // Its files are not read.
    let folder = fx.paths.home.join("joedocs/plans");
    let aside = fx.paths.home.join("aside");
    std::fs::rename(&folder, &aside).unwrap();
    assert_eq!(waits(&fx, &["joedocs"], &["done"]), one(5));
    assert_eq!(waits(&fx, &["joedocs"], &["done", "draft"]), []);
    assert_eq!(waits(&fx, &["other"], &[]), []);
    assert_eq!(waits(&fx, &[], &[]), []);
    std::fs::rename(&aside, &folder).unwrap();
    // One that waits for nothing is left out; a returned set is not nothing.
    let set = submit(&mut fx, "wendy");
    submit_item(&mut fx, "item");
    assert_eq!(waits(&fx, &["joedocs"], &[]), []);
    give_back(&mut fx, &set).unwrap();
    assert_eq!(waits(&fx, &["joedocs"], &[]), one(0));
}

#[test]
fn a_set_is_not_edited_and_only_removed_when_it_says_nothing() {
    for status in ALL {
        let mut fx = standing_as(status);
        let by = person(&fx, "wendy");
        let alice = person(&fx, "alice");
        for who in [&by, &alice, &agent()] {
            let error = refused(&mut fx, |fx| fx.store.edit_comment(who, "JD-1-1", "Other."));
            assert!(invalid(&error, "comment_id"), "{status}: {error:?}");
        }
        let remove = |fx: &mut Fixture| fx.store.remove_comment(&alice, "JD-1-1", "Old.");
        if [AnswerStatus::Revoked, AnswerStatus::Outdated].contains(&status) {
            let before = db::answer_sets_of(&fx.store.conn, "JD-1").unwrap();
            remove(&mut fx).unwrap();
            assert_eq!(stands(&fx), []);
            let removed = db::answer_sets_of(&fx.store.conn, "JD-1").unwrap();
            assert!(
                removed[0].removed && removed[0].row.answers.is_empty(),
                "{status}"
            );
            // The next form does not open with what was removed.
            assert_eq!(shown(&form(&fx, "wendy"), "D-02").from, AnswerFrom::Nothing);
            fx.store.restore_comment(&alice, "JD-1-1").unwrap();
            assert_eq!(db::answer_sets_of(&fx.store.conn, "JD-1").unwrap(), before);
            assert_eq!(self::status(&fx, "JD-1-1"), status);
        } else {
            let error = refused(&mut fx, remove);
            assert!(conflicts(&error, Some(status)), "{status}: {error:?}");
        }
    }
    // Accepted answers stay when a question changes later.
    let mut fx = standing_as(AnswerStatus::Accepted);
    edit(&mut fx, "Which colour?", "Which paint?");
    let alice = person(&fx, "alice");
    let error = refused(&mut fx, |fx| {
        fx.store.remove_comment(&alice, "JD-1-1", "Old.")
    });
    assert!(conflicts(&error, Some(AnswerStatus::Outdated)), "{error:?}");
}

/// A document with a set in every state, answered with text that YAML and
/// Markdown could take for their own.
fn in_every_state() -> Fixture {
    let mut fx = asking();
    let nasty = [
        "30",
        "yes",
        "null",
        "~",
        "---",
        "a: b",
        "- a",
        "# b",
        "\"q\"",
        "'s'",
        "<!-- x -->",
        " led and trailed ",
        "one\r\ntwo\n\n---\nthree\n",
        "\ttab",
        "{a}",
        "é ☃ 🦀",
        "|",
        "2026-12-30",
    ];
    let mut at = 0;
    for who in ["wendy", "carl", "alice", "wendy", "carl"] {
        let page = page(&fx, None);
        let text = nasty[at..].join("\n") + nasty[at];
        let comment = nasty[at + 1].to_owned();
        let changes = [
            change("D-02", Some(nasty[at + 2]), &comment),
            change("D-01", Some(&text), nasty[at]),
        ];
        save_on(&mut fx, who, page, &changes).unwrap();
        let id = try_send(&mut fx, who, at == 3).unwrap();
        fx.clock.advance(60);
        match at {
            0 => drop(revoke(&mut fx, who, &id).unwrap()),
            3 => {
                respond(&mut fx, &id, AnswersResponse::Return(&text)).unwrap();
                fx.clock.advance(60);
                respond(&mut fx, &id, AnswersResponse::Return("- why?\n")).unwrap();
                revoke(&mut fx, who, &id).unwrap();
            }
            6 => drop(accept(&mut fx, &id).unwrap()),
            9 => drop(give_back(&mut fx, &id).unwrap()),
            _ => {}
        }
        at += 3;
    }
    fx
}

#[test]
fn reindex_and_check_read_the_answers_back_from_the_vault() {
    let mut fx = in_every_state();
    fx.store
        .archive_file(&actor(), "JD-1", "item", None, None)
        .unwrap();
    let sets = db::answer_sets_of(&fx.store.conn, "JD-1").unwrap();
    assert_eq!(sets.len(), 5);
    let questions = db::questions_of(&fx.store.conn, "JD-1").unwrap();
    let before = (stands(&fx), fx.store.last_answers("JD-1").unwrap());
    assert_eq!(before.1, 7);
    fx.store.reindex().unwrap();
    assert_eq!(db::answer_sets_of(&fx.store.conn, "JD-1").unwrap(), sets);
    assert_eq!(db::questions_of(&fx.store.conn, "JD-1").unwrap(), questions);
    assert_eq!(
        (stands(&fx), fx.store.last_answers("JD-1").unwrap()),
        before
    );
    assert_eq!(fx.store.check().unwrap().problems(), 0);

    // Unsent answers are in the database only, and a reindex keeps them.
    let mut fx = asking();
    answer(&mut fx, "wendy", &[("D-01", "Red")]);
    fx.store.reindex().unwrap();
    assert_eq!(shown(&form(&fx, "wendy"), "D-01").answer, "Red");

    // A removed set comes back without its answers, and they with it.
    let mut fx = standing_as(AnswerStatus::Revoked);
    let alice = person(&fx, "alice");
    fx.store.remove_comment(&alice, "JD-1-1", "Old.").unwrap();
    let removed = db::answer_sets_of(&fx.store.conn, "JD-1").unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(db::answer_sets_of(&fx.store.conn, "JD-1").unwrap(), removed);
    fx.store.restore_comment(&alice, "JD-1-1").unwrap();
    assert_eq!(stands(&fx), [(1, AnswerStatus::Revoked)]);
}

#[test]
fn a_set_changed_by_hand_is_found_and_nothing_is_written_over_it() {
    let mut fx = standing_as(AnswerStatus::Submitted);
    let path = format!("{COMMENTS}/1.md");
    let text = read(&fx, &path).replace("On the icon", "On the page");
    fs::write(fx.paths.home.join(&path), text).unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(report.drifted, [("JD-1".to_owned(), path)]);
    let error = refused(&mut fx, |fx| accept(fx, "JD-1-1"));
    assert!(matches!(error, Error::Integrity { .. }), "{error:?}");
    let error = refused(&mut fx, |fx| revoke(fx, "wendy", "JD-1-1"));
    assert!(matches!(error, Error::Integrity { .. }), "{error:?}");
}

#[test]
fn a_backup_brings_the_answers_back() {
    let fx = in_every_state();
    let dir = tempfile::tempdir().unwrap();
    let store = restored(&fx, dir.path());
    let sets = |store: &Store| db::answer_sets_of(&store.conn, "JD-1").unwrap();
    assert_eq!(sets(&store), sets(&fx.store));
    assert_eq!(store.last_answers("JD-1").unwrap(), 7);
    assert_eq!(store.check().unwrap().problems(), 0);
}

/// JD-179 AMD01-AC-10: sending and returning leave room for an accept and a
/// revoke, which are never refused for their size.
#[test]
fn answers_leave_room_for_what_comes_after_them() {
    let size =
        |fx: &Fixture, number: u64| read(fx, &format!("{COMMENTS}/{number}.md")).len() as u64;
    let limited = |fx: &mut Fixture, max: u64| fx.store.settings.max_document_bytes = max;
    let too_large = |error: &Error, size: u64, limit: u64| {
        let says = error.to_string();
        assert!(says.contains(&format!("would be {size} bytes")), "{says}");
        assert!(says.contains(&format!("limit of {limit} ")), "{says}");
    };
    let mut fx = asking();
    submit(&mut fx, "wendy");
    let sent = size(&fx, 1);

    let mut fx = asking();
    answer(&mut fx, "wendy", &[("D-02", "On the icon")]);
    limited(&mut fx, sent + 1024 - 1);
    let error = refused(&mut fx, |fx| try_send(fx, "wendy", false));
    too_large(&error, sent, sent - 1);
    limited(&mut fx, sent + 1024);
    try_send(&mut fx, "wendy", false).unwrap();

    // Letters of two bytes count twice.
    let before = read(&fx, &format!("{COMMENTS}/1.md"));
    let asked = "é".repeat(900);
    let error = refused(&mut fx, |fx| {
        respond(fx, "JD-1-1", AnswersResponse::Return(&asked))
    });
    let says = error.to_string();
    assert!(says.contains(&format!("limit of {sent} ")), "{says}");
    assert_eq!(read(&fx, &format!("{COMMENTS}/1.md")), before);
    limited(&mut fx, sent + 1024 + 2 * 900 + 200);
    respond(&mut fx, "JD-1-1", AnswersResponse::Return(&asked)).unwrap();
    let max = size(&fx, 1) + 1024;
    limited(&mut fx, max);
    accept(&mut fx, "JD-1-1").unwrap();
    assert!((max - 1023..=max).contains(&size(&fx, 1)), "{max}");
    assert_eq!(fx.store.check().unwrap().problems(), 0);

    // Whatever the limit is by then.
    limited(&mut fx, 1 << 20);
    submit(&mut fx, "carl");
    submit(&mut fx, "alice");
    limited(&mut fx, 1);
    accept(&mut fx, "JD-1-2").unwrap();
    revoke(&mut fx, "alice", "JD-1-3").unwrap();
}

/// JD-179 AMD01-AC-11: sets accepted within one second, or after the clock
/// was set back, stand in the order they were accepted.
#[test]
fn accepted_sets_stand_in_the_order_they_were_accepted() {
    let mut fx = asking();
    for who in ["wendy", "carl", "alice"] {
        submit(&mut fx, who);
    }
    let first = accept(&mut fx, "JD-1-2").unwrap().at;
    let second = accept(&mut fx, "JD-1-1").unwrap().at;
    fx.clock.advance(-3_600);
    let third = accept(&mut fx, "JD-1-3").unwrap().at;
    assert_eq!(first, "2026-10-26T07:35:20.000Z");
    assert_eq!(second, "2026-10-26T07:35:20.001Z");
    assert_eq!(third, "2026-10-26T07:35:20.002Z");
    let accepted = |fx: &Fixture| -> Vec<String> {
        let sets = fx.store.answer_sets("JD-1").unwrap();
        let at = sets.into_iter().map(|set| set.set.row.accepted.unwrap().at);
        at.collect()
    };
    assert_eq!(accepted(&fx), [second, first, third]);
    read_back(&mut fx);
    // The same call again says when it was.
    let again = accept(&mut fx, "JD-1-1").unwrap().at;
    assert_eq!(again, "2026-10-26T07:35:20.001Z");
}

#[test]
fn a_set_is_one_commit_and_its_comment_reads_well() {
    let mut fx = asking();
    let at = page(&fx, None);
    let changes = [
        change(
            "D-01",
            Some("Teal\n\n- not a list <!-- hidden -->"),
            "Like *the* logo.",
        ),
        change("D-04", Some("no"), ""),
    ];
    save_on(&mut fx, "wendy", at, &changes).unwrap();
    let commits = git_for(&fx.paths).log().unwrap().len();
    let revision = fx.store.document_info("JD-1").unwrap().revision;
    let id = try_send(&mut fx, "wendy", true).unwrap();
    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 1);
    assert_eq!(fx.store.document_info("JD-1").unwrap().revision, revision);
    let file = read(&fx, &format!("{COMMENTS}/1.md"));
    let parsed = front_matter::parse(&file).unwrap();
    let body = "**Feedback on the questions of JD-1, revision 2:** 2 answered, 1 not confirmed, 1 left open.

- [D-01](/admin/documents/JD-1#q-D-01) Which colour?
  - **Answer:** Teal

    \\- not a list \\<!-- hidden --\\>
  - **Comment:** Like \\*the\\* logo.

- [D-02](/admin/documents/JD-1#q-D-02) Where should the count be shown?
  - Not answered, and needed.

- [D-03](/admin/documents/JD-1#q-D-03) How many days are kept?
  - **Suggestion, not confirmed:** 30

- [D-04](/admin/documents/JD-1#q-D-04) Build it now?
  - **Answer:** No
";
    assert_eq!(parsed.body.trim_end(), body.trim_end());
    fx.clock.advance(60);
    give_back(&mut fx, &id).unwrap();
    accept(&mut fx, &id).unwrap();
    let after = read(&fx, &format!("{COMMENTS}/1.md"));
    let parsed_after = front_matter::parse(&after).unwrap();
    assert_eq!(parsed_after.body, parsed.body);
    let keys: Vec<&str> = parsed_after.fields.keys().map(String::as_str).collect();
    let mut order = COMMENT_KEYS.iter();
    assert!(
        keys.iter().all(|key| order.any(|known| known == key)),
        "{keys:?}"
    );
    let get = |key: &str| parsed_after.fields[key].clone();
    assert_eq!(get("answered_as"), "feedback");
    assert_eq!(get("answered_role"), "writer");
    assert_eq!(get("answered_revision"), 2);
    assert_eq!(get("accepted_by_key"), "k1");
    assert_eq!(get("returned_question"), "Which icon?");
    let log = git_for(&fx.paths).log().unwrap();
    let last = log.last().unwrap();
    assert_eq!(last.subject, "Accepted the answers in JD-1-1");
    assert_eq!(last.trailer("JoeDocs-Comment"), Some("JD-1-1"));
    assert_eq!(last.trailer("JoeDocs-Comment-Action"), Some("accept"));
}

/// JD-179 AMD01-REQ-07: nothing a person types is read as Markdown in the
/// comment's text, and ordinary text stays as easy to read there.
#[test]
fn what_a_person_types_is_escaped_in_the_comment() {
    let typed = [
        ("50% of 3 (or 4)", "50% of 3 (or 4)"),
        ("Use %%draft%% only", "Use \\%\\%draft\\%\\% only"),
        ("[[a link]] ((JD-1))", "\\[\\[a link\\]\\] \\(\\(JD-1))"),
        ("*a* _b_ `c` ~~d~~", "\\*a\\* \\_b\\_ \\`c\\` \\~\\~d\\~\\~"),
        ("a = b, ==c== $d$", "a = b, \\=\\=c\\=\\= \\$d\\$"),
        (
            "<b> &amp; \\ #x a|b ^c",
            "\\<b\\> \\&amp; \\\\ \\#x a\\|b \\^c",
        ),
        (
            "- a - b\n+ c\n> d\n===",
            "\\- a - b\n    \\+ c\n    \\> d\n    \\=\\=\\=",
        ),
        ("1. a\n23) b\n4 c", "1\\. a\n    23\\) b\n    4 c"),
        ("a\n\n      far in", "a\n\n    far in"),
        (
            "https://a.b/c_d?e=1&f#g h_i",
            "https://a.b/c_d?e=1&f#g h\\_i",
        ),
        (
            "https://a.b/%%c%% (https://d_e)",
            "https://a.b/\\%\\%c\\%\\% (https://d\\_e)",
        ),
    ];
    let mut fx = asking();
    let mut number = 0;
    for (said, written) in typed {
        answer(&mut fx, "wendy", &[("D-01", said)]);
        let id = try_send(&mut fx, "wendy", true).unwrap();
        number += 1;
        let file = read(&fx, &format!("{COMMENTS}/{number}.md"));
        assert!(
            file.contains(&format!("\n  - **Answer:** {written}\n")),
            "{file}"
        );
        revoke(&mut fx, "wendy", &id).unwrap();
    }
}

/// What changed in JD-1 since `at`, for changes at most `seconds` old.
fn changes(fx: &Fixture, at: Position, seconds: Option<u64>) -> Changes {
    let followed = Followed {
        at,
        reviews: Vec::new(),
    };
    let max_age = seconds.map(std::time::Duration::from_secs);
    fx.store
        .changes_since(&[followed], max_age, &|_| true)
        .unwrap()
}

/// The answers reported of JD-1, by comment.
fn reported(answer: &Changes) -> Vec<(u64, AnswerStatus)> {
    let of = |change: &DocumentChange| change.answers.clone();
    let made = answer.changes.first().map(of).unwrap_or_default();
    made.iter().map(|made| (made.number, made.status)).collect()
}

/// AC-13: sent and revoked count from their own number, each set once; an
/// accept or a return is no change; and a position without the number, as
/// one of 0.7.9, reports none.
#[test]
fn answers_count_from_their_own_number() {
    use AnswerStatus::{Feedback, Revoked, Submitted};
    let mut fx = asking();
    answer(&mut fx, "wendy", &[("D-02", "Below")]);
    let first = submit(&mut fx, "wendy");
    answer(&mut fx, "carl", &[("D-01", "Red")]);
    try_send(&mut fx, "carl", true).unwrap();
    give_back(&mut fx, &first).unwrap();
    revoke(&mut fx, "wendy", &first).unwrap();
    answer(&mut fx, "alice", &[("D-02", "Above")]);
    let third = submit(&mut fx, "alice");
    accept(&mut fx, &third).unwrap();
    assert_eq!(fx.store.last_answers("JD-1").unwrap(), 4);

    let known = |last_answers| Position {
        document_id: "JD-1".into(),
        revision: Some(2),
        last_comment: Some(3),
        last_approval: Some(0),
        last_answers,
    };
    for (last_answers, expected) in [
        (Some(0), vec![(2, Feedback), (1, Revoked), (3, Submitted)]),
        (Some(1), vec![(2, Feedback), (1, Revoked), (3, Submitted)]),
        (Some(2), vec![(1, Revoked), (3, Submitted)]),
        (Some(3), vec![(3, Submitted)]),
        (Some(4), vec![]),
        (None, vec![]),
    ] {
        let answer = changes(&fx, known(last_answers), None);
        assert_eq!(reported(&answer), expected, "{last_answers:?}");
        assert_eq!(answer.documents[0].now.at, known(Some(4)));
    }
    let answer = changes(&fx, known(Some(5)), None);
    assert_eq!(answer.ahead, ["JD-1"]);

    // Those of a removed comment are not reported, as the comment is not.
    let ops = Actor::new("ops", "joedocs-cli");
    fx.store.remove_comment(&ops, &first, "wrong").unwrap();
    let answer = changes(&fx, known(Some(0)), None);
    assert_eq!(reported(&answer), [(2, Feedback), (3, Submitted)]);
}

#[test]
fn reported_answers_are_cut_and_aged_as_comments_are() {
    use AnswerStatus::{Revoked, Submitted};
    let mut fx = asking();
    let known = || Position {
        document_id: "JD-1".into(),
        revision: Some(2),
        last_comment: Some(0),
        last_approval: Some(0),
        last_answers: Some(0),
    };
    for _ in 0..=MAX_LISTED_CHANGES {
        answer(&mut fx, "wendy", &[("D-02", "Below")]);
        let id = submit(&mut fx, "wendy");
        revoke(&mut fx, "wendy", &id).unwrap();
    }
    let most = MAX_LISTED_CHANGES as u64;
    let answer_given = changes(&fx, known(), None);
    assert!(answer_given.changes[0].more_answers);
    let expected: Vec<_> = (2..=most + 1).map(|n| (n, Revoked)).collect();
    assert_eq!(reported(&answer_given), expected);

    // One sent and one revoked since; the one revoked was sent before.
    answer(&mut fx, "wendy", &[("D-02", "Below")]);
    let before = submit(&mut fx, "wendy");
    fx.clock.advance(600);
    revoke(&mut fx, "wendy", &before).unwrap();
    answer(&mut fx, "wendy", &[("D-02", "Above")]);
    let last = submit(&mut fx, "wendy");
    let recent = changes(&fx, known(), Some(300));
    assert!(recent.passed_over);
    let expected = [(most + 2, Revoked), (most + 3, Submitted)];
    assert_eq!(reported(&recent), expected);
    assert!(!recent.changes[0].more_answers);
    let newest = crate::clock::format_timestamp(fx.clock.now());
    assert_eq!(recent.changes[0].at(), Some(newest.as_str()));

    // A revoke that is too old is passed over too.
    revoke(&mut fx, "wendy", &last).unwrap();
    fx.clock.advance(600);
    let none = changes(&fx, known(), Some(300));
    assert!(none.passed_over);
    assert_eq!(none.changes, []);
}
