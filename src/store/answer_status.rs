//! Where sent answers stand, which questions wait, and what a form opens
//! with (JD-177 § 12, JD-179 D-08, D-11, D-15), worked out in one place for
//! the page, the Board and the tools.
//!
//! What happened to a set is stored: who sent, accepted, returned or
//! revoked it. The rest follows from the questions as they are now, so a
//! set is never marked outdated: it is, while one of its questions has
//! changed.

use std::fmt;
use std::ops::Range;

use super::identity::FileHistory;
use super::{Error, FileMatch, Store};
use crate::db::{self, AnswerSet, Asked, DocumentRow, Given, QuestionRow, SentAnswer, UnsentRow};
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

    /// Whether the person's form is closed while their last set stands so:
    /// they revoke it first, or wait until a question changes.
    #[must_use]
    pub fn locks(self) -> bool {
        matches!(self, Self::Submitted | Self::Returned | Self::Accepted)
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
    /// The answer and the question.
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
        Self { question, shown }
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
    pub(super) fn to_send(&self, links: Vec<String>) -> SentAnswer {
        let shown = &self.shown;
        let filled = |text: &str| (!text.trim().is_empty()).then(|| text.to_owned());
        SentAnswer {
            id: self.question.id.clone(),
            asked: Asked {
                text: self.question.text.clone(),
                kind: self.question.kind.clone(),
                links,
            },
            required: self.question.required,
            suggestion: self.question.suggestion.clone(),
            answer: filled(&shown.answer),
            confirmed: shown.from == AnswerFrom::Own,
            comment: filled(&shown.comment),
            previous: shown.earlier.as_ref().map(|earlier| earlier.given.clone()),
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
    files: FileHistory,
    questions: Vec<QuestionRow>,
    sets: Vec<(AnswerSet, Option<FileKey>)>,
}

/// A link of a question to a document or a file.
struct Linked {
    /// Where the question names what it links to.
    at: Range<usize>,
    /// What that is: a document (`JD-5`), a file at its document's revision
    /// (`JD-5r7/items/x`), or empty for a link that leads nowhere.
    to: String,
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
        let files = FileHistory::of(conn, &row.id)?;
        let questions = db::questions_of(conn, &row.id)?;
        let sets = db::answer_sets_of(conn, &row.id)?;
        let mut all = Self {
            store,
            row,
            files,
            questions,
            sets: Vec::with_capacity(sets.len()),
        };
        for set in sets {
            let key = all.key(set.row.file.as_deref(), set.row.revision);
            all.sets.push((set, key));
        }
        Ok(all)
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

    /// What the wiki link `[[page]]` leads to, as the page resolves it.
    fn page(&self, page: &str) -> Result<String, Error> {
        if page.is_empty() {
            return Ok(String::new());
        }
        if let Some(id) = self.store.find_by_title(&self.row.project, page)? {
            return Ok(id);
        }
        let file = self.store.find_file(&self.row.id, page)?;
        Ok(file.map_or_else(String::new, |path| {
            format!("{}r{}/{path}", self.row.id, self.row.revision)
        }))
    }

    /// What the quick link `((id/path))` leads to.
    fn file(&self, id: &str, path: &str) -> Result<String, Error> {
        let Some(row) = db::get_document(&self.store.conn, id)? else {
            return Ok(String::new());
        };
        let files = match self.store.link_files(id, None) {
            Ok(files) => files,
            Err(Error::Archived(_)) => return Ok(String::new()),
            Err(error) => return Err(error),
        };
        Ok(match files.find(path, || self.store.short_form_list(id)) {
            FileMatch::Found(path) => format!("{id}r{}/{path}", row.revision),
            _ => String::new(),
        })
    }

    /// What the links of `text` lead to now, to keep with an answer.
    pub(super) fn links_of(&self, text: &str) -> Result<Vec<String>, Error> {
        let links = self.linked(text)?;
        Ok(links.into_iter().map(|link| link.to).collect())
    }

    /// Whether `now` asks what was asked `then` (JD-179 D-08): the same
    /// kind and choices, and the same words, a link being the document or
    /// the file it leads to. When that cannot be told, it does not.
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
            let same = if led_to.is_empty() || new.to.is_empty() {
                then.text.get(old.at.clone()) == now.text.get(new.at.clone())
            } else {
                self.leads_there(led_to, &new.to)?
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
        let (Some((id, revision, path)), Some((id_now, _, path_now))) =
            (file_target(then), file_target(now))
        else {
            return Ok(false);
        };
        if id != id_now {
            return Ok(false);
        }
        let files = FileHistory::of(&self.store.conn, id)?;
        Ok(files.now(path, revision) == Ok(path_now))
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

    /// The newest set after `set`, removed or not, of the same person for
    /// the same file.
    fn newer(&self, set: &AnswerSet, key: Option<FileKey>) -> Option<u64> {
        let newest = self.last_of(set.user.as_deref()?, key?)?;
        (newest.number > set.number).then_some(newest.number)
    }

    /// The last set `user` sent for the file `key`, removed or not.
    fn last_of(&self, user: &str, key: FileKey) -> Option<&AnswerSet> {
        let mut sets = self.sets.iter().rev();
        sets.find(|(set, of)| set.user.as_deref() == Some(user) && *of == Some(key))
            .map(|(set, _)| set)
    }

    fn stands(&self, set: &AnswerSet, key: Option<FileKey>) -> Result<StandingSet, Error> {
        let row = &set.row;
        let file = self.place(row.file.as_deref(), row.revision);
        let mut changed = Vec::new();
        let asked_in = match &file {
            AnsweredFile::Main => Some(None),
            AnsweredFile::File(path) => Some(Some(path.as_str())),
            AnsweredFile::Gone(_) => None,
        };
        for question in asked_in
            .into_iter()
            .flat_map(|file| self.questions_in(file))
        {
            if self.said_to(set, question)?.is_none() {
                changed.push(question.id.clone());
            }
        }
        let newer = self.newer(set, key);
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
            newer,
        })
    }

    /// What `set` says to `question`, if that asks what it did then.
    fn said_to<'s>(
        &self,
        set: &'s AnswerSet,
        question: &QuestionRow,
    ) -> Result<Option<&'s SentAnswer>, Error> {
        let Some(said) = set.row.answers.iter().find(|said| said.id == question.id) else {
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
        let counts: Vec<&(AnswerSet, Option<FileKey>)> = self
            .sets
            .iter()
            .filter(|(set, key)| {
                !set.removed && set.row.revoked.is_none() && self.newer(set, *key).is_none()
            })
            .collect();
        for question in &self.questions {
            let key = self.key_now(question.file.as_deref());
            let (mut answered, mut left_open) = (false, false);
            for (set, _) in counts.iter().filter(|(_, of)| of.is_some() && *of == key) {
                let Some(said) = self.said_to(set, question)? else {
                    continue;
                };
                let open = said.answer.is_none() || !said.confirmed;
                if set.row.feedback && question.required && open {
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
        for (set, key) in counts {
            if self.stands(set, *key)?.status == AnswerStatus::Returned {
                waiting.returned.push(set.number);
            }
        }
        Ok(waiting)
    }

    /// The last set `user` sent for the file at `file` now.
    pub(super) fn last_set(&self, user: &str, file: Option<&str>) -> Option<&AnswerSet> {
        self.last_of(user, self.key_now(file)?)
    }

    /// Which of `rows` are for the file at `file` now.
    pub(super) fn of_file(&self, rows: Vec<UnsentRow>, file: Option<&str>) -> Vec<UnsentRow> {
        let key = self.key_now(file);
        rows.into_iter()
            .filter(|row| key.is_some() && self.key(row.file.as_deref(), row.revision) == key)
            .collect()
    }

    /// What the form of the file at `file` shows for each question: what
    /// the person has not sent yet (`unsent`) over their last set, `last`.
    pub(super) fn shown(
        &self,
        file: Option<&str>,
        last: Option<&AnswerSet>,
        unsent: &[UnsentRow],
    ) -> Result<Vec<FormQuestion>, Error> {
        self.questions_in(file)
            .map(|question| {
                let new = unsent.iter().find(|row| row.question == question.id);
                let sent = last.and_then(|set| {
                    let said = set.row.answers.iter().find(|said| said.id == question.id)?;
                    Some((said, set.row.revision))
                });
                let given = new
                    .and_then(|row| row.given.clone())
                    .or_else(|| sent.and_then(|(said, revision)| given_in(said, revision)));
                let comment = new
                    .map(|row| row.comment.as_str())
                    .or_else(|| sent.and_then(|(said, _)| said.comment.as_deref()));
                Ok(FormQuestion {
                    question: question.clone(),
                    shown: self.shows(question, given, comment.unwrap_or_default())?,
                })
            })
            .collect()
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
        if given.answer.trim().is_empty() {
            return Ok(suggested());
        }
        let fits = question.kind.takes(&given.answer);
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
