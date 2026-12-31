//! Why a document needs a person now, as the Board's cards, their preview,
//! the Overview and the link map say it: what its files ask an approval for
//! (JD-173 REQ-01), its questions that wait for an answer (JD-179 D-15) and
//! its `attention` flag.

use crate::store::{self, ApprovalRequested, DocumentInfo, Store, Waiting};

/// The longest reason the Board shows, in characters.
pub(crate) const REASON_CHARS: usize = 80;

/// What a reason is, the most pressing first: its mark and its colour, and
/// the order of a document's reasons (JD-179 REQ-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReasonKind {
    /// What the document asks an approval for: orange.
    Request,
    /// Questions that wait for an answer: blue-green.
    Questions,
    /// The `attention` flag: the theme's warning colour.
    Flag,
}

/// At least one reason, each a line, in the order of [`ReasonKind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reasons(Vec<Reason>);

/// One line, which its mark and colour tell apart from the other kinds
/// (JD-173 AMD01-D-09).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reason {
    pub(crate) text: String,
    kind: ReasonKind,
}

impl Reason {
    pub(crate) fn is_request(&self) -> bool {
        self.kind == ReasonKind::Request
    }

    pub(crate) fn is_questions(&self) -> bool {
        self.kind == ReasonKind::Questions
    }

    pub(crate) fn is_flag(&self) -> bool {
        self.kind == ReasonKind::Flag
    }
}

impl Reasons {
    /// The reasons of a document with `flag`, whose files ask `requests`
    /// and whose questions wait as `waiting` says; `None` when it needs
    /// nobody. Several requests are one line: the first one's text, and how
    /// many more there are.
    pub(crate) fn of(
        flag: Option<String>,
        requests: &[ApprovalRequested],
        waiting: &Waiting,
    ) -> Option<Self> {
        let request = requests.split_first().map(|(first, more)| {
            let more = match more.len() {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            format!("Approval requested: {}{more}", cut(&first.text))
        });
        let lines: Vec<Reason> = [
            (ReasonKind::Request, request),
            (ReasonKind::Questions, questions(waiting)),
            (ReasonKind::Flag, flag),
        ]
        .into_iter()
        .filter_map(|(kind, text)| text.map(|text| Reason { text, kind }))
        .collect();
        (!lines.is_empty()).then_some(Self(lines))
    }

    pub(crate) fn lines(&self) -> &[Reason] {
        &self.0
    }

    /// The class of a lit card's colour, that of its first reason; none for
    /// a flag alone.
    pub(crate) fn light(&self) -> &'static str {
        match self.0.first().map(|reason| reason.kind) {
            Some(ReasonKind::Request) => " bcard-request",
            Some(ReasonKind::Questions) => " bcard-questions",
            Some(ReasonKind::Flag) | None => "",
        }
    }

    /// Every reason on one line, for the card's `data-attention`, which the
    /// Board's refresh compares.
    pub(crate) fn joined(&self) -> String {
        let texts: Vec<&str> = self.0.iter().map(|reason| reason.text.as_str()).collect();
        texts.join(" · ")
    }
}

/// What the questions of `document` wait for; nothing when its status is in
/// `closed`, for a closed document asks nobody (JD-179 REQ-09).
pub(crate) fn waiting(
    store: &Store,
    document: &DocumentInfo,
    closed: &[String],
) -> Result<Waiting, store::Error> {
    if closed.contains(&document.status) {
        return Ok(Waiting::default());
    }
    store.questions_waiting(&document.id)
}

/// How many questions wait, and the sets an agent asks about. They are
/// "still open" when feedback left every one of them.
fn questions(waiting: &Waiting) -> Option<String> {
    let asked = &waiting.questions;
    let open = match asked.len() {
        0 => None,
        n => {
            let left_open = asked.iter().all(|question| question.left_open);
            let to_do = if left_open { "still open" } else { "for you" };
            Some(format!("{} {to_do}", counted(n, "question", "questions")))
        }
    };
    let returned = match waiting.returned.len() {
        0 => None,
        1 => Some("a question about your answers".to_owned()),
        n => Some(format!("{n} questions about your answers")),
    };
    match (open, returned) {
        (Some(open), Some(returned)) => Some(format!("{open}, and {returned}")),
        (None, Some(returned)) => Some(returned.replacen("a q", "A q", 1)),
        (open, None) => open,
    }
}

/// `count` with its word: `1 question`, `2 questions`.
pub(crate) fn counted(count: usize, one: &str, more: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { more })
}

/// `text` without the spaces around it, cut to [`REASON_CHARS`].
pub(crate) fn cut(text: &str) -> String {
    text.trim().chars().take(REASON_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::WaitingQuestion;

    fn asks(text: &str) -> ApprovalRequested {
        ApprovalRequested {
            file: None,
            text: text.to_owned(),
            revision: 1,
        }
    }

    /// `open` questions that feedback left open, `new` ones nobody
    /// answered, and `returned` sets.
    fn waits(open: usize, new: usize, returned: u64) -> Waiting {
        let question = |n: usize| WaitingQuestion {
            file: None,
            id: format!("D-{n}"),
            left_open: n < open,
        };
        Waiting {
            questions: (0..open + new).map(question).collect(),
            returned: (0..returned).collect(),
        }
    }

    /// The reasons' texts, by kind, and the card's colour.
    fn shown(reasons: Option<Reasons>) -> Option<(Vec<(ReasonKind, String)>, &'static str)> {
        reasons.map(|reasons| {
            let light = reasons.light();
            let lines = reasons.0.into_iter().map(|line| (line.kind, line.text));
            (lines.collect(), light)
        })
    }

    #[test]
    fn the_reasons_stand_in_the_order_of_their_kinds() {
        let none = Waiting::default();
        assert_eq!(Reasons::of(None, &[], &none), None);
        let request = (ReasonKind::Request, "Approval requested: A".to_owned());
        let questions = (ReasonKind::Questions, "2 questions for you".to_owned());
        let flag = (ReasonKind::Flag, "Decide".to_owned());
        for asked in [false, true] {
            for waited in [false, true] {
                for flagged in [false, true] {
                    let requests = if asked { vec![asks(" A ")] } else { Vec::new() };
                    let waiting = if waited { waits(0, 2, 0) } else { none.clone() };
                    let of = Reasons::of(flagged.then(|| "Decide".to_owned()), &requests, &waiting);
                    let mut lines = Vec::new();
                    lines.extend(asked.then(|| request.clone()));
                    lines.extend(waited.then(|| questions.clone()));
                    lines.extend(flagged.then(|| flag.clone()));
                    let light = match (asked, waited) {
                        (true, _) => " bcard-request",
                        (false, true) => " bcard-questions",
                        (false, false) => "",
                    };
                    let expected = (!lines.is_empty()).then_some((lines, light));
                    assert_eq!(shown(of), expected);
                }
            }
        }
        let three = [asks("A"), asks("B"), asks("C")];
        let all = Reasons::of(Some("Decide".to_owned()), &three, &waits(0, 1, 0));
        assert_eq!(
            all.map(|reasons| reasons.joined()),
            Some("Approval requested: A (and 2 more) · 1 question for you · Decide".to_owned())
        );
    }

    #[test]
    fn questions_say_how_many_wait_and_what_came_back() {
        for (open, new, returned, text) in [
            (0, 1, 0, "1 question for you"),
            (0, 4, 0, "4 questions for you"),
            (1, 0, 0, "1 question still open"),
            (3, 0, 0, "3 questions still open"),
            (1, 1, 0, "2 questions for you"),
            (0, 0, 1, "A question about your answers"),
            (0, 0, 2, "2 questions about your answers"),
            (
                0,
                1,
                1,
                "1 question for you, and a question about your answers",
            ),
            (
                2,
                0,
                2,
                "2 questions still open, and 2 questions about your answers",
            ),
        ] {
            let says = questions(&waits(open, new, returned));
            assert_eq!(says.as_deref(), Some(text));
        }
        assert_eq!(questions(&Waiting::default()), None);
    }

    #[test]
    fn a_long_request_is_cut() {
        let long = Reasons::of(None, &[asks(&"x".repeat(100))], &Waiting::default());
        let shown = format!("Approval requested: {}", "x".repeat(REASON_CHARS));
        assert_eq!(long.map(|reasons| reasons.joined()), Some(shown));
    }
}
