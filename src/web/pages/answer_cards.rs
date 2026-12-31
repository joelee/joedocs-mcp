//! What the Comments tab says of a comment that holds a person's answers
//! (JD-179 REQ-08): where they stand, in words, and which buttons it has.

use std::collections::BTreeMap;

use jiff::Timestamp;

use super::answering::Capsule;
use crate::db::Signed;
use crate::store::{
    AnswerStatus, AnsweredFile, SaidLine, StandingSet, Store, said_lines, set_opening,
};
use crate::web::WebError;
use crate::web::key_names::KeyNames;

/// Why a set stands where it does.
pub(crate) enum Why {
    /// In words.
    Says(String),
    /// An agent asks something about it.
    Asks { by: String, question: String },
    /// The same person sent a newer one.
    Replaced { id: String, number: u64 },
}

/// What a set says, built from the answers and not from its comment's text,
/// so that each is shown as it was written (JD-179 AMD01-D-08).
pub(crate) struct Said {
    /// What the set is.
    pub(crate) what: String,
    /// How many questions it answers.
    pub(crate) counts: String,
    /// Each question as HTML, with a link to it where it is asked now, and
    /// what the person said to it.
    pub(crate) questions: Vec<(String, Vec<SaidLine>)>,
}

impl Said {
    /// `render` makes HTML of Markdown, as the document's page does.
    fn of(document: &str, set: &StandingSet, render: &dyn Fn(&str) -> String) -> Self {
        let row = &set.set.row;
        let file = match &set.file {
            AnsweredFile::Main => None,
            AnsweredFile::File(file) | AnsweredFile::Gone(file) => Some(file.as_str()),
        };
        let (what, counts) = set_opening(document, file, row);
        let questions = row.answers.iter().map(|answer| {
            let question = render(&set.question_line(document, answer));
            (question, said_lines(answer))
        });
        Self {
            what,
            counts,
            questions: questions.collect(),
        }
    }
}

/// A set of answers, as its comment shows it.
pub(crate) struct Card {
    pub(crate) said: Said,
    pub(crate) capsule: Capsule,
    pub(crate) why: Why,
    /// Who had accepted it, once a question changed after.
    pub(crate) had_accepted: Option<String>,
    /// Its file, when that has left the document.
    pub(crate) gone: Option<String>,
    /// Whether the person who sent it can still revoke it.
    pub(crate) revocable: bool,
    /// Whether an admin may remove it (D-12).
    pub(crate) removable: bool,
    /// When it was accepted, while it stands at the top.
    pub(crate) pinned: Option<Timestamp>,
}

impl Card {
    fn of(document: &str, set: &StandingSet, names: &KeyNames, said: Said) -> Self {
        let row = &set.set.row;
        let name = |by: &Signed| names.author(&by.by, by.key.as_deref()).name;
        let on = |by: &Signed| format!("By {} on {}.", name(by), day(&by.at));
        let says = |words: &str| Why::Says(words.to_owned());
        let why = match set.status {
            AnswerStatus::Submitted => says("Waits for the agent."),
            AnswerStatus::Feedback => says("Not complete: some needed questions have no answer."),
            AnswerStatus::Accepted => Why::Says(row.accepted.as_ref().map(on).unwrap_or_default()),
            AnswerStatus::Returned => match &row.returned {
                Some((by, question)) => Why::Asks {
                    by: name(by),
                    question: question.clone(),
                },
                None => says(""),
            },
            AnswerStatus::Revoked => {
                let by = row.revoked.as_ref().map(|(by, _)| on(by));
                Why::Says(format!(
                    "{} The agent does not use these answers.",
                    by.unwrap_or_default()
                ))
            }
            AnswerStatus::Outdated => match set.newer {
                Some(number) => Why::Replaced {
                    id: format!("{document}-{number}"),
                    number,
                },
                None => Why::Says(format!(
                    "The questions changed since: {}.",
                    set.changed.join(", ")
                )),
            },
        };
        let outdated = set.status == AnswerStatus::Outdated;
        Self {
            said,
            capsule: Capsule::of(set.status),
            why,
            had_accepted: row.accepted.as_ref().filter(|_| outdated).map(name),
            gone: match &set.file {
                AnsweredFile::Gone(file) => Some(file.clone()),
                AnsweredFile::Main | AnsweredFile::File(_) => None,
            },
            revocable: matches!(
                set.status,
                AnswerStatus::Submitted | AnswerStatus::Feedback | AnswerStatus::Returned
            ),
            removable: set.status == AnswerStatus::Revoked || (outdated && row.accepted.is_none()),
            pinned: row
                .accepted
                .as_ref()
                .filter(|_| set.status == AnswerStatus::Accepted)
                .map(Signed::time),
        }
    }
}

/// The cards of document `id`'s sets of answers, by their comments' numbers;
/// `render` is [`Said::of`]'s.
pub(crate) fn cards(
    store: &Store,
    id: &str,
    names: &KeyNames,
    render: &dyn Fn(&str) -> String,
) -> Result<BTreeMap<u64, Card>, WebError> {
    let sets = store
        .answer_sets(id)
        .map_err(|error| WebError::from_store(&error))?;
    Ok(sets
        .iter()
        .map(|set| {
            let said = Said::of(id, set, render);
            (set.set.number, Card::of(id, set, names, said))
        })
        .collect())
}

/// The day of a timestamp.
fn day(at: &str) -> &str {
    at.get(..10).unwrap_or(at)
}
