//! Where sent answers stand, which questions wait, and what a form opens
//! with (JD-177 § 12, JD-179 D-08, D-11, D-15), worked out in one place for
//! the page, the Board and the tools.
//!
//! What happened to a set is stored: who sent, accepted, returned or
//! revoked it. The rest follows from the questions as they are now, so a
//! set is never marked outdated: it is, while one of its questions has
//! changed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::rc::Rc;

use jiff::{SignedDuration, Timestamp};

use super::identity::FileHistory;
use super::{Error, FileMatch, Roles, Store};
use crate::clock::format_milliseconds;
use crate::db::{
    self, AnswerSet, Asked, DocumentRow, Given, QuestionRow, SentAnswer, Signed, UnsentRow,
};
use crate::document::links;
use crate::document::questions::Kind;

/// Where a set of answers stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerStatus {
    /// Sent, every needed question answered.
    Submitted,
    /// Sent with needed questions left open.
    Feedback,
    /// An agent has a question about it.
    Returned,
    /// An agent works with it.
    Accepted,
    /// A question changed or was added since, or the person sent newer
    /// answers.
    Outdated,
    /// The person took it back.
    Revoked,
}

impl AnswerStatus {
    /// Its name, as tools give it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Feedback => "feedback",
            Self::Returned => "returned",
            Self::Accepted => "accepted",
            Self::Outdated => "outdated",
            Self::Revoked => "revoked",
        }
    }

    /// Whether a set that stands so was sent and is still the person's: it
    /// is neither accepted nor over.
    pub(super) fn is_pending(self) -> bool {
        matches!(self, Self::Submitted | Self::Feedback | Self::Returned)
    }
}

impl fmt::Display for AnswerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The file a set answered, as the document has it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnsweredFile {
    /// The main file.
    Main,
    /// The file with this path.
    File(String),
    /// A file that has left the document, by its path then.
    Gone(String),
}

/// A set of answers, and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandingSet {
    /// The set.
    pub set: AnswerSet,
    /// Its status.
    pub status: AnswerStatus,
    /// The file it answered.
    pub file: AnsweredFile,
    /// The questions of that file that changed since, or are new.
    pub changed: Vec<String>,
    /// The questions that file asks now.
    pub asked: Vec<String>,
    /// The number of the set the same person sent since.
    pub newer: Option<u64>,
}

/// A question that waits for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingQuestion {
    /// Its file; `None` for the main file.
    pub file: Option<String>,
    /// Its ID.
    pub id: String,
    /// Whether someone's feedback left it open.
    pub left_open: bool,
}

/// What a document waits for from people.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waiting {
    /// The questions no set that counts has answered.
    pub questions: Vec<WaitingQuestion>,
    /// The numbers of the sets an agent returned with a question.
    pub returned: Vec<u64>,
}

/// Where the answer a form shows comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerFrom {
    /// The person gave it to this question.
    Own,
    /// They gave it to the question as it was: theirs to confirm.
    Previous,
    /// The question suggests it.
    Suggested,
    /// There is none.
    Nothing,
}

impl AnswerFrom {
    /// Where the answer of a sent set comes from. An answer to the question
    /// as it was, which the person did not look at again, is not a
    /// suggestion (JD-180 MAJ-01).
    #[must_use]
    pub fn sent(said: &SentAnswer) -> Self {
        if said.confirmed {
            Self::Own
        } else if said.answer.is_none() {
            Self::Nothing
        } else if said.previous.is_some() {
            Self::Previous
        } else {
            Self::Suggested
        }
    }

    /// Its name, as the page gives it to its script.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Previous => "previous",
            Self::Suggested => "suggested",
            Self::Nothing => "nothing",
        }
    }
}

/// An answer to a question as it was before it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlierAnswer {
    /// The answer, empty when they had taken a suggestion away, and the
    /// question.
    pub given: Given,
    /// Whether the question still takes it.
    pub fits: bool,
    /// Whether it was one of the choices, and is no longer.
    pub gone: bool,
}

/// What a form shows for a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownAnswer {
    /// The answer filled in; empty for none.
    pub answer: String,
    /// Where it comes from.
    pub from: AnswerFrom,
    /// Whether it goes under Other, being none of the choices.
    pub other: bool,
    /// The person's comment on it.
    pub comment: String,
    /// Their answer from before the question changed, to look at again.
    pub earlier: Option<EarlierAnswer>,
}

/// A question of a form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormQuestion {
    /// The question.
    pub question: QuestionRow,
    /// What the form shows for it.
    pub shown: ShownAnswer,
    /// The person's answer that an agent accepted, which stands until a
    /// question changes.
    pub accepted: Option<SentAnswer>,
    /// What its links lead to, in order, for an answer to say which ones
    /// its page showed ([`AnswerChange::links`]): empty for one that leads
    /// nowhere, or to what the person may not see.
    ///
    /// [`AnswerChange::links`]: super::AnswerChange::links
    pub links: Vec<String>,
    /// The same for what the store keeps and sends. It also names what the
    /// person may not see, so it is not for them.
    pub(super) leads_to: Vec<String>,
}

impl FormQuestion {
    /// `question` as a set that stands says it was answered: `said`.
    pub(super) fn as_sent(question: QuestionRow, said: Option<&SentAnswer>) -> Self {
        let answer = said.and_then(|said| said.answer.clone());
        let from = said.map_or(AnswerFrom::Nothing, AnswerFrom::sent);
        let answer = answer.unwrap_or_default();
        let shown = ShownAnswer {
            other: is_other(&question.kind, &answer),
            answer,
            from,
            comment: said
                .and_then(|said| said.comment.clone())
                .unwrap_or_default(),
            earlier: None,
        };
        Self {
            question,
            shown,
            accepted: said.filter(|said| said.accepted_in.is_some()).cloned(),
            links: Vec::new(),
            leads_to: Vec::new(),
        }
    }

    /// `question` with the answer `said` that an agent accepted, which a
    /// set sent now holds as it is.
    fn as_accepted(question: QuestionRow, said: &SentAnswer) -> Self {
        Self {
            accepted: Some(said.clone()),
            ..Self::as_sent(question, Some(said))
        }
    }

    /// The comment in which its answer was accepted, for one that the
    /// person cannot change.
    #[must_use]
    pub fn accepted_in(&self) -> Option<&str> {
        self.accepted.as_ref()?.accepted_in.as_deref()
    }

    /// Whether it must be answered before the answers can be submitted.
    #[must_use]
    pub fn is_needed(&self) -> bool {
        self.question.required
            && (self.shown.from != AnswerFrom::Own || self.shown.answer.trim().is_empty())
    }

    /// Whether it changed since the person answered it, so that they must
    /// look at it before the answers can be submitted.
    #[must_use]
    pub fn needs_a_look(&self) -> bool {
        self.shown.earlier.is_some()
    }

    /// What a set sent now says to it.
    pub(super) fn to_send(&self) -> SentAnswer {
        if let Some(said) = &self.accepted {
            return said.clone();
        }
        let shown = &self.shown;
        let filled = |text: &str| (!text.trim().is_empty()).then(|| text.to_owned());
        SentAnswer {
            id: self.question.id.clone(),
            asked: Asked {
                text: self.question.text.clone(),
                kind: self.question.kind.clone(),
                links: self.leads_to.clone(),
            },
            required: self.question.required,
            suggestion: self.question.suggestion.clone(),
            answer: filled(&shown.answer),
            confirmed: shown.from == AnswerFrom::Own,
            comment: filled(&shown.comment),
            previous: shown.earlier.as_ref().map(|earlier| earlier.given.clone()),
            accepted_in: None,
        }
    }
}

/// A file of a document, whatever it is called: itself after a rename, and
/// another one than a later file at its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKey {
    Main,
    Sub(usize),
}

/// The questions of one document and the answers sent to them.
pub(super) struct DocumentAnswers<'a> {
    store: &'a Store,
    pub(super) row: DocumentRow,
    files: Rc<FileHistory>,
    /// The files of the documents that links lead to, `row`'s too, each read
    /// once.
    histories: RefCell<HashMap<String, Rc<FileHistory>>>,
    questions: Vec<QuestionRow>,
    sets: Vec<(AnswerSet, Option<FileKey>)>,
}

/// A link of a question to a document or a file.
struct Linked {
    /// Where the question names what it links to.
    at: Range<usize>,
    /// What that is: a document (`JD-5`), a file by the revision and the path
    /// at which it was made (`JD-5r7/items/x`), or empty for a link that
    /// leads nowhere.
    to: String,
}

/// What a link led to when that cannot be told, which is never the same as
/// anything.
const UNKNOWN: &str = "?";

/// The file that was at `path` at `revision` of document `id`, whose files
/// are `files`, as [`Linked::to`] names it: the same however it is renamed.
fn target_of(files: &FileHistory, id: &str, path: &str, revision: u64) -> String {
    let (revision, path) = files.made(path, revision).unwrap_or((revision, path));
    format!("{id}r{revision}/{path}")
}

/// The document, revision and path of `JD-5r7/items/x`.
fn file_target(target: &str) -> Option<(&str, u64, &str)> {
    let (document, path) = target.split_once('/')?;
    let (id, revision) = document.rsplit_once('r')?;
    Some((id, revision.parse().ok()?, path))
}

/// Whether two texts have the same words.
fn same_words(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// `text` without what `links` name.
fn unlinked(text: &str, links: &[Linked]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for link in links {
        out.push_str(text.get(from..link.at.start).unwrap_or_default());
        out.push('\u{0}');
        from = link.at.end;
    }
    out.push_str(text.get(from..).unwrap_or_default());
    out
}

/// Whether `answer` goes in the field for an answer that is no choice.
fn is_other(kind: &Kind, answer: &str) -> bool {
    !answer.is_empty()
        && kind
            .choices()
            .is_some_and(|choices| !choices.iter().any(|choice| choice == answer))
}

impl<'a> DocumentAnswers<'a> {
    pub(super) fn of(store: &'a Store, row: DocumentRow) -> Result<Self, Error> {
        let conn = &store.conn;
        let files = Rc::new(FileHistory::of(conn, &row.id)?);
        let histories = HashMap::from([(row.id.clone(), Rc::clone(&files))]);
        let questions = db::questions_of(conn, &row.id)?;
        let sets = db::answer_sets_of(conn, &row.id)?;
        let mut all = Self {
            store,
            row,
            files,
            histories: RefCell::new(histories),
            questions,
            sets: Vec::with_capacity(sets.len()),
        };
        for set in sets {
            let key = all.key(set.row.file.as_deref(), set.row.revision);
            all.sets.push((set, key));
        }
        Ok(all)
    }

    /// The files that document `id` has and had.
    fn history(&self, id: &str) -> Result<Rc<FileHistory>, Error> {
        if let Some(known) = self.histories.borrow().get(id) {
            return Ok(Rc::clone(known));
        }
        let read = Rc::new(FileHistory::of(&self.store.conn, id)?);
        let mut histories = self.histories.borrow_mut();
        histories.insert(id.to_owned(), Rc::clone(&read));
        Ok(read)
    }

    /// The file that was at `file` at `revision`.
    fn key(&self, file: Option<&str>, revision: u64) -> Option<FileKey> {
        match file {
            None => Some(FileKey::Main),
            Some(path) => self.files.file(path, revision).map(FileKey::Sub),
        }
    }

    /// The file that is at `file` now.
    fn key_now(&self, file: Option<&str>) -> Option<FileKey> {
        self.key(file, self.row.revision)
    }

    /// What tells the file at `file` now from every other one of the
    /// document, whatever they were called ([`AnswerForm::file_id`]).
    pub(super) fn file_id(&self, file: Option<&str>) -> String {
        let Some(path) = file else {
            return String::new();
        };
        let (revision, first) = self
            .files
            .made(path, self.row.revision)
            .unwrap_or((0, path));
        format!("{revision}/{first}")
    }

    /// Where the file is now that was at `file` at `revision`.
    pub(super) fn place(&self, file: Option<&str>, revision: u64) -> AnsweredFile {
        match file {
            None => AnsweredFile::Main,
            Some(path) => match self.files.now(path, revision) {
                Ok(now) => AnsweredFile::File(now.to_owned()),
                Err(_) => AnsweredFile::Gone(path.to_owned()),
            },
        }
    }

    /// The questions the file at `file` asks now.
    pub(super) fn questions_in(&self, file: Option<&str>) -> impl Iterator<Item = &QuestionRow> {
        let file = file.map(str::to_owned);
        self.questions.iter().filter(move |q| q.file == file)
    }

    /// What the links of `text`, of this document, lead to, in order.
    fn linked(&self, text: &str) -> Result<Vec<Linked>, Error> {
        let mut found = Vec::new();
        if text.contains("[[") {
            for link in links::wiki_pages(text) {
                // In a table cell a `\` stands before the `|` of a label.
                let page = link.page.trim_end_matches('\\').trim();
                if let Some(at) = link.at {
                    found.push(Linked {
                        at,
                        to: self.page(page)?,
                    });
                }
            }
        }
        if text.contains("((") {
            for link in links::file_links(text) {
                if let Some(at) = link.at {
                    found.push(Linked {
                        at,
                        to: self.file(&link.id, &link.path)?,
                    });
                }
            }
        }
        found.sort_by_key(|link| link.at.start);
        Ok(found)
    }

    /// What the wiki link `[[page]]` leads to, as the page resolves it, or
    /// else what has the name in the archive.
    fn page(&self, page: &str) -> Result<String, Error> {
        if page.is_empty() {
            return Ok(String::new());
        }
        if let Some(id) = self.store.find_by_title(&self.row.project, page)? {
            return Ok(id);
        }
        if let Some(path) = self.store.find_file(&self.row.id, page)? {
            let Self { files, row, .. } = self;
            return Ok(target_of(files, &row.id, &path, row.revision));
        }
        match db::find_archived_by_title(&self.store.conn, &self.row.project, page)? {
            Some(id) => Ok(id),
            None => self.archived_file(&self.row.id, page),
        }
    }

    /// The file of document `id` in the archive whose path was `path`, the
    /// last one: at the revision before it was archived.
    fn archived_file(&self, id: &str, path: &str) -> Result<String, Error> {
        let files = db::files_of(&self.store.conn, id)?;
        let last = files
            .iter()
            .filter(|file| file.archived_at.is_some() && file.path.eq_ignore_ascii_case(path))
            .max_by_key(|file| file.revision);
        let Some(file) = last else {
            return Ok(String::new());
        };
        let history = self.history(id)?;
        let before = file.revision.saturating_sub(1);
        Ok(target_of(&history, id, &file.path, before))
    }

    /// What the quick link `((id/path))` leads to, also in the archive.
    fn file(&self, id: &str, path: &str) -> Result<String, Error> {
        let Some(row) = db::get_document(&self.store.conn, id)? else {
            return Ok(String::new());
        };
        let files = match self.store.link_files(id, None) {
            Ok(files) => files,
            Err(Error::Archived(_)) => return self.archived_file(id, path),
            Err(error) => return Err(error),
        };
        match files.find(path, || self.store.short_form_list(id)) {
            FileMatch::Found(path) => {
                let history = self.history(id)?;
                Ok(target_of(&history, id, path, row.revision))
            }
            FileMatch::Ambiguous(_) => Ok(String::new()),
            FileMatch::Missing => self.archived_file(id, path),
        }
    }

    /// What the links of `text` lead to now, to keep with an answer.
    pub(super) fn links_of(&self, text: &str) -> Result<Vec<String>, Error> {
        let links = self.linked(text)?;
        Ok(links.into_iter().map(|link| link.to).collect())
    }

    /// What the links of a question lead to that the person answered as
    /// `then`, without a change since. One that leads nowhere now still
    /// leads to what it led to then: that went to the archive, where a
    /// short name does not find it (JD-179 AMD03-D-04).
    fn links_known(&self, question: &QuestionRow, then: &[String]) -> Result<Vec<String>, Error> {
        let mut links = self.links_of(&question.text)?;
        if links.len() == then.len() {
            for (now, then) in links.iter_mut().zip(then) {
                if now.is_empty() {
                    now.clone_from(then);
                }
            }
        }
        Ok(links)
    }

    /// `links` as a person with `roles` may know them
    /// ([`FormQuestion::links`]).
    fn links_shown(&self, links: &[String], roles: &Roles) -> Result<Vec<String>, Error> {
        let show = |link: &String| {
            let sees = self.sees(roles, link)?;
            Ok(if sees { link.clone() } else { String::new() })
        };
        links.iter().map(show).collect()
    }

    /// Whether a person with `roles` may know of the document or file
    /// `target`, one that is there.
    fn sees(&self, roles: &Roles, target: &str) -> Result<bool, Error> {
        let id = file_target(target).map_or(target, |(id, ..)| id);
        let project = self.store.document_project(id)?;
        Ok(project.is_none_or(|project| roles.sees(&project)))
    }

    /// Whether `target` names a document, or a file by a revision at which
    /// it was there, also one that is in the archive now.
    fn exists(&self, target: &str) -> Result<bool, Error> {
        Ok(match file_target(target) {
            Some((id, revision, path)) => self.history(id)?.file(path, revision).is_some(),
            None => db::get_document(&self.store.conn, target)?.is_some(),
        })
    }

    /// What links that lead to `now` led to on the page where a person with
    /// `roles` answered: `said`, as the page got it from
    /// [`FormQuestion::links`] (JD-179 AMD02-D-04). It comes from outside, so
    /// it is only taken when it names what is there and they may see.
    pub(super) fn links_then(
        &self,
        said: Option<&[String]>,
        now: Vec<String>,
        roles: &Roles,
    ) -> Result<Vec<String>, Error> {
        let Some(said) = said.filter(|said| said.len() == now.len()) else {
            return Ok(vec![UNKNOWN.to_owned(); now.len()]);
        };
        now.into_iter()
            .zip(said)
            .map(|(now, said)| {
                let known = if self.sees(roles, &now)? { &now } else { "" };
                Ok(if said == known {
                    now
                } else if said.is_empty() || (self.sees(roles, said)? && self.exists(said)?) {
                    said.clone()
                } else {
                    UNKNOWN.to_owned()
                })
            })
            .collect()
    }

    /// Whether `now` asks what was asked `then` (JD-179 D-08): the same
    /// kind and choices, and the same words, a link being the document or
    /// the file it leads to, also when that was archived since
    /// (AMD01-D-07). When that cannot be told, it does not.
    pub(super) fn asks_the_same(&self, then: &Asked, now: &QuestionRow) -> Result<bool, Error> {
        if then.kind != now.kind {
            return Ok(false);
        }
        let before = self.linked(&then.text)?;
        let after = self.linked(&now.text)?;
        if before.len() != then.links.len() || before.is_empty() {
            return Ok(same_words(&then.text, &now.text));
        }
        if before.len() != after.len()
            || !same_words(&unlinked(&then.text, &before), &unlinked(&now.text, &after))
        {
            return Ok(false);
        }
        for ((old, new), led_to) in before.iter().zip(&after).zip(&then.links) {
            let same = match (led_to.is_empty(), new.to.is_empty()) {
                (false, false) => self.leads_there(led_to, &new.to)?,
                (true, false) => false,
                // Nothing has the name now. What is in the archive is not
                // found by an alias or a short form.
                (nowhere, true) => {
                    then.text.get(old.at.clone()) == now.text.get(new.at.clone())
                        && (nowhere || self.is_archived(led_to)?)
                }
            };
            if !same {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether `then` and `now` are the same document or file.
    fn leads_there(&self, then: &str, now: &str) -> Result<bool, Error> {
        if then == now {
            return Ok(true);
        }
        let (Some((id, revision, path)), Some((id_now, revision_now, path_now))) =
            (file_target(then), file_target(now))
        else {
            return Ok(false);
        };
        if id != id_now {
            return Ok(false);
        }
        let files = self.history(id)?;
        let file = files.file(path, revision);
        Ok(file.is_some() && file == files.file(path_now, revision_now))
    }

    /// Whether the document or file `then` is in the archive.
    fn is_archived(&self, then: &str) -> Result<bool, Error> {
        let conn = &self.store.conn;
        let Some((id, revision, path)) = file_target(then) else {
            let row = db::get_document(conn, then)?;
            return Ok(row.is_some_and(|row| row.archived_at.is_some()));
        };
        // One that moved to another document left this one too.
        let Err(left) = self.history(id)?.now(path, revision) else {
            return Ok(false);
        };
        let files = db::files_of(conn, id)?;
        Ok(files
            .iter()
            .any(|file| file.archived_at.is_some() && file.revision == left))
    }

    /// When a set that is accepted `now` was accepted, for its comment:
    /// always later than the one accepted before it, so that their order
    /// shows (JD-179 AMD01-D-11).
    pub(super) fn accept_time(&self, now: Timestamp) -> String {
        let accepted = self
            .sets
            .iter()
            .filter_map(|(set, _)| set.row.accepted.as_ref());
        let next = accepted
            .map(Signed::time)
            .max()
            .and_then(|last| last.checked_add(SignedDuration::from_millis(1)).ok());
        format_milliseconds(next.map_or(now, |next| next.max(now)))
    }

    /// Every set whose comment is not removed, oldest first, and where it
    /// stands.
    pub(super) fn standing(&self) -> Result<Vec<StandingSet>, Error> {
        self.sets
            .iter()
            .filter(|(set, _)| !set.removed)
            .map(|(set, key)| self.stands(set, *key))
            .collect()
    }

    /// Where the set of comment `number` stands; `None` for no such set, or
    /// a removed one.
    pub(super) fn standing_of(&self, number: u64) -> Result<Option<StandingSet>, Error> {
        self.sets
            .iter()
            .find(|(set, _)| set.number == number && !set.removed)
            .map(|(set, key)| self.stands(set, *key))
            .transpose()
    }

    /// The newest set after `set` that takes its place, removed or not, of
    /// the same person for the same file: only an accepted one, when `set`
    /// `stays` until then.
    fn newer(&self, set: &AnswerSet, key: Option<FileKey>, stays: bool) -> Option<u64> {
        let newest = self.last_of(set.user.as_deref()?, key?, |newer| {
            !stays || newer.row.accepted.is_some()
        })?;
        (newest.number > set.number).then_some(newest.number)
    }

    /// The last set `user` sent for the file `key`, removed or not, of those
    /// that `counts` takes.
    fn last_of(
        &self,
        user: &str,
        key: FileKey,
        counts: impl Fn(&AnswerSet) -> bool,
    ) -> Option<&AnswerSet> {
        let mut sets = self.sets.iter().rev();
        sets.find(|(set, of)| set.user.as_deref() == Some(user) && *of == Some(key) && counts(set))
            .map(|(set, _)| set)
    }

    fn stands(&self, set: &AnswerSet, key: Option<FileKey>) -> Result<StandingSet, Error> {
        let row = &set.row;
        let file = self.place(row.file.as_deref(), row.revision);
        let mut changed = Vec::new();
        let mut asked = Vec::new();
        let asked_in = match &file {
            AnsweredFile::Main => Some(None),
            AnsweredFile::File(path) => Some(Some(path.as_str())),
            AnsweredFile::Gone(_) => None,
        };
        for question in asked_in
            .into_iter()
            .flat_map(|file| self.questions_in(file))
        {
            asked.push(question.id.clone());
            if self.said_to(set, question)?.is_none() {
                changed.push(question.id.clone());
            }
        }
        // An accepted set keeps its place while its questions are the same,
        // until a newer one is accepted (JD-179 AMD01-D-02).
        let stays = row.accepted.is_some() && changed.is_empty();
        let newer = self.newer(set, key, stays);
        let status = if row.revoked.is_some() {
            AnswerStatus::Revoked
        } else if newer.is_some() || !changed.is_empty() {
            AnswerStatus::Outdated
        } else if row.accepted.is_some() {
            AnswerStatus::Accepted
        } else if row.returned.is_some() {
            AnswerStatus::Returned
        } else if row.feedback {
            AnswerStatus::Feedback
        } else {
            AnswerStatus::Submitted
        };
        Ok(StandingSet {
            set: set.clone(),
            status,
            file,
            changed,
            asked,
            newer,
        })
    }

    /// What `set` says to `question`, if that asks what it did then.
    fn said_to<'s>(
        &self,
        set: &'s AnswerSet,
        question: &QuestionRow,
    ) -> Result<Option<&'s SentAnswer>, Error> {
        let Some(said) = said_in(set, &question.id) else {
            return Ok(None);
        };
        Ok(self.asks_the_same(&said.asked, question)?.then_some(said))
    }

    /// What the document waits for (JD-179 D-15).
    pub(super) fn waiting(&self) -> Result<Waiting, Error> {
        let mut waiting = Waiting::default();
        if self.questions.is_empty() {
            return Ok(waiting);
        }
        let mut counts: Vec<(StandingSet, Option<FileKey>)> = Vec::new();
        for (set, key) in &self.sets {
            let row = &set.row;
            let stays = row.accepted.is_some();
            if set.removed || row.revoked.is_some() || self.newer(set, *key, stays).is_some() {
                continue;
            }
            let stands = self.stands(set, *key)?;
            if stands.newer.is_none() {
                counts.push((stands, *key));
            }
        }
        for question in &self.questions {
            let key = self.key_now(question.file.as_deref());
            let (mut answered, mut left_open) = (false, false);
            for (StandingSet { set, .. }, _) in
                counts.iter().filter(|(_, of)| of.is_some() && *of == key)
            {
                let Some(said) = self.said_to(set, question)? else {
                    continue;
                };
                // What accepted answers leave open, their person can still
                // answer, so it waits for them.
                let may_wait = set.row.feedback || set.row.accepted.is_some();
                if may_wait && question.required && !is_answer(said) {
                    left_open = true;
                } else {
                    answered = true;
                }
            }
            if !answered {
                waiting.questions.push(WaitingQuestion {
                    file: question.file.clone(),
                    id: question.id.clone(),
                    left_open,
                });
            }
        }
        let returned = counts
            .iter()
            .filter(|(set, _)| set.status == AnswerStatus::Returned);
        waiting.returned = returned.map(|(set, _)| set.set.number).collect();
        Ok(waiting)
    }

    /// The last set `user` sent for the file at `file` now.
    pub(super) fn last_set(&self, user: &str, file: Option<&str>) -> Option<&AnswerSet> {
        self.last_of(user, self.key_now(file)?, |_| true)
    }

    /// The set of `user` for the file at `file` now that an agent accepted
    /// and that still stands.
    pub(super) fn accepted_set(
        &self,
        user: &str,
        file: Option<&str>,
    ) -> Result<Option<&AnswerSet>, Error> {
        let key = self.key_now(file);
        let Some(set) = key.and_then(|key| {
            self.last_of(user, key, |set| set.row.accepted.is_some() && !set.removed)
        }) else {
            return Ok(None);
        };
        let stands = self.stands(set, key)?.status == AnswerStatus::Accepted;
        Ok(stands.then_some(set))
    }

    /// Whether `set`, which stands, leaves a needed question of the file at
    /// `file` without an answer.
    pub(super) fn leaves_open(&self, file: Option<&str>, set: &AnswerSet) -> bool {
        self.questions_in(file)
            .any(|question| question.required && !said_in(set, &question.id).is_some_and(is_answer))
    }

    /// Those of `rows` that are for the file at `file` now, and the others.
    pub(super) fn of_file(
        &self,
        rows: Vec<UnsentRow>,
        file: Option<&str>,
    ) -> (Vec<UnsentRow>, Vec<UnsentRow>) {
        let key = self.key_now(file);
        rows.into_iter()
            .partition(|row| key.is_some() && self.key(row.file.as_deref(), row.revision) == key)
    }

    /// `rows`, each at the path its file has now, so that no two files share
    /// one (JD-179 AMD01-REQ-04). A row whose file left the document stays
    /// at its path, unless the file that is there now has a row for the same
    /// question.
    pub(super) fn at_their_files(&self, rows: Vec<UnsentRow>) -> Vec<UnsentRow> {
        let mut kept = Vec::with_capacity(rows.len());
        let mut gone = Vec::new();
        for mut row in rows {
            row.file = match self.place(row.file.as_deref(), row.revision) {
                AnsweredFile::Main => None,
                AnsweredFile::File(now) => Some(now),
                AnsweredFile::Gone(_) => {
                    gone.push(row);
                    continue;
                }
            };
            row.revision = self.row.revision;
            kept.push(row);
        }
        for row in gone {
            let is_taken =
                |other: &UnsentRow| (&other.file, &other.question) == (&row.file, &row.question);
            if !kept.iter().any(is_taken) {
                kept.push(row);
            }
        }
        kept
    }

    /// What the form of the file at `file` shows for each question: the
    /// answers of `accepted`, the set of theirs that an agent accepted, as
    /// they are; for the others, what the person has not sent yet
    /// (`unsent`) over their last set, `last`. `roles` are the person's.
    pub(super) fn shown(
        &self,
        file: Option<&str>,
        (last, accepted): (Option<&AnswerSet>, Option<&AnswerSet>),
        unsent: &[UnsentRow],
        roles: &Roles,
    ) -> Result<Vec<FormQuestion>, Error> {
        self.questions_in(file)
            .map(|question| {
                if let Some(said) = accepted.and_then(|set| self.accepted_answer(set, question)) {
                    return Ok(FormQuestion::as_accepted(question.clone(), &said));
                }
                let new = unsent.iter().find(|row| row.question == question.id);
                let sent = [last, accepted]
                    .into_iter()
                    .flatten()
                    .find_map(|set| Some((said_in(set, &question.id)?, set.row.revision)));
                let given = new
                    .and_then(|row| row.given.clone())
                    .or_else(|| sent.and_then(|(said, revision)| given_in(said, revision)));
                let comment = new
                    .map(|row| row.comment.as_str())
                    .or_else(|| sent.and_then(|(said, _)| said.comment.as_deref()));
                let then = given
                    .as_ref()
                    .map(|given| given.asked.links.clone())
                    .unwrap_or_default();
                let shown = self.shows(question, given, comment.unwrap_or_default())?;
                let leads_to = if shown.from == AnswerFrom::Own {
                    self.links_known(question, &then)?
                } else {
                    self.links_of(&question.text)?
                };
                Ok(FormQuestion {
                    question: question.clone(),
                    shown,
                    accepted: None,
                    links: self.links_shown(&leads_to, roles)?,
                    leads_to,
                })
            })
            .collect()
    }

    /// What the accepted `set` answers to `question`, naming the comment it
    /// was accepted in first.
    fn accepted_answer(&self, set: &AnswerSet, question: &QuestionRow) -> Option<SentAnswer> {
        let mut said = said_in(set, &question.id)
            .filter(|said| is_answer(said))?
            .clone();
        said.accepted_in
            .get_or_insert_with(|| format!("{}-{}", self.row.id, set.number));
        Some(said)
    }

    /// What a form shows for `question`, whose last answer is `given` (the
    /// table "When a question changes" of JD-177 § 12).
    fn shows(
        &self,
        question: &QuestionRow,
        given: Option<Given>,
        comment: &str,
    ) -> Result<ShownAnswer, Error> {
        let show = |answer: &str, from| ShownAnswer {
            answer: answer.to_owned(),
            from,
            other: is_other(&question.kind, answer),
            comment: comment.to_owned(),
            earlier: None,
        };
        let suggested = || match &question.suggestion {
            Some(answer) => show(answer, AnswerFrom::Suggested),
            None => show("", AnswerFrom::Nothing),
        };
        let Some(given) = given else {
            return Ok(suggested());
        };
        if self.asks_the_same(&given.asked, question)? {
            return Ok(show(&given.answer, AnswerFrom::Own));
        }
        let emptied = given.answer.trim().is_empty();
        if emptied && question.suggestion.is_none() {
            return Ok(suggested());
        }
        // A suggestion they took away does not come back unseen (JD-179
        // AMD03-D-01).
        let fits = !emptied && question.kind.takes(&given.answer);
        let shown = if fits {
            show(&given.answer, AnswerFrom::Previous)
        } else {
            show("", AnswerFrom::Nothing)
        };
        let gone = is_other(&question.kind, &given.answer)
            && !is_other(&given.asked.kind, &given.answer)
            && given.asked.kind.choices().is_some();
        Ok(ShownAnswer {
            earlier: Some(EarlierAnswer { given, fits, gone }),
            ..shown
        })
    }

    /// The IDs of the questions the person answered, in `last` or in
    /// `unsent`, that the file at `file` no longer asks.
    pub(super) fn gone(
        &self,
        file: Option<&str>,
        last: Option<&AnswerSet>,
        unsent: &[UnsentRow],
    ) -> Vec<String> {
        let sent = last.into_iter().flat_map(|set| &set.row.answers);
        let sent = sent.filter(|said| said.confirmed && said.answer.is_some());
        let mut gone: Vec<String> = Vec::new();
        for id in sent
            .map(|said| &said.id)
            .chain(unsent.iter().map(|row| &row.question))
        {
            if !self.questions_in(file).any(|question| question.id == *id) && !gone.contains(id) {
                gone.push(id.clone());
            }
        }
        gone
    }
}

/// What `set` says to the question `id`.
fn said_in<'s>(set: &'s AnswerSet, id: &str) -> Option<&'s SentAnswer> {
    set.row.answers.iter().find(|said| said.id == id)
}

/// Whether `said` holds an answer of the person's own, to the question as it
/// was asked.
fn is_answer(said: &SentAnswer) -> bool {
    said.confirmed && said.answer.is_some()
}

/// The answer the person gave in `said`, of a set sent at `revision`, and
/// the question they gave it to. A suggestion they never confirmed is none.
fn given_in(said: &SentAnswer, revision: u64) -> Option<Given> {
    if said.confirmed {
        return Some(Given {
            answer: said.answer.clone().unwrap_or_default(),
            asked: said.asked.clone(),
            revision,
        });
    }
    said.previous.clone()
}
