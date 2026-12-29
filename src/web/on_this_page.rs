//! "On this page", the headings listed beside a document and a skill
//! (JD-173 REQ-11).

use crate::document::headings::Heading;

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    /// How many levels below the page's highest heading: 0 to 5.
    pub(crate) step: u8,
    pub(crate) text: String,
    pub(crate) id: String,
}

/// The headings of a page down to level `depth` (`admin.web_toc_depth`),
/// in order. The deeper ones keep their addresses on the page.
pub(crate) fn listed(headings: Vec<Heading>, depth: u32) -> Vec<Listed> {
    let highest = headings.iter().map(|h| h.level).min().unwrap_or(1);
    headings
        .into_iter()
        .filter(|heading| u32::from(heading.level) <= depth)
        .map(|heading| Listed {
            step: heading.level - highest,
            text: heading.text,
            id: heading.id,
        })
        .collect()
}
