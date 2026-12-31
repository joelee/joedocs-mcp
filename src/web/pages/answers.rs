//! The routes that answer a document's questions (JD-179 REQ-04, REQ-05):
//! a person's form, saving each answer as it is given, sending them
//! together, and revoking what was sent. All but revoking are for the
//! page's script, and answer in JSON.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::users::user_of;
use super::{actor, answering, link, refused_with_link};
use crate::store::{
    AnswerChange, AnswerForm, AnswerFrom, AnswerPage, AnswerStatus, AnsweredFile, EarlierAnswer,
    FormQuestion, SaveAnswers, SendAnswers, Store,
};
use crate::web::{AnswersRoute, Session, WebError, WebRequest, WebState, redirect};

/// Runs `route` on document `id`. The caller has checked that the person
/// may comment on it.
pub(crate) fn page(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
    route: AnswersRoute,
) -> Result<Response, WebError> {
    match route {
        AnswersRoute::Form => form(store, state, request, session, id),
        AnswersRoute::Save => save(store, state, request, session, id),
        AnswersRoute::Submit => send(store, state, request, session, id, false),
        AnswersRoute::Feedback => send(store, state, request, session, id, true),
        AnswersRoute::Revoke(number) => revoke(store, session, id, number),
    }
}

/// `GET /admin/documents/{id}/answers`, with `file` for a file other than
/// the main one: the person's form as it is now. With `revision`, it is that
/// of the file that was called `file` then, wherever it is now.
fn form(
    store: &Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let revision = match request.query("revision") {
        Some(revision) => whole(revision, "revision")?,
        None => {
            store
                .document_info(id)
                .map_err(|e| WebError::from_store(&e))?
                .revision
        }
    };
    let page = AnswerPage {
        document_id: id,
        file: request.query("file").filter(|file| !file.is_empty()),
        revision,
    };
    let form = store
        .answer_form(&user.id, &page)
        .map_err(|e| WebError::from_store(&e))?;
    let parts = answering::parts(store, state, session, &form)?;
    Ok(axum::Json(FormOut::of(&form, parts)).into_response())
}

/// One answer of the form field `answers`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GivenIn {
    question: String,
    /// Left out when only the comment changed.
    #[serde(default)]
    answer: Option<String>,
    #[serde(default)]
    comment: String,
    /// When it was given, in milliseconds by the server's clock, which the
    /// form tells (`now`): browsers' own differ (AMD01-D-06).
    at: i64,
    /// `data-links` of the question's form then, as it is (AMD02-D-04);
    /// left out for a question without links.
    #[serde(default)]
    links: Option<String>,
}

/// `POST /admin/documents/{id}/answers` with `file`, the `revision` the
/// page shows, `base` of its form and `answers`, a JSON list: keeps them
/// for the person, and gives back the form.
fn save(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let given: Vec<GivenIn> = serde_json::from_str(request.form("answers").unwrap_or_default())
        .map_err(|_| invalid("answers must be a JSON list of question, answer, comment and at"))?;
    let save = SaveAnswers {
        page: page_of(request, id)?,
        base: number_of(request, "base")?,
        changes: given
            .into_iter()
            .map(|given| AnswerChange {
                question: given.question,
                answer: given.answer,
                comment: given.comment,
                at: given.at,
                links: given
                    .links
                    .and_then(|links| serde_json::from_str(&links).ok()),
            })
            .collect(),
    };
    let form = store
        .save_answers(&actor(session).with_user(&user.id), &save)
        .map_err(|e| WebError::from_store(&e))?;
    let parts = answering::parts(store, state, session, &form)?;
    Ok(axum::Json(FormOut::of(&form, parts)).into_response())
}

/// `POST /admin/documents/{id}/answers/submit` and `/feedback`, with
/// `file`, `revision`, and `state` of the form the check showed: sends the
/// answers as a comment, and gives back its ID and the form.
fn send(
    store: &mut Store,
    state: &WebState,
    request: &WebRequest,
    session: &Session,
    id: &str,
    feedback: bool,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let page = page_of(request, id)?;
    let checked = SendAnswers {
        page,
        state: request.form("state").unwrap_or_default(),
        feedback,
    };
    let sent = store
        .send_answers(&actor(session).with_user(&user.id), &checked)
        .map_err(|e| WebError::from_store(&e))?;
    let form = store
        .answer_form(&user.id, &page)
        .map_err(|e| WebError::from_store(&e))?;
    let parts = answering::parts(store, state, session, &form)?;
    Ok(axum::Json(SentOut {
        comment_id: &sent.comment_id,
        form: FormOut::of(&form, parts),
    })
    .into_response())
}

/// `POST /admin/documents/{id}/answers/{n}/revoke`: takes the person's
/// answers in comment `n` back, and shows the file they answer, where they
/// can be corrected, or the comment when that file has left the document.
fn revoke(
    store: &mut Store,
    session: &Session,
    id: &str,
    number: u64,
) -> Result<Response, WebError> {
    let user = user_of(session)?;
    let back = format!("/admin/documents/{id}/comments#c{number}");
    let revoked = store
        .revoke_answers(
            &actor(session).with_user(&user.id),
            &format!("{id}-{number}"),
        )
        .map_err(|e| refused_with_link(&e, &back, "Back to the comments"))?;
    let file = match &revoked.set.file {
        AnsweredFile::File(file) => Some(file.as_str()),
        AnsweredFile::Main => None,
        AnsweredFile::Gone(_) => {
            return Ok(redirect(&super::comments::shown_at(
                &revoked.document_id,
                "revoked",
                number,
                None,
            )));
        }
    };
    Ok(redirect(&link(
        &format!("/admin/documents/{}", revoked.document_id),
        &[("file", file), ("done", Some("revoked"))],
    )))
}

/// The file and revision a form says its page shows.
fn page_of<'a>(request: &'a WebRequest, id: &'a str) -> Result<AnswerPage<'a>, WebError> {
    Ok(AnswerPage {
        document_id: id,
        file: request.form("file").filter(|file| !file.is_empty()),
        revision: number_of(request, "revision")?,
    })
}

fn number_of(request: &WebRequest, field: &str) -> Result<u64, WebError> {
    whole(request.form(field).unwrap_or_default(), field)
}

fn whole(number: &str, field: &str) -> Result<u64, WebError> {
    number
        .parse()
        .map_err(|_| invalid(&format!("{field} must be a whole number")))
}

fn invalid(message: &str) -> WebError {
    WebError::new(StatusCode::BAD_REQUEST, "invalid_argument", message)
}

#[derive(Serialize)]
struct SentOut<'a> {
    comment_id: &'a str,
    form: FormOut<'a>,
}

/// A person's form, as the page's script gets it.
#[derive(Serialize)]
struct FormOut<'a> {
    document_id: &'a str,
    /// Null for the main file.
    file: Option<&'a str>,
    revision: u64,
    /// The number of the comment with the person's last answers, 0 for
    /// none. Saving sends it back.
    base: u64,
    /// Where those stand.
    status: Option<&'static str>,
    /// Whether they are sent, or accepted with nothing needed left open,
    /// and can only be read.
    locked: bool,
    /// Changes with anything the form shows. Sending sends it back (D-14).
    state: &'a str,
    /// The server's time, in milliseconds.
    now: i64,
    /// The questions that keep the answers from being submitted.
    open: Vec<&'a str>,
    /// Questions the person answered that the file no longer asks.
    gone: &'a [String],
    questions: Vec<QuestionOut<'a>>,
    /// The parts of the page that show all this, as HTML.
    parts: String,
}

impl<'a> FormOut<'a> {
    fn of(form: &'a AnswerForm, parts: String) -> Self {
        let locked = form.locked;
        Self {
            document_id: &form.document_id,
            file: form.file.as_deref(),
            revision: form.revision,
            base: form.base,
            status: form.status.map(AnswerStatus::as_str),
            locked,
            state: &form.state,
            now: form.now,
            open: if locked {
                Vec::new()
            } else {
                form.open().map(|q| q.question.id.as_str()).collect()
            },
            gone: &form.gone,
            questions: form.questions.iter().map(QuestionOut::of).collect(),
            parts,
        }
    }
}

#[derive(Serialize)]
struct QuestionOut<'a> {
    id: &'a str,
    /// Its Markdown, never HTML.
    text: &'a str,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    choices: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggestion: Option<&'a str>,
    required: bool,
    /// The answer filled in; empty for none.
    answer: &'a str,
    /// `own`, `previous`, `suggested` or `nothing`.
    from: &'static str,
    /// Whether the answer is none of the choices.
    other: bool,
    comment: &'a str,
    /// Whether it must be answered before the answers are submitted.
    needed: bool,
    /// The comment in which an agent accepted the answer, for one that
    /// stays as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    accepted_in: Option<&'a str>,
    /// The person's answer from before the question changed, which they
    /// have not looked at since.
    #[serde(skip_serializing_if = "Option::is_none")]
    earlier: Option<EarlierOut<'a>>,
}

impl<'a> QuestionOut<'a> {
    fn of(asked: &'a FormQuestion) -> Self {
        let FormQuestion {
            question, shown, ..
        } = asked;
        Self {
            id: &question.id,
            text: &question.text,
            kind: question.kind.name(),
            choices: question.kind.choices(),
            suggestion: question.suggestion.as_deref(),
            required: question.required,
            answer: &shown.answer,
            from: AnswerFrom::as_str(shown.from),
            other: shown.other,
            comment: &shown.comment,
            needed: asked.is_needed(),
            accepted_in: asked.accepted_in(),
            earlier: shown.earlier.as_ref().map(EarlierOut::of),
        }
    }
}

#[derive(Serialize)]
struct EarlierOut<'a> {
    answer: &'a str,
    /// The question as it was.
    text: &'a str,
    revision: u64,
    /// Whether the question still takes the answer.
    fits: bool,
    /// Whether it was one of the choices, and is no longer.
    gone: bool,
}

impl<'a> EarlierOut<'a> {
    fn of(earlier: &'a EarlierAnswer) -> Self {
        Self {
            answer: &earlier.given.answer,
            text: &earlier.given.asked.text,
            revision: earlier.given.revision,
            fits: earlier.fits,
            gone: earlier.gone,
        }
    }
}
