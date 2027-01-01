//! What a document's page shows of its questions (JD-179 REQ-03): the
//! control behind each one, the line at the top, the bar, the panel with a
//! form for each question, and the check before sending. The page and the
//! replies to its script (`answers.rs`) write them from here, so both say
//! the same; `answers.js` only puts them in their places.

use std::collections::HashMap;

use askama::Template;
use axum::http::StatusCode;
use sha2::{Digest as _, Sha256};

use super::super::markdown::{self, question_anchor};
use super::super::{Session, WebError, WebState};
use super::document::{StoreResolver, highlight_src, href};
use super::link;
use crate::db::{SentAnswer, Signed};
use crate::document::questions::Kind;
use crate::store::{
    AnswerForm, AnswerFrom, AnswerPage, AnswerStatus, AnsweredFile, Capability, DocumentInfo,
    EarlierAnswer, FormQuestion, StandingSet, Store, Waiting, question_address,
};
use crate::web::key_names::KeyNames;
use crate::web::reasons::counted;

/// How many characters of an answer a control shows, of one to look at
/// again, and a row of the right panel; and of a question, a control's name.
const CONTROL_CHARS: usize = 28;
const AGAIN_CHARS: usize = 24;
const ROW_CHARS: usize = 40;
const NAME_CHARS: usize = 120;

/// What the page of a file shows of its questions, each part as HTML.
#[derive(Default)]
pub(crate) struct Answering {
    /// The control behind each question, by its ID, without its address.
    controls: HashMap<String, Control>,
    /// The lines at the top of the page.
    pub(crate) top: String,
    /// The answers in the right panel.
    pub(crate) side: String,
    /// The panel, the bar and the dialogs, for whoever may answer.
    pub(crate) floating: String,
}

impl Answering {
    /// What stands behind question `id` of the text; `anchor` is the `id`
    /// of its element, when that is the question's address.
    pub(crate) fn control(&self, id: &str, anchor: Option<&str>) -> Option<String> {
        self.controls.get(id).map(|control| control.html(anchor))
    }

    /// Whether the page has controls, and needs `answers.js`.
    pub(crate) fn has_controls(&self) -> bool {
        !self.floating.is_empty()
    }

    /// All of it together, for the page's script.
    fn parts(&self, form: &AnswerForm) -> String {
        let controls: String = form
            .questions
            .iter()
            .filter_map(|asked| self.control(&asked.question.id, None))
            .collect();
        format!("{controls}{}{}{}", self.top, self.side, self.floating)
    }
}

/// Whether `session`'s person may answer the questions of `document`: a
/// signed-in user who may comment on it.
pub(crate) fn may_answer(session: &Session, document: &DocumentInfo) -> bool {
    document.multifile
        && session.admin.user().is_some()
        && session.roles.allows(&document.project, Capability::Comment)
}

/// What the page of `file` of `document` shows at the latest revision.
pub(crate) fn of(
    store: &Store,
    state: &WebState,
    session: &Session,
    document: &DocumentInfo,
    file: Option<&str>,
    resolver: &StoreResolver<'_>,
) -> Result<Answering, WebError> {
    if !document.multifile {
        return Ok(Answering::default());
    }
    let standing = Standing::load(store, state, document, file)?;
    match session.admin.user() {
        Some(user) if may_answer(session, document) => {
            let page = AnswerPage {
                document_id: &document.id,
                file,
                revision: document.revision,
            };
            let form = store
                .answer_form(&user.id, &page)
                .map_err(|e| WebError::from_store(&e))?;
            standing.for_person(session, state, &form, resolver)
        }
        _ => standing.for_reader(),
    }
}

/// The parts of the page as `form` has them now, for a reply to its script.
pub(crate) fn parts(
    store: &Store,
    state: &WebState,
    session: &Session,
    form: &AnswerForm,
) -> Result<String, WebError> {
    let document = store
        .document_info(&form.document_id)
        .map_err(|e| WebError::from_store(&e))?;
    let resolver = StoreResolver::of(store, &document, &session.view);
    let standing = Standing::load(store, state, &document, form.file.as_deref())?;
    let shown = standing.for_person(session, state, form, &resolver)?;
    Ok(shown.parts(form))
}

/// What waits in a document, and the answers that were sent to it.
struct Standing<'a> {
    document: &'a DocumentInfo,
    file: Option<&'a str>,
    waiting: Waiting,
    sets: Vec<StandingSet>,
    names: KeyNames,
    /// Whether the document is closed, and asks nobody.
    closed: bool,
    /// How many comments it has.
    comments: usize,
}

impl<'a> Standing<'a> {
    fn load(
        store: &Store,
        state: &WebState,
        document: &'a DocumentInfo,
        file: Option<&'a str>,
    ) -> Result<Self, WebError> {
        let failed = |e| WebError::from_store(&e);
        Ok(Self {
            document,
            file,
            waiting: store.questions_waiting(&document.id).map_err(failed)?,
            sets: store.answer_sets(&document.id).map_err(failed)?,
            names: KeyNames::load(store, state.options.current_key_names).map_err(failed)?,
            closed: state
                .options
                .board
                .closed_statuses
                .contains(&document.status),
            comments: super::comments::tab(store, &document.id).map_or(0, |tab| tab.live),
        })
    }

    /// The page of who may answer.
    fn for_person(
        &self,
        session: &Session,
        state: &WebState,
        form: &AnswerForm,
        resolver: &StoreResolver<'_>,
    ) -> Result<Answering, WebError> {
        let locked = form.locked;
        let accepted = locked && form.status == Some(AnswerStatus::Accepted);
        let total = form.questions.len();
        // Previous and Next lead to what can still change, or to every
        // question once nothing can.
        let free: Vec<bool> = form
            .questions
            .iter()
            .map(|asked| locked || asked.accepted_in().is_none())
            .collect();
        let mut questions = Vec::with_capacity(total);
        for (i, asked) in form.questions.iter().enumerate() {
            let mut rendered =
                markdown::render_question(&asked.question.text, resolver, &state.options.diagrams);
            rendered.needs_highlight &= state.options.code_highlighting;
            let place = Place {
                number: i + 1,
                total,
                back: free[..i].contains(&true),
                on: free[i + 1..].contains(&true),
            };
            let accepted_in = asked
                .accepted_in()
                .map(|id| SetLink::of(&self.document.id, id));
            questions.push(QuestionView::of(
                asked,
                place,
                locked,
                accepted_in,
                rendered,
            ));
        }
        let controls = questions
            .iter()
            .map(|question| (question.id.to_owned(), question.control(locked, accepted)))
            .collect();
        let mine = self
            .sets
            .iter()
            .find(|set| set.set.number == form.base)
            .filter(|_| form.status.is_some());
        let started = questions
            .iter()
            .filter(|q| q.accepted.is_none())
            .any(|q| q.given || q.changed || !q.comment.trim().is_empty())
            || form.says_something;
        let view = View {
            id: &self.document.id,
            file: self.file.unwrap_or_default(),
            user: session.admin.name(),
            csrf: &session.csrf,
            form,
            comments: self.comments,
            locked,
            accepted,
            started,
            sent: mine.map(|set| self.sent(set)),
            done: questions.iter().filter(|q| q.given).count(),
            total,
            open: questions
                .iter()
                .filter(|q| !locked && (q.needed || q.changed))
                .map(|q| q.id)
                .collect(),
            questions,
        };
        let line = match mine {
            Some(set) => self.own_line(set, &view),
            None => self.line(Some(&view)),
        };
        Ok(Answering {
            controls,
            top: self.top(line)?,
            side: written(&SideTemplate { view: &view })?,
            floating: written(&PanelTemplate { view: &view })?,
        })
    }

    /// The page of who may not: the answers that stand, to read.
    fn for_reader(&self) -> Result<Answering, WebError> {
        let mut controls = HashMap::new();
        // What somebody answered counts before what they left as suggested:
        // an accepted set may hold the suggestion, and the person's next
        // set their answer.
        for own in [true, false] {
            for set in self.standing() {
                for said in &set.set.row.answers {
                    if (AnswerFrom::sent(said) == AnswerFrom::Own) == own
                        && !set.changed.contains(&said.id)
                        && !controls.contains_key(&said.id)
                        && let Some(control) = self.said(set, said)
                    {
                        controls.insert(said.id.clone(), control);
                    }
                }
            }
        }
        Ok(Answering {
            controls,
            top: self.top(self.line(None))?,
            side: String::new(),
            floating: String::new(),
        })
    }

    /// The sets of the page's file that count, accepted ones first, then the
    /// newest.
    fn standing(&self) -> Vec<&StandingSet> {
        let mut sets: Vec<&StandingSet> = self
            .sets
            .iter()
            .filter(|set| {
                set.newer.is_none()
                    && set.status != AnswerStatus::Revoked
                    && match &set.file {
                        AnsweredFile::Main => self.file.is_none(),
                        AnsweredFile::File(file) => Some(file.as_str()) == self.file,
                        AnsweredFile::Gone(_) => false,
                    }
            })
            .collect();
        sets.sort_by_key(|set| {
            (
                set.status != AnswerStatus::Accepted,
                std::cmp::Reverse(set.set.number),
            )
        });
        sets
    }

    /// What a reader sees of `said`, an answer of `set`.
    fn said(&self, set: &StandingSet, said: &SentAnswer) -> Option<Control> {
        let answer = said.answer.as_deref().filter(|a| !a.trim().is_empty())?;
        let label = short(&label(&said.asked.kind, answer), CONTROL_CHARS);
        let text = match AnswerFrom::sent(said) {
            AnswerFrom::Previous => {
                format!("Answer from before the question changed, not confirmed: {label}")
            }
            AnswerFrom::Suggested => format!("Suggestion taken: {label}"),
            AnswerFrom::Own | AnswerFrom::Nothing => format!("Answered: {label}"),
        };
        let from = format!(
            "{} in {}-{}",
            set.set.author, self.document.id, set.set.number
        );
        Some(Control::Said { text, from })
    }

    fn sent(&self, set: &StandingSet) -> SentView {
        let number = set.set.number;
        SentView {
            id: format!("{}-{number}", self.document.id),
            href: format!("/admin/documents/{}/comments#c{number}", self.document.id),
            capsule: Capsule::of(set.status),
            revoke: format!(
                "/admin/documents/{}/answers/{number}/revoke",
                self.document.id
            ),
        }
    }

    fn name(&self, by: &Signed) -> String {
        self.names.author(&by.by, by.key.as_deref()).name
    }

    /// The question an agent returned `set` with, and who asks it.
    fn asks(&self, set: &StandingSet) -> Option<(String, String)> {
        let (by, question) = set.set.row.returned.as_ref()?;
        (set.status == AnswerStatus::Returned).then(|| (self.name(by), question.clone()))
    }

    /// The line for a person whose last answers are `set`.
    fn own_line(&self, set: &StandingSet, view: &View<'_>) -> Line {
        let row = &set.set.row;
        let mine = self.sent(set);
        let now = self.document.revision;
        let since = if now > row.revision {
            format!(
                ", at revision {}. The document is at revision {now} now, and no question has changed.",
                row.revision
            )
        } else {
            format!(", at revision {}.", row.revision)
        };
        let accepter = || {
            let by = row.accepted.as_ref().map(|by| self.name(by));
            by.unwrap_or_default()
        };
        let what = match set.status {
            AnswerStatus::Submitted => Mine::Submitted { since },
            AnswerStatus::Accepted if !view.locked => Mine::InPart {
                by: accepter(),
                accepted: view
                    .questions
                    .iter()
                    .filter(|q| q.accepted.is_some())
                    .count(),
                open: view.open.len(),
                first: view.open.first().map(|id| (*id).to_owned()),
            },
            AnswerStatus::Accepted => Mine::Accepted {
                by: accepter(),
                since,
                reply: link(
                    &format!("/admin/documents/{}/comments/new", self.document.id),
                    &[("reply_to", Some(&mine.id))],
                ),
            },
            AnswerStatus::Returned => {
                let (by, question) = self.asks(set).unwrap_or_default();
                Mine::Returned { by, question }
            }
            AnswerStatus::Feedback => Mine::Feedback {
                open: counted(view.open.len(), "question is", "questions are"),
                first: view.open.first().map(|id| (*id).to_owned()),
            },
            AnswerStatus::Revoked => Mine::Revoked {
                started: view.started,
                first: view.first(),
            },
            AnswerStatus::Outdated => Mine::outdated(set, view),
        };
        Line::Mine { sent: mine, what }
    }

    /// The line for a person who has not answered (`view`), or who cannot.
    fn line(&self, view: Option<&View<'_>>) -> Line {
        let waits = self.waiting.questions.iter();
        let count = waits
            .filter(|question| question.file.as_deref() == self.file)
            .count();
        let act = view.map(|view| (view.started, view.first()));
        if count > 0 {
            return match act {
                _ if self.closed && !act.as_ref().is_some_and(|(started, _)| *started) => {
                    Line::Nothing
                }
                Some((started, first)) => Line::Asks {
                    count: counted(count, "question", "questions"),
                    started,
                    first,
                },
                None => Line::Waits {
                    count: counted(count, "question waits", "questions wait"),
                },
            };
        }
        // The last one of whoever stands first: an accepted set stays while
        // a newer one of the same person waits.
        let standing = self.standing();
        let newest = standing.first().and_then(|first| {
            let theirs = standing.iter().filter(|set| set.set.user == first.set.user);
            theirs.max_by_key(|set| set.set.number)
        });
        match newest {
            Some(set) => Line::Answered {
                by: set.set.author.clone(),
                sent: self.sent(set),
                asks: self.asks(set),
                go_on: act.filter(|(started, _)| *started).map(|(_, first)| first),
            },
            None => Line::Nothing,
        }
    }

    /// The questions of the document's other files, on its main page.
    fn others(&self) -> Vec<OtherFile> {
        if self.closed || self.file.is_some() {
            return Vec::new();
        }
        let mut others: Vec<OtherFile> = Vec::new();
        let mut counts: Vec<usize> = Vec::new();
        for question in &self.waiting.questions {
            let Some(file) = &question.file else { continue };
            if let Some(i) = others.iter().position(|other| other.file == *file) {
                counts[i] += 1;
            } else {
                others.push(OtherFile {
                    what: String::new(),
                    file: file.clone(),
                    href: question_address(&self.document.id, Some(file), &question.id),
                });
                counts.push(1);
            }
        }
        for (other, count) in others.iter_mut().zip(counts) {
            other.what = counted(count, "question", "questions");
        }
        for set in &self.sets {
            let AnsweredFile::File(file) = &set.file else {
                continue;
            };
            if self.waiting.returned.contains(&set.set.number) {
                others.push(OtherFile {
                    what: format!("a question about the answers of {}", set.set.author),
                    file: file.clone(),
                    href: href(&self.document.id, Some(file), None, false),
                });
            }
        }
        others
    }

    fn top(&self, line: Line) -> Result<String, WebError> {
        written(&TopTemplate {
            line,
            others: self.others(),
        })
    }
}

fn written(template: &impl Template) -> Result<String, WebError> {
    template.render().map_err(|error| {
        tracing::error!(%error, "cannot write the questions of a page");
        WebError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    })
}

/// An answer to a question of `kind` as people read it.
fn label(kind: &Kind, answer: &str) -> String {
    match (kind, answer) {
        (Kind::YesNo, "yes") => "Yes".to_owned(),
        (Kind::YesNo, "no") => "No".to_owned(),
        _ => answer.to_owned(),
    }
}

/// `text` on one line, cut to `chars` characters.
fn short(text: &str, chars: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= chars {
        return line;
    }
    let cut: String = line.chars().take(chars - 1).collect();
    format!("{}…", cut.trim_end())
}

/// What stands behind a question.
enum Control {
    /// The button that opens it.
    Button {
        id: String,
        /// Its class: what the answer is.
        class: &'static str,
        text: String,
        /// The question's words, for the button's name.
        question: String,
    },
    /// What was answered, for who may not.
    Said {
        text: String,
        /// Whose answer it is, and in which comment.
        from: String,
    },
}

impl Control {
    fn html(&self, anchor: Option<&str>) -> String {
        let escape = markdown::escape;
        let anchor = anchor
            .map(|anchor| format!(" id=\"{}\"", escape(anchor)))
            .unwrap_or_default();
        match self {
            Self::Button {
                id,
                class,
                text,
                question,
            } => {
                let (id, text, question) = (escape(id), escape(text), escape(question));
                format!(
                    "<button type=\"button\" class=\"{class}\"{anchor} data-ua=\"{id}\" data-question=\"{question}\" aria-expanded=\"false\" aria-label=\"{text}, {id}: {question}\">{text}</button>"
                )
            }
            Self::Said { text, from } => format!(
                "<span class=\"ua-said\"{anchor} title=\"{}\">{}</span>",
                escape(from),
                escape(text)
            ),
        }
    }
}

/// Where answers stand, as a capsule: its word and its class.
pub(super) struct Capsule {
    pub(super) word: &'static str,
    pub(super) class: &'static str,
}

impl Capsule {
    pub(super) fn of(status: AnswerStatus) -> Self {
        let (word, class) = match status {
            AnswerStatus::Submitted => ("Submitted", "ua-cap-sent"),
            AnswerStatus::Feedback => ("Feedback", "badge-warn"),
            AnswerStatus::Returned => ("Returned", "badge-warn"),
            AnswerStatus::Accepted => ("Accepted", "badge-ok"),
            AnswerStatus::Outdated => ("Outdated", "ua-cap-old"),
            AnswerStatus::Revoked => ("Revoked", "badge-bad"),
        };
        Self { word, class }
    }
}

/// A set of answers, to name it.
struct SentView {
    /// The ID of its comment.
    id: String,
    href: String,
    capsule: Capsule,
    /// Where revoking it posts to.
    revoke: String,
}

/// A comment that holds answers, to link to.
struct SetLink {
    id: String,
    href: String,
}

impl SetLink {
    /// The comment `id`, such as `JD-1-2`, of `document`.
    fn of(document: &str, id: &str) -> Self {
        let number = id.rsplit('-').next().unwrap_or_default();
        Self {
            id: id.to_owned(),
            href: format!("/admin/documents/{document}/comments#c{number}"),
        }
    }
}

/// What the person's own last answers are doing.
enum Mine {
    Submitted {
        since: String,
    },
    Accepted {
        by: String,
        since: String,
        /// The page for a comment that answers it.
        reply: String,
    },
    /// An agent accepted some, and the rest can still be answered.
    InPart {
        by: String,
        accepted: usize,
        open: usize,
        /// The question to go on with; `None` when nothing needed is open.
        first: Option<String>,
    },
    Returned {
        by: String,
        question: String,
    },
    Feedback {
        open: String,
        /// The question to go on with; `None` when nothing is open.
        first: Option<String>,
    },
    Revoked {
        started: bool,
        first: String,
    },
    Outdated {
        what: String,
        revision: u64,
        /// The next one to look at; `None` once all are.
        first: Option<String>,
    },
}

impl Mine {
    /// The colour of its line: what asks for something has one of its own.
    fn tone(&self) -> &'static str {
        match self {
            Self::Submitted { .. } => "",
            Self::Accepted { .. } => " ok",
            _ => " ua-top-asks",
        }
    }

    fn outdated(set: &StandingSet, view: &View<'_>) -> Self {
        let known = |id: &String| set.set.row.answers.iter().any(|said| said.id == *id);
        let changed = set.changed.iter().filter(|id| known(id)).count();
        let new = set.changed.len() - changed;
        let mut what = Vec::new();
        if changed > 0 {
            what.push(counted(changed, "question changed", "questions changed"));
        }
        if new > 0 {
            what.push(counted(new, "question is new", "questions are new"));
        }
        let left = view
            .questions
            .iter()
            .find(|q| !q.given && set.changed.iter().any(|id| id == q.id));
        Self::Outdated {
            what: what.join(" and "),
            revision: set.set.row.revision,
            first: left.map(|question| question.id.to_owned()),
        }
    }
}

/// The line at the top of the page.
enum Line {
    Nothing,
    /// Questions wait for the person.
    Asks {
        count: String,
        started: bool,
        first: String,
    },
    /// Questions wait, and the reader cannot answer them.
    Waits {
        count: String,
    },
    /// Somebody else's answers stand.
    Answered {
        by: String,
        sent: SentView,
        /// Who returned them, with which question.
        asks: Option<(String, String)>,
        /// The question to go on with, for a person who has begun.
        go_on: Option<String>,
    },
    Mine {
        sent: SentView,
        what: Mine,
    },
}

/// Another file of the document, and what waits in it.
struct OtherFile {
    what: String,
    file: String,
    href: String,
}

#[derive(Template)]
#[template(path = "answers_top.html")]
struct TopTemplate {
    line: Line,
    others: Vec<OtherFile>,
}

#[derive(Template)]
#[template(path = "answers_side.html")]
struct SideTemplate<'a> {
    view: &'a View<'a>,
}

#[derive(Template)]
#[template(path = "answers_panel.html")]
struct PanelTemplate<'a> {
    view: &'a View<'a>,
}

/// The form of a person, with what its parts need.
struct View<'a> {
    id: &'a str,
    /// The file's path; empty for the main file.
    file: &'a str,
    user: &'a str,
    csrf: &'a str,
    form: &'a AnswerForm,
    comments: usize,
    locked: bool,
    /// Whether the whole of their last set is accepted, with nothing left
    /// to answer.
    accepted: bool,
    /// Whether the person has answered or said anything that is not sent,
    /// or has something to look at again.
    started: bool,
    /// Their last answers, while the comment is there.
    sent: Option<SentView>,
    done: usize,
    total: usize,
    /// The questions that keep the answers from being submitted.
    open: Vec<&'a str>,
    questions: Vec<QuestionView<'a>>,
}

impl View<'_> {
    /// Whether an agent accepted answers to some of the questions.
    fn has_accepted(&self) -> bool {
        self.questions.iter().any(|q| q.accepted.is_some())
    }

    /// The question to start or go on with: the first without an answer.
    fn first(&self) -> String {
        let mut free = self.questions.iter().filter(|q| q.accepted.is_none());
        free.clone()
            .find(|question| !question.given)
            .or_else(|| free.next())
            .map(|question| question.id.to_owned())
            .unwrap_or_default()
    }

    /// The questions that keep the answers from being submitted, in words.
    fn still_open(&self) -> String {
        format!(
            "{} still to answer: {}",
            counted(self.open.len(), "question", "questions"),
            self.open.join(", ")
        )
    }

    /// The questions with an answer that the file asks no more, in words.
    fn no_longer_asked(&self) -> String {
        let gone = self.form.gone.join(", ");
        if self.form.gone.len() == 1 {
            format!("{gone} is no longer asked, so its answer is left out.")
        } else {
            format!("{gone} are no longer asked, so their answers are left out.")
        }
    }

    /// The groups of the check before sending, those with a question.
    fn groups(&self) -> Vec<Group<'_>> {
        [
            (
                "previous",
                "Your answers from before the question changed",
                Some(AnswerFrom::Previous),
            ),
            ("own", "Your answers", Some(AnswerFrom::Own)),
            (
                "suggested",
                "Suggestions you have not confirmed",
                Some(AnswerFrom::Suggested),
            ),
            ("none", "Left without an answer", Some(AnswerFrom::Nothing)),
            ("accepted", "Accepted already", None),
        ]
        .into_iter()
        .map(|(name, title, from)| Group {
            name,
            title,
            questions: self
                .questions
                .iter()
                .filter(|q| from == q.accepted.is_none().then_some(q.from))
                .collect(),
        })
        .filter(|group| !group.questions.is_empty())
        .collect()
    }
}

/// A group of the check before sending.
struct Group<'a> {
    name: &'static str,
    title: &'static str,
    questions: Vec<&'a QuestionView<'a>>,
}

/// A question of the form.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one fact that the template asks for by name"
)]
struct QuestionView<'a> {
    id: &'a str,
    place: Place,
    /// Where its answer was accepted, for one that stays as it is while
    /// others are open.
    accepted: Option<SetLink>,
    /// The question, rendered, and its words alone.
    html: String,
    /// highlight.js's address when the question has code for it.
    highlight: Option<&'static str>,
    words: String,
    kind: &'static str,
    required: bool,
    /// Changes with what the form asks.
    asked: String,
    /// [`FormQuestion::links`] as JSON, which the page's script sends back
    /// with an answer; `None` for a question without links.
    links: Option<String>,
    /// Where the answer filled in comes from. One the person emptied is
    /// none.
    from: AnswerFrom,
    /// Whether the person has answered it as it is now.
    given: bool,
    /// Whether it still needs an answer before submitting.
    needed: bool,
    /// Whether it changed since the person answered it.
    changed: bool,
    answer: &'a str,
    /// The answer as people read it.
    said: String,
    choices: Vec<Choice<'a>>,
    /// The field for an answer that is none of the choices.
    own: Option<Own<'a>>,
    /// The suggestion, where no choice shows it.
    suggestion: Option<&'a str>,
    comment: &'a str,
    earlier: Option<Earlier>,
}

/// Where a question stands among those of its file.
struct Place {
    /// From 1.
    number: usize,
    total: usize,
    /// Whether Previous leads to another one, and Next.
    back: bool,
    on: bool,
}

struct Choice<'a> {
    value: &'a str,
    label: String,
    checked: bool,
    suggested: bool,
}

struct Own<'a> {
    value: &'a str,
    checked: bool,
}

/// The answer from before the question changed.
struct Earlier {
    said: String,
    revision: u64,
    /// The question's words then, when they are others now.
    was: Option<String>,
    fits: bool,
    gone: bool,
    /// Whether the person had left it without an answer.
    emptied: bool,
    /// What the question takes now.
    takes: &'static str,
}

impl<'a> QuestionView<'a> {
    fn of(
        asked: &'a FormQuestion,
        place: Place,
        locked: bool,
        accepted: Option<SetLink>,
        rendered: markdown::Rendered,
    ) -> Self {
        let FormQuestion {
            question, shown, ..
        } = asked;
        let answer = shown.answer.as_str();
        let empty = answer.trim().is_empty();
        let words = markdown::plain(&question.text);
        let listed = choices_of(&question.kind);
        let is_listed = listed.contains(&answer);
        let suggestion = question.suggestion.as_deref();
        let is_other = matches!(question.kind, Kind::Select { strict: false, .. });
        Self {
            id: &question.id,
            place,
            accepted,
            highlight: highlight_src(&rendered),
            html: rendered.html,
            kind: question.kind.name(),
            required: question.required,
            asked: fingerprint(asked),
            links: (!asked.links.is_empty()).then(|| serde_json::json!(asked.links).to_string()),
            from: if empty {
                AnswerFrom::Nothing
            } else {
                shown.from
            },
            given: !locked && !empty && shown.from == AnswerFrom::Own,
            needed: !locked && asked.is_needed(),
            changed: !locked && asked.needs_a_look(),
            answer,
            said: label(&question.kind, answer),
            suggestion: suggestion.filter(|suggestion| !listed.contains(suggestion)),
            choices: listed
                .into_iter()
                .map(|value| Choice {
                    value,
                    label: label(&question.kind, value),
                    checked: value == answer,
                    suggested: suggestion == Some(value),
                })
                .collect(),
            own: is_other.then_some(Own {
                value: if is_listed { "" } else { answer },
                checked: !is_listed && !empty,
            }),
            comment: &shown.comment,
            earlier: shown
                .earlier
                .as_ref()
                .map(|earlier| Earlier::of(earlier, &question.kind, &words)),
            words,
        }
    }

    /// The button behind the question.
    fn control(&self, locked: bool, accepted: bool) -> Control {
        let answer = |chars| short(&self.said, chars);
        let (class, text) = if self.changed {
            let text = if self.from == AnswerFrom::Previous {
                format!("Look again: {}", answer(AGAIN_CHARS))
            } else {
                "Look again".to_owned()
            };
            ("ua ua-changed", text)
        } else if self.accepted.is_some() {
            ("ua ua-done", format!("Accepted: {}", answer(CONTROL_CHARS)))
        } else if self.given {
            ("ua ua-done", format!("✓ {}", answer(CONTROL_CHARS)))
        } else if !locked {
            ("ua", "Answer".to_owned())
        } else if self.from == AnswerFrom::Nothing {
            ("ua", "Not answered".to_owned())
        } else if self.from == AnswerFrom::Previous {
            ("ua", format!("Not confirmed: {}", answer(CONTROL_CHARS)))
        } else {
            let word = if accepted { "Accepted" } else { "Sent" };
            ("ua ua-done", format!("{word}: {}", answer(CONTROL_CHARS)))
        };
        Control::Button {
            id: self.id.to_owned(),
            class,
            text,
            question: short(&self.words, NAME_CHARS),
        }
    }

    /// What a row of the right panel says; empty for a question without an
    /// answer.
    fn row(&self, locked: bool) -> String {
        if self.changed {
            "changed, look again".to_owned()
        } else if self.accepted.is_some() {
            format!("{}, accepted", short(&self.said, ROW_CHARS))
        } else if locked && self.from == AnswerFrom::Previous {
            format!("{}, not confirmed", short(&self.said, ROW_CHARS))
        } else if self.given || (locked && self.from != AnswerFrom::Nothing) {
            short(&self.said, ROW_CHARS)
        } else {
            String::new()
        }
    }

    fn anchor(&self) -> String {
        question_anchor(self.id)
    }

    /// Whether the answer is the agent's suggestion, which the person has
    /// not made theirs.
    fn is_suggested(&self) -> bool {
        self.from == AnswerFrom::Suggested
    }

    fn is_previous(&self) -> bool {
        self.from == AnswerFrom::Previous
    }

    fn is_own(&self) -> bool {
        self.from == AnswerFrom::Own
    }
}

impl Earlier {
    fn of(earlier: &EarlierAnswer, now: &Kind, words: &str) -> Self {
        let given = &earlier.given;
        let was = markdown::plain(&given.asked.text);
        Self {
            said: label(&given.asked.kind, &given.answer),
            revision: given.revision,
            was: (was != words).then_some(was),
            fits: earlier.fits,
            gone: earlier.gone,
            emptied: given.answer.trim().is_empty(),
            takes: match now {
                Kind::YesNo => "yes or no",
                Kind::Number => "a number",
                Kind::Select { .. } => "one of its choices",
                Kind::Text => "a text",
            },
        }
    }
}

/// The choices the form lists. An agent that writes Other among them means
/// the field that the form has by itself.
fn choices_of(kind: &Kind) -> Vec<&str> {
    match kind {
        Kind::YesNo => vec!["yes", "no"],
        Kind::Select { choices, strict } => choices
            .iter()
            .map(String::as_str)
            .filter(|choice| *strict || !choice.eq_ignore_ascii_case("other"))
            .collect(),
        Kind::Text | Kind::Number => Vec::new(),
    }
}

/// Changes with what the form of `asked` asks, what its links lead to
/// included, and not with its answer.
fn fingerprint(asked: &FormQuestion) -> String {
    let question = &asked.question;
    let asks = serde_json::json!([
        question.text,
        question.kind.name(),
        question.kind.choices(),
        question.suggestion,
        question.required,
        asked.links,
    ]);
    crate::auth::hex(&Sha256::digest(asks.to_string().as_bytes())[..8])
}
