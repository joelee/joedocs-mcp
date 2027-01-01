//! The answers to a document's questions as agents get them (JD-179 D-16,
//! D-17): the `answers` of a comment, and the parameters and result of
//! `respond_to_answers`.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use super::ToolError;
use crate::db::SentAnswer;
use crate::store::{self, AnswerFrom, AnsweredFile, AnswersResponse, ChangedAnswers, StandingSet};

/// Arguments of `respond_to_answers`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RespondToAnswersParams {
    /// The ID of the comment that holds the answers, e.g. JD-42-3.
    pub comment_id: String,
    /// `accept` before you act on the answers, or `return` when you have to
    /// ask the person something about them first.
    pub response: Response,
    /// With `return`, and only then: what you ask, in Markdown.
    #[serde(default)]
    pub question: Option<String>,
}

/// What an agent says to a person's answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// You work with them from now on: the person can no longer revoke them.
    Accept,
    /// You have a question about them.
    Return,
}

impl RespondToAnswersParams {
    /// What to say, refusing a question that does not belong to it.
    pub(super) fn response(&self) -> Result<AnswersResponse<'_>, ToolError> {
        match (self.response, self.question.as_deref()) {
            (Response::Accept, None) => Ok(AnswersResponse::Accept),
            (Response::Accept, Some(_)) => Err(store::Error::invalid(
                "question",
                "goes with return: to accept the answers, leave it out",
            )
            .into()),
            (Response::Return, question) => {
                Ok(AnswersResponse::Return(question.unwrap_or_default()))
            }
        }
    }
}

/// Result of `respond_to_answers`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RespondedOut {
    /// The comment's ID.
    pub comment_id: String,
    /// Document ID.
    pub document_id: String,
    /// `accepted` or `returned`.
    pub status: String,
    /// When (UTC): the first time, when you had done it before.
    pub at: String,
}

impl From<ChangedAnswers> for RespondedOut {
    fn from(changed: ChangedAnswers) -> Self {
        Self {
            comment_id: changed.comment_id,
            document_id: changed.document_id,
            status: changed.set.status.as_str().to_owned(),
            at: changed.at,
        }
    }
}

/// A person's answers to the questions of one file, sent together.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AnswersOut {
    /// Where they stand. `submitted`: every needed question is answered;
    /// accept them before you act on them. `feedback`: some were left open.
    /// `returned`: an agent asked something about them. `accepted`: an
    /// agent works with them. `outdated`: a question changed or is new, or
    /// the person sent newer answers. `revoked`: the person took them back.
    /// Never act on answers that are not `accepted` by you.
    pub status: String,
    /// The file that asks, by its path now, when it is not the main file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Present, and true, when that file is no longer in the document.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub file_gone: bool,
    /// The document's revision they were given to.
    pub revision: u64,
    /// What the person was on the project when they sent them: `admin`,
    /// `writer` or `comment_only`. Written by the server.
    pub role: String,
    /// When an agent accepted them (UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<String>,
    /// The name of the key that accepted them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<String>,
    /// When an agent last returned them (UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returned_at: Option<String>,
    /// The name of the key that returned them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returned_by: Option<String>,
    /// What it asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returned_question: Option<String>,
    /// When the person took them back (UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    /// On outdated or revoked ones: the comment with the person's newer
    /// answers to this file, e.g. JD-42-5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
    /// The IDs of questions the file asks now that it did not ask then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub new_questions: Vec<String>,
    /// Each question as it was asked, and what the person said.
    pub questions: Vec<AnsweredQuestionOut>,
}

/// Where an answer comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FromOut {
    /// The person gave it to this question, or confirmed it.
    Person,
    /// The question suggests it, and the person left it as it was.
    Suggestion,
    /// The person gave it before the question changed, and has not looked
    /// at it since. The question is open: never act on this answer.
    Earlier,
}

impl FromOut {
    fn of(said: &SentAnswer) -> Option<Self> {
        said.answer.as_ref()?;
        match AnswerFrom::sent(said) {
            AnswerFrom::Own => Some(Self::Person),
            AnswerFrom::Previous => Some(Self::Earlier),
            AnswerFrom::Suggested => Some(Self::Suggestion),
            AnswerFrom::Nothing => None,
        }
    }
}

/// A question, and what a person said to it.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AnsweredQuestionOut {
    /// Its ID in the marker, e.g. D-01.
    pub id: String,
    /// The question as it was asked, in Markdown.
    pub question: String,
    /// The answer: the choice, the person's own text, `yes` or `no`, or a
    /// number, as text. Absent when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Where that answer comes from: `person`, `suggestion`, or `earlier`,
    /// their answer from before the question changed, which nobody has
    /// confirmed for the question as it is now. Absent when there is no
    /// answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<FromOut>,
    /// The person's comment on it, which may change what the answer means.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Whether the person gave this answer to this question. True without an
    /// `answer`: they emptied it on purpose, now or before the question
    /// changed, so do not go on with your suggestion. False: `from` says
    /// what the answer is, or, without one, they did not touch the question.
    pub confirmed: bool,
    /// The comment of the person's earlier answers, such as `JD-42-3`, in
    /// which you or another agent accepted this one already: it is not new.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_in: Option<String>,
    /// Whether the file asks something else under this ID now.
    pub changed: bool,
}

impl AnswersOut {
    /// `set`, of document `id`.
    pub(super) fn of(id: &str, set: StandingSet) -> Self {
        let row = set.set.row;
        let (file, file_gone) = match set.file {
            AnsweredFile::Main => (None, false),
            AnsweredFile::File(path) => (Some(path), false),
            AnsweredFile::Gone(path) => (Some(path), true),
        };
        let changed = set.changed;
        let asked = |id: &String| row.answers.iter().any(|said| said.id == *id);
        let (returned, returned_question) = row.returned.unzip();
        let (returned_at, returned_by) = returned.map(|by| (by.at, by.by)).unzip();
        let (accepted_at, accepted_by) = row.accepted.map(|by| (by.at, by.by)).unzip();
        Self {
            status: set.status.as_str().to_owned(),
            file,
            file_gone,
            revision: row.revision,
            role: row.role,
            accepted_at,
            accepted_by,
            returned_at,
            returned_by,
            returned_question,
            revoked_at: row.revoked.map(|(by, _)| by.at),
            replaced_by: set.newer.map(|number| format!("{id}-{number}")),
            new_questions: changed.iter().filter(|id| !asked(id)).cloned().collect(),
            questions: row
                .answers
                .into_iter()
                .map(|said| AnsweredQuestionOut {
                    changed: changed.contains(&said.id),
                    from: FromOut::of(&said),
                    confirmed: said.is_theirs(),
                    accepted_in: said.accepted_in,
                    id: said.id,
                    question: said.asked.text,
                    answer: said.answer,
                    comment: said.comment,
                })
                .collect(),
        }
    }
}
