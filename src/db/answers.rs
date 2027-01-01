//! Queries for the questions documents ask and the answers to them (JD-179
//! D-09, D-13): `questions`, `answer_sets`, `unsent_answers` and each
//! document's `last_answers_seq`.

use jiff::Timestamp;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension as _, Row, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::document::questions::{self, Kind};

/// A question as it was put to a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "AskedKeys", into = "AskedKeys")]
pub struct Asked {
    /// Its own Markdown.
    pub text: String,
    /// What it takes as an answer.
    pub kind: Kind,
    /// What its links to documents and files led to then, in order; empty
    /// for one that led nowhere.
    pub links: Vec<String>,
}

/// [`Asked`] as it is stored.
#[derive(Serialize, Deserialize)]
struct AskedKeys {
    question: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    links: Vec<String>,
}

impl From<Asked> for AskedKeys {
    fn from(asked: Asked) -> Self {
        Self {
            question: asked.text,
            kind: asked.kind.name().to_owned(),
            choices: asked.kind.choices().map(<[String]>::to_vec),
            links: asked.links,
        }
    }
}

impl TryFrom<AskedKeys> for Asked {
    type Error = String;

    fn try_from(keys: AskedKeys) -> Result<Self, String> {
        let kind = Kind::named(&keys.kind, keys.choices.unwrap_or_default());
        Ok(Self {
            text: keys.question,
            kind: kind.ok_or_else(|| format!("no kind of question is called \"{}\"", keys.kind))?,
            links: keys.links,
        })
    }
}

/// An answer, with the question it was given to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Given {
    /// The answer.
    pub answer: String,
    /// The question.
    #[serde(flatten)]
    pub asked: Asked,
    /// The document's revision that asked it.
    pub revision: u64,
}

/// What a sent set says to one question of its file, which it holds as it
/// was asked. The same in the comment's front matter and in the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentAnswer {
    /// The question's ID.
    pub id: String,
    /// The question.
    #[serde(flatten)]
    pub asked: Asked,
    /// Whether it had to be answered.
    pub required: bool,
    /// The answer it suggested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// The answer; none when the question was left open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Whether the person gave or confirmed that answer: else it is the
    /// suggestion, or [`SentAnswer::previous`].
    pub confirmed: bool,
    /// Their comment on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Their answer from before the question changed, when they did not
    /// look at it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Given>,
    /// The comment (`JD-5-2`) of the earlier set in which an agent accepted
    /// this answer: the person finished that set with this one, and could
    /// not change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_in: Option<String>,
}

impl SentAnswer {
    /// Whether the person said this to the question: an answer that they gave
    /// or confirmed, or none on purpose. None on purpose also holds when the
    /// question changed since and they did not look again, so that nobody
    /// takes the suggestion for an answer (JD-179 AMD03-D-02).
    #[must_use]
    pub fn is_theirs(&self) -> bool {
        let before = self.previous.as_ref();
        self.confirmed
            || self.answer.is_none() && before.is_some_and(|given| given.answer.trim().is_empty())
    }
}

/// A question a live file asks now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionRow {
    /// The file's path; `None` for the main file.
    pub file: Option<String>,
    /// The question's ID.
    pub id: String,
    /// What it takes as an answer.
    pub kind: Kind,
    /// The suggested answer.
    pub suggestion: Option<String>,
    /// Whether it must be answered.
    pub required: bool,
    /// Its own Markdown.
    pub text: String,
}

/// Who did something to a set, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    /// When.
    pub at: String,
    /// The name, of a key or a user.
    pub by: String,
    /// The API key's ID.
    pub key: Option<String>,
}

impl Signed {
    /// `at` as a time, which orders accepted sets; the earliest one there is
    /// for text that is no time.
    #[must_use]
    pub fn time(&self) -> Timestamp {
        self.at.parse().unwrap_or(Timestamp::MIN)
    }
}

/// A set of answers someone sent: what its comment's row does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerSetRow {
    /// The row ID of its comment.
    pub comment: i64,
    /// The file answered, as it was called at `revision`; `None` for the
    /// main file.
    pub file: Option<String>,
    /// The document's revision that was answered.
    pub revision: u64,
    /// Whether it was sent as feedback, with needed questions left open.
    pub feedback: bool,
    /// What the person was on the project then.
    pub role: String,
    /// What it says to each question; none while its comment is removed.
    pub answers: Vec<SentAnswer>,
    /// Its position among the sets sent and revoked.
    pub sent_seq: u64,
    /// Its acceptance.
    pub accepted: Option<Signed>,
    /// The last time it was returned, and the question it came with.
    pub returned: Option<(Signed, String)>,
    /// Its revocation, and that one's position.
    pub revoked: Option<(Signed, u64)>,
}

/// An [`AnswerSetRow`] with the parts of its comment's row that say whose
/// it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerSet {
    /// The comment's number.
    pub number: u64,
    /// The name of the person who sent it.
    pub author: String,
    /// Their user ID.
    pub user: Option<String>,
    /// Whether the comment is removed.
    pub removed: bool,
    /// When it was sent (UTC).
    pub sent_at: String,
    /// The set.
    pub row: AnswerSetRow,
}

/// What a user has answered, or said on an answer, and not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsentRow {
    /// The file, as it was called at `revision`; `None` for the main file.
    pub file: Option<String>,
    /// The question's ID.
    pub question: String,
    /// The document's revision when it was saved.
    pub revision: u64,
    /// The number of the person's last set for the file then; 0 for none.
    pub base: u64,
    /// When they gave it, in milliseconds since 1970.
    pub given_at: i64,
    /// Their comment on it.
    pub comment: String,
    /// The answer; `None` when only the comment is new.
    pub given: Option<Given>,
}

fn json_in(index: usize, text: &str) -> impl FnOnce(serde_json::Error) -> rusqlite::Error {
    let shown: String = text.chars().take(40).collect();
    move |error| {
        let error = format!("{error} in \"{shown}\"");
        rusqlite::Error::FromSqlConversionFailure(index, Type::Text, error.into())
    }
}

/// Column `index`, which holds JSON or nothing.
fn json<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = row.get(index)?;
    text.map(|text| serde_json::from_str(&text).map_err(json_in(index, &text)))
        .transpose()
}

fn to_json<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

/// Replaces the questions of the main file of `document_id`, or of its
/// sub-file `file_id`, with those `body` asks.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn index_questions(
    conn: &Connection,
    document_id: &str,
    file_id: Option<i64>,
    body: &str,
) -> rusqlite::Result<()> {
    match file_id {
        Some(file) => unindex_file_questions(conn, file)?,
        None => unindex_main_questions(conn, document_id)?,
    }
    let found = questions::read(body).questions;
    if found.is_empty() {
        return Ok(());
    }
    let mut insert = conn.prepare(
        "INSERT INTO questions (document_id, file_id, question_id, kind, choices, suggestion,
             required, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for question in found {
        insert.execute(params![
            document_id,
            file_id,
            question.id,
            question.kind.name(),
            question
                .kind
                .choices()
                .map(|all| to_json(&all))
                .transpose()?,
            question.suggestion,
            question.required,
            question.text,
        ])?;
    }
    Ok(())
}

/// Removes the questions of the main file of `document_id`.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn unindex_main_questions(conn: &Connection, document_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM questions WHERE document_id = ?1 AND file_id IS NULL",
        [document_id],
    )?;
    Ok(())
}

/// Removes the questions of sub-file `file_id`.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn unindex_file_questions(conn: &Connection, file_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM questions WHERE file_id = ?1", [file_id])?;
    Ok(())
}

/// The questions the files of `document_id` ask now: the main file's first,
/// then by path, each file's in order.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn questions_of(conn: &Connection, document_id: &str) -> rusqlite::Result<Vec<QuestionRow>> {
    let mut statement = conn.prepare(
        "SELECT f.path, q.question_id, q.kind, q.choices, q.suggestion, q.required, q.text
         FROM questions q LEFT JOIN document_files f ON f.id = q.file_id
         WHERE q.document_id = ?1 ORDER BY f.path, q.id",
    )?;
    let rows = statement.query_map([document_id], |row| {
        let kind: String = row.get(2)?;
        let kind = Kind::named(&kind, json(row, 3)?.unwrap_or_default())
            .ok_or_else(|| rusqlite::Error::InvalidColumnType(2, kind, Type::Text))?;
        Ok(QuestionRow {
            file: row.get(0)?,
            id: row.get(1)?,
            kind,
            suggestion: row.get(4)?,
            required: row.get(5)?,
            text: row.get(6)?,
        })
    })?;
    rows.collect()
}

/// The live documents a file of which asks a question: each one's ID,
/// project and status.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn documents_with_questions(
    conn: &Connection,
) -> rusqlite::Result<Vec<(String, String, String)>> {
    let mut statement = conn.prepare(
        "SELECT d.id, p.name, d.status
         FROM documents d JOIN projects p ON p.id = d.project_id
         WHERE d.archived_at IS NULL AND d.id IN (SELECT document_id FROM questions)
         ORDER BY d.id",
    )?;
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect()
}

/// Adds the set `row`, whose comment is stored already.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn insert_answer_set(
    conn: &Connection,
    row: &AnswerSetRow,
    removed: bool,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO answer_sets (comment_id, file, revision, feedback, role, sent_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            row.comment,
            row.file,
            row.revision,
            row.feedback,
            row.role,
            row.sent_seq,
        ],
    )?;
    set_answers(conn, row.comment, (!removed).then_some(&row.answers))?;
    save_answer_set(conn, row)
}

/// Saves what happened to the set `row` after it was sent.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn save_answer_set(conn: &Connection, row: &AnswerSetRow) -> rusqlite::Result<()> {
    let accepted = row.accepted.as_ref();
    let returned = row.returned.as_ref();
    let revoked = row.revoked.as_ref();
    conn.execute(
        "UPDATE answer_sets SET accepted_at = ?2, accepted_by = ?3, accepted_by_key = ?4,
             returned_at = ?5, returned_by = ?6, returned_by_key = ?7, returned_question = ?8,
             revoked_at = ?9, revoked_by = ?10, revoked_seq = ?11
         WHERE comment_id = ?1",
        params![
            row.comment,
            accepted.map(|signed| &signed.at),
            accepted.map(|signed| &signed.by),
            accepted.map(|signed| &signed.key),
            returned.map(|(signed, _)| &signed.at),
            returned.map(|(signed, _)| &signed.by),
            returned.map(|(signed, _)| &signed.key),
            returned.map(|(_, question)| question),
            revoked.map(|(signed, _)| &signed.at),
            revoked.map(|(signed, _)| &signed.by),
            revoked.map(|(_, seq)| seq),
        ],
    )?;
    Ok(())
}

/// Puts back the answers of the set of comment row `comment`, or, with
/// `None`, takes them out, as when the comment is removed. Changes nothing
/// for a comment that is no set.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn set_answers(
    conn: &Connection,
    comment: i64,
    answers: Option<&Vec<SentAnswer>>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE answer_sets SET answers = ?2 WHERE comment_id = ?1",
        params![comment, answers.map(to_json).transpose()?],
    )?;
    Ok(())
}

fn signed(row: &Row<'_>, from: usize) -> rusqlite::Result<Option<Signed>> {
    let at: Option<String> = row.get(from)?;
    at.map(|at| {
        Ok(Signed {
            at,
            by: row.get(from + 1)?,
            key: row.get(from + 2)?,
        })
    })
    .transpose()
}

fn set_from_row(row: &Row<'_>) -> rusqlite::Result<AnswerSet> {
    let revoked: Option<String> = row.get(18)?;
    let revoked = revoked
        .map(|at| {
            let by = Signed {
                at,
                by: row.get(19)?,
                key: None,
            };
            Ok::<_, rusqlite::Error>((by, row.get(20)?))
        })
        .transpose()?;
    Ok(AnswerSet {
        number: row.get(0)?,
        author: row.get(1)?,
        user: row.get(2)?,
        removed: row.get(3)?,
        sent_at: row.get(21)?,
        row: AnswerSetRow {
            comment: row.get(4)?,
            file: row.get(5)?,
            revision: row.get(6)?,
            feedback: row.get(7)?,
            role: row.get(8)?,
            answers: json(row, 9)?.unwrap_or_default(),
            sent_seq: row.get(10)?,
            accepted: signed(row, 11)?,
            returned: signed(row, 14)?
                .map(|by| Ok::<_, rusqlite::Error>((by, row.get(17)?)))
                .transpose()?,
            revoked,
        },
    })
}

/// Every set of answers to `document_id`, those of removed comments too,
/// oldest first.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn answer_sets_of(conn: &Connection, document_id: &str) -> rusqlite::Result<Vec<AnswerSet>> {
    let mut statement = conn.prepare(
        "SELECT c.number, c.author, c.author_user, c.removed_at IS NOT NULL,
                s.comment_id, s.file, s.revision, s.feedback, s.role, s.answers, s.sent_seq,
                s.accepted_at, s.accepted_by, s.accepted_by_key,
                s.returned_at, s.returned_by, s.returned_by_key, s.returned_question,
                s.revoked_at, s.revoked_by, s.revoked_seq, c.created_at
         FROM answer_sets s JOIN comments c ON c.id = s.comment_id
         WHERE c.document_id = ?1 ORDER BY c.number",
    )?;
    statement.query_map([document_id], set_from_row)?.collect()
}

/// How many times answers to `document_id` were sent or revoked.
///
/// # Errors
///
/// Returns SQLite errors, and `QueryReturnedNoRows` for no such document.
pub fn last_answers_seq(conn: &Connection, document_id: &str) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT last_answers_seq FROM documents WHERE id = ?1",
        [document_id],
        |row| row.get(0),
    )
}

/// Records `seq` as [`last_answers_seq`] of `document_id`.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn set_last_answers_seq(
    conn: &Connection,
    document_id: &str,
    seq: u64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE documents SET last_answers_seq = ?2 WHERE id = ?1",
        params![document_id, seq],
    )?;
    Ok(())
}

/// What `user_id` has not sent yet of `document_id`, all its files.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn unsent_answers(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
) -> rusqlite::Result<Vec<UnsentRow>> {
    let mut statement = conn.prepare(
        "SELECT file, question_id, revision, base, given_at, comment, given
         FROM unsent_answers WHERE user_id = ?1 AND document_id = ?2",
    )?;
    let rows = statement.query_map([user_id, document_id], |row| {
        let file: String = row.get(0)?;
        Ok(UnsentRow {
            file: (!file.is_empty()).then_some(file),
            question: row.get(1)?,
            revision: row.get(2)?,
            base: row.get(3)?,
            given_at: row.get(4)?,
            comment: row.get(5)?,
            given: json(row, 6)?,
        })
    })?;
    rows.collect()
}

/// Makes `rows` all that `user_id` has not sent yet of `document_id`.
///
/// # Errors
///
/// Returns SQLite errors, one of them for two rows of one question of one
/// file.
pub fn set_unsent_answers(
    conn: &Connection,
    (user_id, document_id): (&str, &str),
    rows: &[UnsentRow],
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM unsent_answers WHERE user_id = ?1 AND document_id = ?2",
        [user_id, document_id],
    )?;
    let mut insert = conn.prepare(
        "INSERT INTO unsent_answers (user_id, document_id, file, question_id,
             revision, base, given_at, comment, given)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for row in rows {
        insert.execute(params![
            user_id,
            document_id,
            row.file.as_deref().unwrap_or_default(),
            row.question,
            row.revision,
            row.base,
            row.given_at,
            row.comment,
            row.given.as_ref().map(to_json).transpose()?,
        ])?;
    }
    Ok(())
}

/// Forgets what anyone has not sent of `document_id`.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn clear_unsent_of_document(conn: &Connection, document_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM unsent_answers WHERE document_id = ?1",
        [document_id],
    )?;
    Ok(())
}

/// Forgets what `user_id` has not sent, of every document.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn clear_unsent_of_user(conn: &Connection, user_id: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM unsent_answers WHERE user_id = ?1", [user_id])?;
    Ok(())
}

/// Whether comment row `comment` holds a set of answers.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn is_answer_set(conn: &Connection, comment: i64) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT comment_id FROM answer_sets WHERE comment_id = ?1",
            [comment],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}
