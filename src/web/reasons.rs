//! Why a document needs a person now, as the Board's cards, their preview,
//! the Overview and the link map say it: its `attention` flag, and what
//! its files ask an approval for (JD-173 REQ-01).

use crate::store::ApprovalRequested;

/// The longest reason the Board shows, in characters.
pub(crate) const REASON_CHARS: usize = 80;

/// At least one reason, each a line of text: the flag's, then one for the
/// requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reasons(Vec<String>);

impl Reasons {
    /// The reasons of a document with `flag`, whose files ask `requests`;
    /// `None` when it needs nobody. Several requests are one line: the
    /// first one's text, and how many more there are.
    pub(crate) fn of(flag: Option<String>, requests: &[ApprovalRequested]) -> Option<Self> {
        let mut lines: Vec<String> = flag.into_iter().collect();
        if let [first, more @ ..] = requests {
            let more = match more.len() {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            lines.push(format!("Approval requested: {}{more}", cut(&first.text)));
        }
        (!lines.is_empty()).then_some(Self(lines))
    }

    pub(crate) fn lines(&self) -> &[String] {
        &self.0
    }

    /// Every reason on one line, for the card's `data-attention`, which the
    /// Board's refresh compares.
    pub(crate) fn joined(&self) -> String {
        self.0.join(" · ")
    }
}

/// `text` without the spaces around it, cut to [`REASON_CHARS`].
pub(crate) fn cut(text: &str) -> String {
    text.trim().chars().take(REASON_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(text: &str) -> ApprovalRequested {
        ApprovalRequested {
            file: None,
            text: text.to_owned(),
            revision: 1,
        }
    }

    #[test]
    fn the_flag_comes_first_and_the_requests_are_one_line() {
        assert_eq!(Reasons::of(None, &[]), None);
        let one = Reasons::of(None, &[asks(" Approve this plan ")]);
        assert_eq!(
            one.map(|reasons| reasons.joined()),
            Some("Approval requested: Approve this plan".to_owned())
        );
        let all = Reasons::of(
            Some("Decide".to_owned()),
            &[asks("A"), asks("B"), asks("C")],
        );
        assert_eq!(
            all.as_ref().map(Reasons::lines),
            Some(
                [
                    "Decide".to_owned(),
                    "Approval requested: A (and 2 more)".to_owned()
                ]
                .as_slice()
            )
        );
        assert_eq!(
            all.map(|reasons| reasons.joined()),
            Some("Decide · Approval requested: A (and 2 more)".to_owned())
        );
    }

    #[test]
    fn a_long_request_is_cut() {
        let long = Reasons::of(None, &[asks(&"x".repeat(100))]);
        let shown = format!("Approval requested: {}", "x".repeat(REASON_CHARS));
        assert_eq!(long.map(|reasons| reasons.joined()), Some(shown));
    }
}
