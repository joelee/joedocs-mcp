//! Answers to the questions of a document (JD-179 REQ-04 to REQ-06). A
//! person's answers to one file are a set, sent as a comment: its front
//! matter holds each question as it was asked and what was said to it
//! ([`SetKeys`]), its text says the same for people ([`text`]). Accepting,
//! returning and revoking a set add who and when to that front matter, in
//! one commit each, and never change the answers.
//!
//! What a person has not sent yet is theirs alone, and stays in the
//! database. Where a set stands and what a form shows is worked out in
//! [`super::answer_status`].

use std::fmt::Write as _;

use serde_json::Value;

use super::answer_status::{
    AnswerFrom, AnswerStatus, AnsweredFile, DocumentAnswers, FormQuestion, StandingSet, Waiting,
};
use super::comment_changes::{found, read_comment};
use super::comments::{
    ANSWERED_AS, ANSWERED_FILE, ANSWERED_REVISION, ANSWERED_ROLE, ANSWERS, AddedComment, Answers,
    COMMENT_KEYS, CommentId, NewComment, check_size, comment_message, comment_path, render_comment,
};
use super::documents::{live_row, parse_id, sha256};
use super::file_changes::{parse_path, require_multifile};
use super::files::is_main_name;
use super::journal::Journal;
use super::{Actor, Admin, Capability, Error, GlobalRole, Role, Roles, Store, begin_write};
use crate::db::{
    self, AnswerSet, AnswerSetRow, Asked, DocumentRow, Given, SentAnswer, Signed, UnsentRow,
};
use crate::document::front_matter::{self, Fields};
use crate::document::questions::{self, Kind, MAX_TEXT_CHARS};
use crate::history::Commit;

/// `answered_as` of a set that answers every needed question.
const AS_ANSWERS: &str = "answers";
/// `answered_as` of a set with needed questions left open.
const AS_FEEDBACK: &str = "feedback";

/// A file of a document as a page shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnswerPage<'a> {
    /// The document's ID.
    pub document_id: &'a str,
    /// The file's path; `None` for the main file.
    pub file: Option<&'a str>,
    /// The document's revision the page shows.
    pub revision: u64,
}

/// What a person answered since their answers were last saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAnswers<'a> {
    /// Where the questions stand.
    pub page: AnswerPage<'a>,
    /// [`AnswerForm::base`] of the form they answered in.
    pub base: u64,
    /// The answers.
    pub changes: Vec<AnswerChange>,
}

/// One answer to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerChange {
    /// The question's ID.
    pub question: String,
    /// The answer; empty for one that was emptied, `None` when only the
    /// comment changed and the answer still needs their word.
    pub answer: Option<String>,
    /// Their comment on it.
    pub comment: String,
    /// When they gave it, in milliseconds by the server's clock, as
    /// [`AnswerForm::now`] tells it (JD-179 AMD01-D-06). A later time than
    /// now counts as now.
    pub at: i64,
    /// What the question's links led to on the page where they gave it:
    /// [`FormQuestion::links`] of that form. When a link leads elsewhere
    /// now, or this is missing, the question counts as changed since
    /// (AMD02-D-04).
    pub links: Option<Vec<String>>,
}

/// Answers to send, as the check before sending showed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendAnswers<'a> {
    /// Where the questions stand.
    pub page: AnswerPage<'a>,
    /// [`AnswerForm::state`] of the form that was checked (JD-179 D-14).
    pub state: &'a str,
    /// Whether they are sent as feedback, with what is open left open.
    pub feedback: bool,
}

/// A person's form for the questions of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerForm {
    /// The document's ID.
    pub document_id: String,
    /// The file's path now; `None` for the main file.
    pub file: Option<String>,
    /// The file whatever it is called: the same after it is renamed, and
    /// another one for a later file at its path; empty for the main file
    /// (JD-179 AMD02-D-02).
    pub file_id: String,
    /// The document's revision.
    pub revision: u64,
    /// The number of the person's last set for the file; 0 for none.
    pub base: u64,
    /// Where that set stands; `None` for none, or a removed one.
    pub status: Option<AnswerStatus>,
    /// The number of the person's set that an agent accepted and that still
    /// stands: its answers stay as they are.
    pub accepted: Option<u64>,
    /// Whether nothing in it can change: the answers are sent, or accepted
    /// with nothing needed left open.
    pub locked: bool,
    /// The questions, and what the form shows for each.
    pub questions: Vec<FormQuestion>,
    /// The IDs of questions the person answered that the file no longer
    /// asks.
    pub gone: Vec<String>,
    /// Whether the person can send it as feedback: it tells the agent
    /// something that it has not accepted yet (JD-179 AMD03-D-03).
    pub says_something: bool,
    /// Changes with anything the person sees in the form.
    pub state: String,
    /// The server's time, in milliseconds.
    pub now: i64,
}

impl AnswerForm {
    /// The questions that keep the answers from being submitted: needed and
    /// open, or changed and not looked at.
    pub fn open(&self) -> impl Iterator<Item = &FormQuestion> {
        self.questions
            .iter()
            .filter(|question| question.is_needed() || question.needs_a_look())
    }

    fn stated(mut self) -> Self {
        let questions: Vec<Value> = self
            .questions
            .iter()
            .map(|asked| {
                let FormQuestion {
                    question,
                    shown,
                    links,
                    ..
                } = asked;
                let earlier = shown.earlier.as_ref().map(|earlier| &earlier.given);
                serde_json::json!([
                    question.id,
                    question.text,
                    question.kind.name(),
                    question.kind.choices(),
                    question.suggestion,
                    question.required,
                    links,
                    shown.answer,
                    shown.from.as_str(),
                    shown.comment,
                    earlier,
                    asked.accepted_in(),
                ])
            })
            .collect();
        let shown = serde_json::json!([
            self.document_id,
            self.file,
            self.base,
            self.status.map(AnswerStatus::as_str),
            self.accepted,
            questions,
        ]);
        let hash = sha256(shown.to_string().as_bytes());
        self.state = hash.iter().fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        });
        self
    }
}

/// What an agent says to a set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswersResponse<'a> {
    /// It works with the answers from now on.
    Accept,
    /// It has a question about them first.
    Return(&'a str),
}

/// A set after someone accepted, returned or revoked it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedAnswers {
    /// The comment's ID.
    pub comment_id: String,
    /// The document's ID.
    pub document_id: String,
    /// When, as RFC 3339 text: the first time, for an accept repeated.
    pub at: String,
    /// The set, and where it stands now.
    pub set: StandingSet,
}

/// What happens to a set after it was sent.
#[derive(Debug, Clone, Copy)]
enum SetAction<'a> {
    Respond(AnswersResponse<'a>),
    Revoke,
}

impl SetAction<'_> {
    /// The comment action of its commit.
    fn name(self) -> &'static str {
        match self {
            Self::Respond(AnswersResponse::Accept) => "accept",
            Self::Respond(AnswersResponse::Return(_)) => "return",
            Self::Revoke => "revoke",
        }
    }

    /// `accepted`, `returned` or `revoked`.
    fn done(self) -> &'static str {
        match self {
            Self::Respond(AnswersResponse::Accept) => "accepted",
            Self::Respond(AnswersResponse::Return(_)) => "returned",
            Self::Revoke => "revoked",
        }
    }
}

/// A set about to be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NewSet<'a> {
    pub(super) row: &'a AnswerSetRow,
    /// The ID of the person who sends it.
    pub(super) user: &'a str,
    /// The person's unsent answers that do not go into it: those for the
    /// document's other files.
    pub(super) unsent: &'a [UnsentRow],
}

impl NewSet<'_> {
    /// The front matter keys of its comment.
    pub(super) fn keys(self) -> Result<Vec<(&'static str, Value)>, Error> {
        let AnswerSetRow {
            file,
            revision,
            feedback,
            role,
            answers,
            ..
        } = self.row;
        let sent_as = if *feedback { AS_FEEDBACK } else { AS_ANSWERS };
        let answers = serde_json::to_value(answers)
            .map_err(|error| Error::invalid("answers", error.to_string()))?;
        let mut keys: Vec<(&'static str, Value)> = Vec::new();
        if let Some(file) = file {
            keys.push((ANSWERED_FILE, file.as_str().into()));
        }
        keys.push((ANSWERED_REVISION, (*revision).into()));
        keys.push((ANSWERED_AS, sent_as.into()));
        keys.push((ANSWERED_ROLE, role.as_str().into()));
        keys.push((ANSWERS, answers));
        Ok(keys)
    }

    /// Indexes it as the set of comment row `comment` of `document`, and
    /// forgets the unsent answers that went into it.
    pub(super) fn insert(
        self,
        conn: &db::Connection,
        document: &str,
        comment: i64,
    ) -> Result<(), Error> {
        let row = AnswerSetRow {
            comment,
            ..self.row.clone()
        };
        db::insert_answer_set(conn, &row, false)?;
        db::set_last_answers_seq(conn, document, row.sent_seq)?;
        db::set_unsent_answers(conn, (self.user, document), self.unsent)?;
        Ok(())
    }
}

/// The set a comment file with the front matter `fields` holds, if it holds
/// one, or what is wrong with it. Its comment and its positions are the
/// caller's to fill in.
pub(super) fn set_in(fields: &Fields) -> Result<Option<AnswerSetRow>, String> {
    let Some(answers) = fields.get(ANSWERS) else {
        return Ok(None);
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_owned);
    let needed = |key: &str| text(key).ok_or_else(|| format!("{ANSWERS} without {key}"));
    let signed = |done: &str| -> Result<Option<Signed>, String> {
        text(&format!("{done}_at"))
            .map(|at| {
                Ok(Signed {
                    at,
                    by: needed(&format!("{done}_by"))?,
                    key: text(&format!("{done}_by_key")),
                })
            })
            .transpose()
    };
    let answers: Vec<SentAnswer> =
        serde_json::from_value(answers.clone()).map_err(|error| format!("{ANSWERS}: {error}"))?;
    let returned = signed("returned")?
        .map(|by| Ok::<_, String>((by, needed("returned_question")?)))
        .transpose()?;
    Ok(Some(AnswerSetRow {
        comment: 0,
        file: text(ANSWERED_FILE),
        revision: fields
            .get(ANSWERED_REVISION)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("{ANSWERS} without {ANSWERED_REVISION}"))?,
        feedback: match needed(ANSWERED_AS)?.as_str() {
            AS_ANSWERS => false,
            AS_FEEDBACK => true,
            other => return Err(format!("{ANSWERED_AS} is \"{other}\"")),
        },
        role: needed(ANSWERED_ROLE)?,
        answers,
        sent_seq: 0,
        accepted: signed("accepted")?,
        returned,
        revoked: signed("revoked")?.map(|by| (by, 0)),
    }))
}

/// Where a page shows question `id` of `file` of document `document`.
#[must_use]
pub fn question_address(document: &str, file: Option<&str>, id: &str) -> String {
    let mut address = format!("/admin/documents/{document}");
    if let Some(file) = file {
        address.push_str("?file=");
        address.extend(form_urlencoded::byte_serialize(file.as_bytes()));
    }
    address.push_str("#q-");
    address.push_str(id);
    address
}

/// The first paragraph of `question` on one line.
fn first_paragraph(question: &str) -> String {
    let lines = question.lines().skip_while(|line| line.trim().is_empty());
    let first: Vec<&str> = lines.take_while(|line| !line.trim().is_empty()).collect();
    let line = first.join(" ");
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .join(" ")
        .trim_start_matches(['#', '>', ' '])
        .to_owned()
}

/// Question `id`, which asks `asked`, on one line of Markdown, with a link
/// to `address`; without one it is no longer asked.
fn question_line(id: &str, address: Option<&str>, asked: &str) -> String {
    let label = id.replace('_', "\\_");
    let asked = first_paragraph(asked);
    match address {
        Some(address) => format!("[{label}]({address}) {asked}"),
        None => format!("{label} (no longer asked) {asked}"),
    }
}

/// Whether `word` is a web address that is safe to leave as it is, so that
/// it stays a link.
fn is_address(word: &str) -> bool {
    let rest = word
        .strip_prefix("https://")
        .or_else(|| word.strip_prefix("http://"));
    let read = |c: char| "\\`*[]<>|$^~".contains(c);
    rest.is_some_and(|rest| {
        !rest.contains(read) && !["%%", "((", "=="].iter().any(|s| rest.contains(s))
    })
}

/// Writes `line`, a person's, to `out` with every sign escaped that Markdown
/// or Obsidian would read.
fn escape(out: &mut String, line: &str) {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    for word in line.split_inclusive(char::is_whitespace) {
        if is_address(word.trim_end()) {
            out.push_str(word);
            continue;
        }
        let start = word.as_ptr() as usize - line.as_ptr() as usize;
        let mut before = None;
        let mut signs = word.char_indices().peekable();
        while let Some((at, sign)) = signs.next() {
            let twice = before == Some(sign) || signs.peek().is_some_and(|(_, next)| *next == sign);
            let read = match sign {
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' | '$' | '#' | '|'
                | '^' => true,
                '%' | '=' | '(' if twice => true,
                // What makes a list or a heading of a line.
                '-' | '+' | '=' => start + at == 0,
                '.' | ')' => digits > 0 && start + at == digits,
                _ => false,
            };
            if read {
                out.push('\\');
            }
            out.push(sign);
            before = Some(sign);
        }
    }
}

/// `text`, a person's, as part of a list item: shown as they wrote it
/// (JD-179 AMD01-REQ-07), its lines after the first indented.
fn in_item(text: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.trim().lines().enumerate() {
        let line = line.trim();
        if i > 0 {
            out.push('\n');
            if !line.is_empty() {
                out.push_str("    ");
            }
        }
        escape(&mut out, line);
    }
    out
}

/// An answer to a question of `kind`, for people.
fn said(kind: &Kind, answer: &str) -> String {
    match (kind, answer) {
        (Kind::YesNo, "yes") => "Yes".to_owned(),
        (Kind::YesNo, "no") => "No".to_owned(),
        _ => answer.to_owned(),
    }
}

/// One thing a set says to a question, for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidLine {
    /// What `text` is; none when these are not the person's words.
    pub label: Option<String>,
    /// The text.
    pub text: String,
}

impl SaidLine {
    fn of(label: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            label: Some(label.into()),
            text: text.into(),
        }
    }
}

/// What `answer` says to its question: the answer, what became of an earlier
/// one, and the comment.
#[must_use]
pub fn said_lines(answer: &SentAnswer) -> Vec<SaidLine> {
    let kind = &answer.asked.kind;
    let mut lines = Vec::new();
    match &answer.answer {
        Some(given) if answer.confirmed => {
            let before = answer.accepted_in.as_ref();
            let before = before.map_or_else(String::new, |id| format!(", accepted in {id}"));
            lines.push(SaidLine::of(format!("Answer{before}"), said(kind, given)));
        }
        Some(given) => {
            let from = match AnswerFrom::sent(answer) {
                AnswerFrom::Previous => "Answer from before the question changed",
                _ => "Suggestion",
            };
            lines.push(SaidLine::of(
                format!("{from}, not confirmed"),
                said(kind, given),
            ));
        }
        None => {
            let needed = if answer.required { ", and needed" } else { "" };
            lines.push(SaidLine {
                label: None,
                text: format!("Not answered{needed}."),
            });
            let previous = answer.previous.as_ref();
            if let Some(previous) = previous.filter(|given| !given.answer.trim().is_empty()) {
                let before = said(&previous.asked.kind, &previous.answer);
                lines.push(SaidLine::of("Answer before the question changed", before));
            }
        }
    }
    if let Some(comment) = &answer.comment {
        lines.push(SaidLine::of("Comment", comment));
    }
    lines
}

/// What `set` is, of the file at `file` of document `id`, and how many
/// questions it answers.
#[must_use]
pub fn set_opening(id: &str, file: Option<&str>, set: &AnswerSetRow) -> (String, String) {
    let name = file.map_or_else(|| id.to_owned(), |file| format!("{file} of {id}"));
    let what = if set.feedback {
        "Feedback on"
    } else {
        "Answers to"
    };
    let accepted = set.answers.iter().filter(|a| a.accepted_in.is_some());
    let accepted = accepted.count();
    let given = set.answers.iter().filter(|a| a.answer.is_some());
    let confirmed = given.clone().filter(|a| a.confirmed).count();
    let unconfirmed = given.count() - confirmed;
    let open = set.answers.len() - confirmed - unconfirmed;
    let mut counts = format!("{} answered", confirmed - accepted);
    for (count, words) in [
        (accepted, "accepted before"),
        (unconfirmed, "not confirmed"),
        (open, "left open"),
    ] {
        if count > 0 {
            let _ = write!(counts, ", {count} {words}");
        }
    }
    let what = format!("{what} the questions of {name}, revision {}", set.revision);
    (what, counts)
}

impl StandingSet {
    /// The question of `answer`, one of the set's, on one line of Markdown,
    /// with a link to it in document `id` as it is now.
    #[must_use]
    pub fn question_line(&self, id: &str, answer: &SentAnswer) -> String {
        let address = match &self.file {
            _ if !self.asked.contains(&answer.id) => None,
            AnsweredFile::Main => Some(question_address(id, None, &answer.id)),
            AnsweredFile::File(file) => Some(question_address(id, Some(file), &answer.id)),
            AnsweredFile::Gone(_) => None,
        };
        question_line(&answer.id, address.as_deref(), &answer.asked.text)
    }
}

/// The text of the comment that holds `set`, of document `id` (JD-179
/// D-10): for people, never read back.
fn text(id: &str, set: &AnswerSetRow) -> String {
    let file = set.file.as_deref();
    let (what, counts) = set_opening(id, file, set);
    let mut out = format!("**{what}:** {counts}.\n");
    for answer in &set.answers {
        let address = question_address(id, file, &answer.id);
        let question = question_line(&answer.id, Some(&address), &answer.asked.text);
        let _ = write!(out, "\n- {question}\n");
        for line in said_lines(answer) {
            let _ = match line.label {
                Some(label) => writeln!(out, "  - **{label}:** {}", in_item(&line.text)),
                None => writeln!(out, "  - {}", line.text),
            };
        }
    }
    out
}

/// Refuses `text`, of question `id`, when it is too long.
fn check_length(id: &str, what: &str, text: &str) -> Result<(), Error> {
    let chars = text.chars().count();
    if chars <= MAX_TEXT_CHARS {
        return Ok(());
    }
    Err(Error::invalid(
        "answers",
        format!("the {what} {id} has {chars} characters, and {MAX_TEXT_CHARS} is the most"),
    ))
}

fn nothing_there(row: &DocumentRow, file: &str) -> Error {
    Error::FileNotFound {
        id: row.id.clone(),
        file: file.to_owned(),
        at: String::new(),
    }
}

/// A page's file as its document has it now.
struct Located<'a> {
    all: DocumentAnswers<'a>,
    /// Its path now; `None` for the main file.
    file: Option<String>,
}

impl Located<'_> {
    fn row(&self) -> &DocumentRow {
        &self.all.row
    }
}

/// A person's form, with what it was made of.
struct Opened {
    form: AnswerForm,
    /// Their unsent answers for the file, those that no longer count too.
    unsent: Vec<UnsentRow>,
    /// Those for the document's other files.
    others: Vec<UnsentRow>,
}

impl Store {
    /// Every question and set of the live document `row`.
    fn located(&self, page: &AnswerPage<'_>) -> Result<Located<'_>, Error> {
        let row = live_row(&self.conn, &parse_id(page.document_id)?)?;
        require_multifile(&row, "document_id")?;
        if page.revision == 0 || page.revision > row.revision {
            return Err(Error::invalid(
                "revision",
                format!("{} has no revision {}", row.id, page.revision),
            ));
        }
        let file = page.file.filter(|file| !is_main_name(&row, file));
        let path = file
            .map(|file| parse_path(&row, file, "file"))
            .transpose()?
            .map(|path| path.as_str());
        let all = DocumentAnswers::of(self, row)?;
        let file = match all.place(path.as_deref(), page.revision) {
            AnsweredFile::Main => None,
            AnsweredFile::File(now) => Some(now),
            AnsweredFile::Gone(path) => return Err(nothing_there(&all.row, &path)),
        };
        Ok(Located { all, file })
    }

    /// The roles of the user `id`; none for one that is gone.
    fn roles_of(&self, id: &str) -> Result<Roles, Error> {
        match db::find_user_by_id(&self.conn, id)? {
            Some(user) => self.roles(&Admin::User(user)),
            None => Ok(Roles::new(GlobalRole::NoAccess, [], [])),
        }
    }

    /// The form of `user` for the file `at`.
    fn opened(&self, user: &str, at: &Located<'_>) -> Result<Opened, Error> {
        let Located { all, file } = at;
        let file = file.as_deref();
        let mut last = all.last_set(user, file);
        let mut status = match last {
            Some(set) => all.standing_of(set.number)?.map(|set| set.status),
            None => None,
        };
        let accepted = all.accepted_set(user, file)?;
        let done = accepted.filter(|set| !all.leaves_open(file, set));
        if done.is_some() && !status.is_some_and(AnswerStatus::is_pending) {
            // What the agent accepted answers all it needs, whatever came
            // after it and is over.
            (last, status) = (done, Some(AnswerStatus::Accepted));
        }
        let locked = match status {
            Some(AnswerStatus::Submitted | AnswerStatus::Returned) => true,
            Some(AnswerStatus::Accepted) => done.is_some(),
            _ => false,
        };
        let base = last.map_or(0, |set| set.number);
        let rows = db::unsent_answers(&self.conn, user, &all.row.id)?;
        let (unsent, others) = all.of_file(rows, file);
        // What was kept before the last set went into it, or was replaced
        // by it.
        let count: Vec<UnsentRow> = unsent
            .iter()
            .filter(|row| row.base == base && !locked)
            .cloned()
            .collect();
        let questions = if locked {
            sent_as_is(all, file, last)
        } else {
            all.shown(file, (last, accepted), &count, &self.roles_of(user)?)?
        };
        let to_send = questions
            .iter()
            .map(FormQuestion::to_send)
            .collect::<Vec<_>>();
        let form = AnswerForm {
            document_id: all.row.id.clone(),
            file: file.map(str::to_owned),
            file_id: all.file_id(file),
            revision: all.row.revision,
            base,
            status,
            accepted: accepted.map(|set| set.number),
            locked,
            says_something: !locked && !says_nothing(&to_send, accepted),
            questions,
            gone: if locked {
                Vec::new()
            } else {
                all.gone(file, last, &count)
            },
            state: String::new(),
            now: self.clock.now().as_millisecond(),
        };
        Ok(Opened {
            form: form.stated(),
            unsent,
            others,
        })
    }

    /// The form of the user `user_id` for the file `page` shows: their
    /// answers as sent while they stand, or what they can still change.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`],
    /// [`Error::FileNotFound`] for a file that is not in the document any
    /// more, [`Error::Invalid`] for a bad ID or revision, and database
    /// errors.
    pub fn answer_form(&self, user_id: &str, page: &AnswerPage<'_>) -> Result<AnswerForm, Error> {
        let at = self.located(page)?;
        Ok(self.opened(user_id, &at)?.form)
    }

    /// Whether the file of `at` still is as it was at `revision`.
    fn is_as_at(&self, at: &Located<'_>, revision: u64) -> Result<bool, Error> {
        let row = at.row();
        let changed = match &at.file {
            None => row.main_revision,
            Some(path) => {
                db::live_files(&self.conn, &row.id)?
                    .into_iter()
                    .find(|file| file.path == *path)
                    .ok_or_else(|| nothing_there(row, path))?
                    .revision
            }
        };
        Ok(changed <= revision)
    }

    /// Keeps what a person answered and has not sent, for them alone, and
    /// returns their form as it is then. Nothing is committed. An answer
    /// that is older than the one kept, which another browser saved since,
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RoleRequired`] for anyone but a signed-in person
    /// who may comment, [`Error::AnswersConflict`] when their answers are
    /// sent, when another browser sent some since or for an answer that is
    /// accepted, [`Error::Invalid`] for a
    /// question the page does not have, an answer it does not take or one
    /// that is too long, and the errors of [`Store::answer_form`]. Nothing
    /// is then kept.
    pub fn save_answers(
        &mut self,
        actor: &Actor,
        request: &SaveAnswers<'_>,
    ) -> Result<AnswerForm, Error> {
        let tx = self.conn.unchecked_transaction()?;
        let at = self.located(&request.page)?;
        let (user, _) = self.person(actor, at.row(), Capability::Comment)?;
        let Opened {
            form,
            unsent,
            others,
        } = self.opened(&user.id, &at)?;
        refuse_locked(&form)?;
        if request.base != form.base {
            return Err(Error::AnswersConflict {
                document: form.document_id.clone(),
                comment: Some(format!("{}-{}", form.document_id, form.base)),
                status: form.status,
                message: format!(
                    "you sent {}-{} from another window; reload the page",
                    form.document_id, form.base
                ),
            });
        }
        if request.changes.is_empty() {
            return Ok(form);
        }
        refuse_accepted(&form, &request.changes)?;
        let on_page = self.on_page(&request.page, &at)?;
        let roles = self.roles(&Admin::User(user.clone()))?;
        let mut rows: Vec<UnsentRow> = unsent
            .into_iter()
            .filter(|row| row.base == form.base)
            .collect();
        for change in &request.changes {
            let id = &change.question;
            let (_, asked) = on_page
                .iter()
                .find(|(known, _)| known == id)
                .ok_or_else(|| {
                    Error::invalid("answers", format!("the page has no question {id}"))
                })?;
            let mut asked = asked.clone();
            let shown = form.questions.iter().find(|q| q.question.id == *id);
            let shown = shown.filter(|q| q.question.text == asked.asked.text);
            let links = std::mem::take(&mut asked.asked.links);
            let links = shown.map_or(links, |q| q.leads_to.clone());
            asked.asked.links = at.all.links_then(change.links.as_deref(), links, &roles)?;
            keep(&mut rows, change, change.at.min(form.now), asked)?;
        }
        for row in &mut rows {
            row.file.clone_from(&at.file);
            row.revision = at.row().revision;
            row.base = form.base;
        }
        rows.extend(others);
        let rows = at.all.at_their_files(rows);
        db::set_unsent_answers(&tx, (&user.id, &form.document_id), &rows)?;
        tx.commit()?;
        Ok(self.opened(&user.id, &at)?.form)
    }

    /// What `page` asks, by ID, each question as an answer to it is kept.
    fn on_page(
        &self,
        page: &AnswerPage<'_>,
        at: &Located<'_>,
    ) -> Result<Vec<(String, Given)>, Error> {
        let row = at.row();
        let given = |id: String, text: String, kind, revision| {
            let asked = Asked {
                links: at.all.links_of(&text)?,
                text,
                kind,
            };
            let answer = String::new();
            Ok((
                id,
                Given {
                    answer,
                    asked,
                    revision,
                },
            ))
        };
        if self.is_as_at(at, page.revision)? {
            let now = at.all.questions_in(at.file.as_deref()).cloned();
            return now
                .map(|q| given(q.id, q.text, q.kind, row.revision))
                .collect();
        }
        let fetched = match page.file.filter(|file| !is_main_name(row, file)) {
            None => self.get(&row.id, Some(page.revision))?,
            Some(file) => self.get_file(&row.id, file, Some(page.revision))?,
        };
        let markdown = &fetched.markdown;
        let body = front_matter::split(markdown).map_or(markdown.as_str(), |(_, body)| body);
        let then = questions::read(body).questions.into_iter();
        then.map(|q| given(q.id, q.text, q.kind, page.revision))
            .collect()
    }

    /// Sends the answers a person checked, as a comment of theirs, in one
    /// commit. What is sent is what the check showed: when anything of it
    /// changed since, nothing is (JD-179 D-14).
    ///
    /// # Errors
    ///
    /// Returns [`Error::AnswersConflict`] when their answers are sent
    /// already or the form changed, [`Error::Invalid`] when the file asks
    /// nothing, when answers leave a needed question open or a changed one
    /// not looked at, or when feedback says nothing, the errors of
    /// [`Store::save_answers`] and those of [`Store::add_comment`].
    pub fn send_answers(
        &mut self,
        actor: &Actor,
        request: &SendAnswers<'_>,
    ) -> Result<AddedComment, Error> {
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let at = self.located(&request.page)?;
        let (user, role) = self.person(actor, at.row(), Capability::Comment)?;
        let Opened { form, others, .. } = self.opened(&user.id, &at)?;
        refuse_locked(&form)?;
        if form.state != request.state {
            return Err(Error::AnswersConflict {
                document: form.document_id,
                comment: None,
                status: form.status,
                message: "a question or an answer changed since you checked them; \
                          nothing was sent: check them again"
                    .to_owned(),
            });
        }
        if form.questions.is_empty() {
            return Err(Error::invalid("file", "asks no question"));
        }
        if !request.feedback {
            let open: Vec<&str> = form.open().map(|q| q.question.id.as_str()).collect();
            if !open.is_empty() {
                return Err(Error::invalid(
                    "answers",
                    format!(
                        "{} must be answered, or looked at again, before the answers are \
                         submitted; send them as feedback to leave that open",
                        open.join(", ")
                    ),
                ));
            }
        }
        let row = self.set_to_send(&form, role, request.feedback)?;
        if row.feedback && !form.says_something {
            let since = form.accepted.map_or_else(String::new, |number| {
                format!(" since {}-{number} was accepted", form.document_id)
            });
            return Err(Error::invalid(
                "answers",
                format!("nothing is answered yet{since}"),
            ));
        }
        let content = text(&form.document_id, &row);
        let comment = NewComment {
            document_id: &form.document_id,
            content: &content,
            reply_to: None,
        };
        let others = at.all.at_their_files(others);
        let set = NewSet {
            row: &row,
            user: &user.id,
            unsent: &others,
        };
        self.add_comment_locked(actor, &comment, Answers::Set(set))
    }

    /// The set that `form` makes, not stored yet.
    fn set_to_send(
        &self,
        form: &AnswerForm,
        role: Role,
        feedback: bool,
    ) -> Result<AnswerSetRow, Error> {
        let answers = form.questions.iter().map(FormQuestion::to_send).collect();
        Ok(AnswerSetRow {
            comment: 0,
            file: form.file.clone(),
            revision: form.revision,
            feedback,
            role: role.as_str().to_owned(),
            answers,
            sent_seq: db::last_answers_seq(&self.conn, &form.document_id)? + 1,
            accepted: None,
            returned: None,
            revoked: None,
        })
    }

    /// Accepts the set of answers in comment `comment_id`, before an agent
    /// works with it, or returns it with a question (JD-179 D-17), in one
    /// commit. The same key accepting again is told the same again.
    ///
    /// # Errors
    ///
    /// Returns [`Error::AnswersConflict`] when the set is revoked, outdated
    /// or accepted, [`Error::CommentDenied`] for an actor without an API
    /// key, [`Error::Invalid`] for a bad ID, a comment that holds no
    /// answers or an empty or too long question, [`Error::CommentNotFound`],
    /// [`Error::CommentRemoved`], [`Error::Archived`],
    /// [`Error::Integrity`], and storage errors.
    pub fn respond_to_answers(
        &mut self,
        actor: &Actor,
        comment_id: &str,
        response: AnswersResponse<'_>,
    ) -> Result<ChangedAnswers, Error> {
        if actor.key_id().is_none() {
            return Err(Error::CommentDenied(
                "answers are accepted or returned with an API key, by the agent that asked"
                    .to_owned(),
            ));
        }
        if let AnswersResponse::Return(question) = response {
            if question.trim().is_empty() {
                return Err(Error::invalid(
                    "question",
                    "say what you ask about the answers you return",
                ));
            }
            let chars = question.chars().count();
            if chars > MAX_TEXT_CHARS {
                return Err(Error::invalid(
                    "question",
                    format!("has {chars} characters, and {MAX_TEXT_CHARS} is the most"),
                ));
            }
        }
        self.change_set(actor, comment_id, SetAction::Respond(response))
    }

    /// Revokes the set of answers in comment `comment_id`, for the person
    /// who sent it, in one commit. Their form then opens with its answers.
    ///
    /// # Errors
    ///
    /// Returns [`Error::AnswersConflict`] when the set is accepted, revoked
    /// or outdated, [`Error::CommentDenied`] for anyone else,
    /// [`Error::RoleRequired`] when they may no longer comment, and the
    /// errors of [`Store::respond_to_answers`].
    pub fn revoke_answers(
        &mut self,
        actor: &Actor,
        comment_id: &str,
    ) -> Result<ChangedAnswers, Error> {
        self.change_set(actor, comment_id, SetAction::Revoke)
    }

    fn change_set(
        &mut self,
        actor: &Actor,
        comment_id: &str,
        action: SetAction<'_>,
    ) -> Result<ChangedAnswers, Error> {
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let (id, row, mut comment) = found(&self.conn, comment_id)?;
        if row.archived_at.is_some() {
            return Err(Error::Archived(row.id));
        }
        if comment.removed_at.is_some() {
            return Err(Error::CommentRemoved(id.to_string()));
        }
        let all = DocumentAnswers::of(self, row.clone())?;
        let mut set = all
            .standing_of(id.number())?
            .ok_or_else(|| Error::invalid("comment_id", format!("{id} holds no answers")))?;
        if matches!(action, SetAction::Revoke) {
            if comment.author_user.is_none() || comment.author_user.as_deref() != actor.user_id() {
                return Err(Error::CommentDenied(format!(
                    "only the person who sent {id} can revoke it"
                )));
            }
            self.person(actor, &row, Capability::Comment)?;
        }
        if let Some(at) = done_already(&set, actor, action) {
            return Ok(ChangedAnswers {
                comment_id: id.to_string(),
                document_id: row.id,
                at,
                set,
            });
        }
        refuse_action(&id, &row, &set, action)?;

        let path = comment_path(&row, id.number());
        let text = read_comment(&self.paths.home, &row, &comment, &path)?;
        let parsed = front_matter::parse(&text).map_err(|_| Error::Integrity {
            id: row.id.clone(),
            path: path.clone(),
        })?;
        let at = self.clock.now();
        let time = match action {
            SetAction::Respond(AnswersResponse::Accept) => all.accept_time(at),
            _ => crate::clock::format_timestamp(at),
        };
        let seq = db::last_answers_seq(&self.conn, &row.id)? + 1;
        apply(&mut set.set.row, actor, action, (&time, seq));
        let fields = with_actions(&parsed.fields, &set.set.row);
        let text = render_comment(&fields, parsed.body)?;
        if matches!(action, SetAction::Respond(AnswersResponse::Return(_))) {
            check_size(&text, self.settings.max_document_bytes, true)?;
        }
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&self.paths.home.join(&path), text.as_bytes())?;
        let mut subject = action.done().to_owned();
        subject[..1].make_ascii_uppercase();
        let subject = format!("{subject} the answers in {id}");
        let message = comment_message(&subject, &id.to_string(), action.name(), actor);
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        comment.content_sha256 = sha256(text.as_bytes());
        db::save_comment(&tx, &comment)?;
        db::save_answer_set(&tx, &set.set.row)?;
        if matches!(action, SetAction::Revoke) {
            db::set_last_answers_seq(&tx, &row.id, seq)?;
        }
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        set.status = match action {
            SetAction::Respond(AnswersResponse::Accept) => AnswerStatus::Accepted,
            SetAction::Respond(AnswersResponse::Return(_)) => AnswerStatus::Returned,
            SetAction::Revoke => AnswerStatus::Revoked,
        };
        Ok(ChangedAnswers {
            comment_id: id.to_string(),
            document_id: row.id,
            at: time,
            set,
        })
    }

    /// Every set of answers to document `id`, archived too, and where each
    /// stands, oldest first; those of removed comments left out.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, [`Error::NotFound`],
    /// and database errors.
    pub fn answer_sets(&self, id: &str) -> Result<Vec<StandingSet>, Error> {
        let id = parse_id(id)?.to_string();
        let row = db::get_document(&self.conn, &id)?.ok_or(Error::NotFound(id))?;
        DocumentAnswers::of(self, row)?.standing()
    }

    /// What document `id` waits for from people: its questions that no set
    /// answers, and the sets an agent returned (JD-179 D-15).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, [`Error::NotFound`],
    /// [`Error::Archived`], and database errors.
    pub fn questions_waiting(&self, id: &str) -> Result<Waiting, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        DocumentAnswers::of(self, row)?.waiting()
    }

    /// [`Store::questions_waiting`] of every live document in `projects`
    /// that waits for something and whose status is not in `closed`, by ID.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn documents_waiting(
        &self,
        projects: &[String],
        closed: &[String],
    ) -> Result<Vec<(String, Waiting)>, Error> {
        let mut waiting = Vec::new();
        for (id, project, status) in db::documents_with_questions(&self.conn)? {
            if projects.contains(&project) && !closed.contains(&status) {
                match self.questions_waiting(&id) {
                    Ok(waits) if waits == Waiting::default() => {}
                    Ok(waits) => waiting.push((id, waits)),
                    // It left meanwhile, by another process.
                    Err(Error::NotFound(_) | Error::Archived(_)) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(waiting)
    }

    /// How many times answers to document `id` were sent or revoked.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, [`Error::NotFound`],
    /// and database errors.
    pub fn last_answers(&self, id: &str) -> Result<u64, Error> {
        let id = parse_id(id)?.to_string();
        if db::get_document(&self.conn, &id)?.is_none() {
            return Err(Error::NotFound(id));
        }
        Ok(db::last_answers_seq(&self.conn, &id)?)
    }

    /// Refuses to remove the comment `id` of `row` while it holds answers
    /// that still say something (JD-179 D-12): only a revoked set goes, or
    /// an outdated one nobody accepted.
    pub(super) fn check_set_removal(&self, id: &CommentId, row: &DocumentRow) -> Result<(), Error> {
        let all = DocumentAnswers::of(self, row.clone())?;
        let Some(set) = all.standing_of(id.number())? else {
            return Ok(());
        };
        let why = match set.status {
            AnswerStatus::Revoked => return Ok(()),
            AnswerStatus::Outdated if set.set.row.accepted.is_none() => return Ok(()),
            AnswerStatus::Outdated => "were accepted, and are the record of what was decided",
            AnswerStatus::Accepted => "are accepted",
            _ => "can only be removed once they are revoked, or outdated",
        };
        Err(conflict(
            id,
            row,
            &set,
            format!("the answers in {id} {why}"),
        ))
    }
}

/// The form of answers that are sent, to read only.
fn sent_as_is(
    all: &DocumentAnswers<'_>,
    file: Option<&str>,
    last: Option<&AnswerSet>,
) -> Vec<FormQuestion> {
    let answers = last.map_or(&[][..], |set| &set.row.answers);
    all.questions_in(file)
        .map(|question| {
            let said = answers.iter().find(|said| said.id == question.id);
            FormQuestion::as_sent(question.clone(), said)
        })
        .collect()
}

fn conflict(id: &CommentId, row: &DocumentRow, set: &StandingSet, message: String) -> Error {
    Error::AnswersConflict {
        document: row.id.clone(),
        comment: Some(id.to_string()),
        status: Some(set.status),
        message,
    }
}

fn refuse_locked(form: &AnswerForm) -> Result<(), Error> {
    if !form.locked {
        return Ok(());
    }
    let id = format!("{}-{}", form.document_id, form.base);
    let message = if form.status == Some(AnswerStatus::Accepted) {
        format!("your answers in {id} are accepted, and stand until a question changes")
    } else {
        format!("your answers are sent, in {id}: revoke them to change them")
    };
    Err(Error::AnswersConflict {
        document: form.document_id.clone(),
        comment: Some(id),
        status: form.status,
        message,
    })
}

/// Refuses `changes` when one is to an answer that an agent accepted.
fn refuse_accepted(form: &AnswerForm, changes: &[AnswerChange]) -> Result<(), Error> {
    for change in changes {
        let asked = form
            .questions
            .iter()
            .find(|q| q.question.id == change.question);
        if let Some(comment) = asked.and_then(FormQuestion::accepted_in) {
            return Err(Error::AnswersConflict {
                document: form.document_id.clone(),
                comment: Some(comment.to_owned()),
                status: Some(AnswerStatus::Accepted),
                message: format!(
                    "your answer to {} in {comment} is accepted, and stands until a question \
                     changes; nothing was saved",
                    change.question
                ),
            });
        }
    }
    Ok(())
}

/// Whether feedback with `answers` tells the agent nothing: nothing at all,
/// or nothing that is not in `accepted`, which it has accepted. A blank says
/// something when it takes away what the agent would read there without it:
/// its suggestion, or an answer in `accepted` (JD-179 AMD02-D-06).
fn says_nothing(answers: &[SentAnswer], accepted: Option<&AnswerSet>) -> bool {
    answers.iter().all(|said| {
        let before = accepted.and_then(|set| set.row.answers.iter().find(|a| a.id == said.id));
        let the_same = before.is_some_and(|before| {
            (&before.answer, before.is_theirs(), &before.comment)
                == (&said.answer, said.is_theirs(), &said.comment)
        });
        let takes_away = said.suggestion.is_some() || before.is_some_and(|a| a.answer.is_some());
        let answers = said.is_theirs() && (said.answer.is_some() || takes_away);
        said.accepted_in.is_some() || the_same || !(answers || said.comment.is_some())
    })
}

/// When `actor` did `action` to `set` before, if it need not be done again:
/// a call that timed out can be repeated.
fn done_already(set: &StandingSet, actor: &Actor, action: SetAction<'_>) -> Option<String> {
    let row = &set.set.row;
    let own = |by: &Signed| by.key.as_deref() == actor.key_id();
    match (action, set.status) {
        (SetAction::Respond(AnswersResponse::Accept), AnswerStatus::Accepted) => row
            .accepted
            .as_ref()
            .filter(|by| own(by))
            .map(|by| by.at.clone()),
        (SetAction::Respond(AnswersResponse::Return(asked)), AnswerStatus::Returned) => row
            .returned
            .as_ref()
            .filter(|(by, question)| own(by) && question == asked)
            .map(|(by, _)| by.at.clone()),
        _ => None,
    }
}

/// Refuses `action` on `set` where the state diagram of JD-177 § 12 has no
/// such move.
fn refuse_action(
    id: &CommentId,
    row: &DocumentRow,
    set: &StandingSet,
    action: SetAction<'_>,
) -> Result<(), Error> {
    let done = action.done();
    let stands = match set.status {
        AnswerStatus::Submitted | AnswerStatus::Feedback | AnswerStatus::Returned => return Ok(()),
        AnswerStatus::Revoked => "they are revoked".to_owned(),
        AnswerStatus::Accepted => {
            let by = set.set.row.accepted.as_ref().map(|by| by.by.as_str());
            format!("{} accepted them", by.unwrap_or("someone"))
        }
        AnswerStatus::Outdated => match set.newer {
            Some(newer) => format!("they are outdated: {}-{newer} replaced them", row.id),
            None => format!(
                "they are outdated: {} changed or came since",
                set.changed.join(", ")
            ),
        },
    };
    let message = format!("the answers in {id} cannot be {done}: {stands}");
    Err(conflict(id, row, set, message))
}

/// Records `action` in `set`, done at `time` as position `seq`.
fn apply(set: &mut AnswerSetRow, actor: &Actor, action: SetAction<'_>, (time, seq): (&str, u64)) {
    let by = Signed {
        at: time.to_owned(),
        by: actor.name().to_owned(),
        key: actor.key_id().map(str::to_owned),
    };
    match action {
        SetAction::Respond(AnswersResponse::Accept) => set.accepted = Some(by),
        SetAction::Respond(AnswersResponse::Return(question)) => {
            set.returned = Some((by, question.to_owned()));
        }
        SetAction::Revoke => set.revoked = Some((by, seq)),
    }
}

/// The front matter `fields` of a comment with what happened to its `set`,
/// in the order comment files are written.
fn with_actions(fields: &Fields, set: &AnswerSetRow) -> Fields {
    let mut fields = fields.clone();
    let mut sign = |done: &str, by: Option<&Signed>| {
        let Some(by) = by else { return };
        fields.insert(format!("{done}_at"), by.at.as_str().into());
        fields.insert(format!("{done}_by"), by.by.as_str().into());
        match &by.key {
            Some(key) => fields.insert(format!("{done}_by_key"), key.as_str().into()),
            None => fields.shift_remove(&format!("{done}_by_key")),
        };
    };
    sign("accepted", set.accepted.as_ref());
    sign("returned", set.returned.as_ref().map(|(by, _)| by));
    sign("revoked", set.revoked.as_ref().map(|(by, _)| by));
    if let Some((_, question)) = &set.returned {
        fields.insert("returned_question".into(), question.as_str().into());
    }
    let place = |key: &str| COMMENT_KEYS.iter().position(|known| *known == key);
    fields.sort_by(|a, _, b, _| place(a).cmp(&place(b)));
    fields
}

/// Puts `change`, given at `at` to the question `asked`, into `rows`.
fn keep(
    rows: &mut Vec<UnsentRow>,
    change: &AnswerChange,
    at: i64,
    asked: Given,
) -> Result<(), Error> {
    let id = &change.question;
    check_length(id, "comment on", &change.comment)?;
    let given = match &change.answer {
        None => None,
        Some(answer) => {
            check_length(id, "answer to", answer)?;
            let kind = &asked.asked.kind;
            let answer = match kind {
                Kind::Number | Kind::YesNo => answer.trim(),
                Kind::Text | Kind::Select { .. } => answer,
            };
            if !answer.trim().is_empty() && !kind.takes(answer) {
                let shown: String = answer.chars().take(100).collect();
                return Err(Error::invalid(
                    "answers",
                    format!("{id} does not take \"{shown}\""),
                ));
            }
            Some(Given {
                answer: answer.to_owned(),
                ..asked
            })
        }
    };
    let old = rows.iter().position(|row| row.question == *id);
    if old.is_some_and(|old| rows[old].given_at > at) {
        return Ok(());
    }
    let given = given.or_else(|| rows[old?].given.clone());
    let row = UnsentRow {
        file: None,
        question: id.clone(),
        revision: 0,
        base: 0,
        given_at: at,
        comment: change.comment.clone(),
        given,
    };
    match old {
        Some(old) => rows[old] = row,
        None => rows.push(row),
    }
    Ok(())
}
