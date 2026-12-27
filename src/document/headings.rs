//! The headings of a Markdown file and their addresses on its page (JD-164
//! D-18): one function for the page, which gives each heading its `id`,
//! and for the quick links that name one.

use std::collections::HashMap;

use pulldown_cmark::{Event, Tag, TagEnd};

use super::front_matter;
use super::links::{MAX_HEADING_CHARS, ShownText};

/// A heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// 1 to 6.
    pub level: u8,
    /// Its text.
    pub text: String,
    /// Its `id` on the page: `h-<slug>`, one of its own.
    pub id: String,
}

impl Heading {
    /// Its text for a link's label: spaces collapsed, cut at
    /// [`MAX_HEADING_CHARS`] characters, as a file's first heading is.
    #[must_use]
    pub fn label(&self) -> String {
        one_line(&self.text)
            .chars()
            .take(MAX_HEADING_CHARS)
            .collect()
    }
}

/// `text` with each run of spaces as one.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The headings among `events`, in order, each with an address of its own.
#[must_use]
pub fn headings(events: &[Event<'_>]) -> Vec<Heading> {
    let mut found = Vec::new();
    let mut ids = HashMap::new();
    let mut open: Option<(u8, String)> = None;
    for event in events {
        match event {
            Event::Start(Tag::Heading { level, .. }) => open = Some((*level as u8, String::new())),
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, text)) = open.take() {
                    let text = text.trim().to_owned();
                    let id = unique(&mut ids, format!("h-{}", slug(&text)));
                    found.push(Heading { level, text, id });
                }
            }
            Event::Text(part) | Event::Code(part) => {
                if let Some((_, text)) = &mut open {
                    text.push_str(part);
                }
            }
            _ => {}
        }
    }
    found
}

/// `base`, or the first of `base-2`, `base-3`, ... no earlier heading has.
/// `ids` holds the addresses given, each with the last number tried on it.
fn unique(ids: &mut HashMap<String, usize>, base: String) -> String {
    let Some(&last) = ids.get(&base) else {
        ids.insert(base.clone(), 1);
        return base;
    };
    let mut n = last;
    loop {
        n += 1;
        let id = format!("{base}-{n}");
        if !ids.contains_key(&id) {
            ids.insert(id.clone(), 1);
            ids.insert(base, n);
            return id;
        }
    }
}

/// A heading's slug: lower case, letters and digits kept, runs of other
/// characters as one `-`.
#[must_use]
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if (c.is_whitespace() || c == '-' || c == '_') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "section".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// A file's headings, to find the one a quick link names.
#[derive(Debug, Default)]
pub struct Headings {
    list: Vec<Heading>,
    /// The first heading with each text or address, in lower case.
    names: HashMap<String, usize>,
    /// The first heading that opens with each ID, in lower case.
    leading: HashMap<String, usize>,
}

impl Headings {
    /// The headings of a document file (front matter and body) or a body
    /// alone, as its page shows them.
    #[must_use]
    pub fn of(markdown: &str) -> Self {
        let body = front_matter::split(markdown).map_or(markdown, |(_, body)| body);
        let list = headings(&ShownText::of(body).events());
        let mut names = HashMap::new();
        let mut leading = HashMap::new();
        // One with no text shows nothing to name.
        for (n, heading) in list.iter().enumerate().filter(|(_, h)| !h.text.is_empty()) {
            let address = heading.id.strip_prefix("h-").unwrap_or(&heading.id);
            for name in [
                &one_line(&heading.text).to_lowercase(),
                address,
                &heading.id,
            ] {
                names.entry(name.to_owned()).or_insert(n);
            }
            if let Some(id) = leading_id(&heading.text) {
                leading.entry(id.to_lowercase()).or_insert(n);
            }
        }
        Self {
            list,
            names,
            leading,
        }
    }

    /// The heading `written` names, ignoring case: the first with that text
    /// or address (`scope-2`, the second "Scope"), else the first that
    /// opens with that ID (`STEP-03` for "STEP-03 - Search").
    #[must_use]
    pub fn find(&self, written: &str) -> Option<&Heading> {
        let wanted = one_line(written).to_lowercase();
        let at = self
            .names
            .get(&wanted)
            .or_else(|| self.leading.get(&wanted))?;
        self.list.get(*at)
    }
}

/// The ID a heading opens with: its first word, without the punctuation
/// around it, when it has a digit (`STEP-03`, `R1-MAJ-01`, the `7` of
/// "7. Decisions").
fn leading_id(text: &str) -> Option<&str> {
    let word = text.split_whitespace().next()?;
    let id = word.trim_matches(|c: char| !c.is_alphanumeric());
    id.contains(|c: char| c.is_ascii_digit()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(body: &str) -> Vec<String> {
        Headings::of(body).list.into_iter().map(|h| h.id).collect()
    }

    fn found(body: &str, written: &str) -> Option<String> {
        Headings::of(body).find(written).map(|h| h.id.clone())
    }

    #[test]
    fn each_heading_has_an_address_of_its_own() {
        assert_eq!(
            ids("# Scope\n\n## The `check` *tool*\n\n## Scope\n\n# ?\n\nScope\n===\n"),
            [
                "h-scope",
                "h-the-check-tool",
                "h-scope-2",
                "h-section",
                "h-scope-3"
            ]
        );
        // A heading whose own address is taken gets the next free one.
        assert_eq!(
            ids("# Scope\n\n# Scope\n\n# Scope 2\n\n# Scope\n\n# Scope 2\n"),
            [
                "h-scope",
                "h-scope-2",
                "h-scope-2-2",
                "h-scope-3",
                "h-scope-2-3"
            ]
        );
    }

    #[test]
    fn front_matter_code_and_hidden_text_hold_no_heading() {
        assert_eq!(
            ids("---\ntitle: x\n# not\n---\n\n```\n# not\n```\n\n# One %%hidden%%\n"),
            ["h-one"]
        );
        assert_eq!(ids("> [!note] Title\n> ## Inside\n"), ["h-inside"]);
    }

    #[test]
    fn a_heading_is_found_by_its_text_then_its_address_then_its_id() {
        let plan = "# Delivery plan\n\n## 7. Decisions\n\n## Scope\n\n### STEP-03 - Search\n\n\
                    ### STEP-04: `check_for_changes`\n\n### R1-MAJ-01 - Title\n\n## scope\n\n\
                    ## [0.7.7] - 2026-12-26\n\n### STEP-03 again\n\n### 7.1 Detail\n";
        for (written, id) in [
            ("Scope", "h-scope"),
            ("SCOPE", "h-scope"),
            ("7.  decisions", "h-7-decisions"),
            ("scope-2", "h-scope-2"),
            ("h-scope-2", "h-scope-2"),
            ("STEP-03 - Search", "h-step-03-search"),
            ("step-03-search", "h-step-03-search"),
            ("STEP-03", "h-step-03-search"),
            ("step-04", "h-step-04-check_for_changes"),
            ("R1-MAJ-01", "h-r1-maj-01-title"),
            ("7", "h-7-decisions"),
            ("7.1", "h-71-detail"),
            ("0.7.7", "h-077-2026-12-26"),
        ] {
            let expected = id.replace('_', "-");
            assert_eq!(found(plan, written), Some(expected), "{written}");
        }
        // Part of an ID, a first word with no digit, and other parts of
        // the text name nothing.
        for written in [
            "R1", "STEP-0", "STEP", "Delivery", "Search", "plan", "0.7", "",
        ] {
            assert_eq!(found(plan, written), None, "{written}");
        }
    }

    #[test]
    fn a_text_or_address_wins_over_an_id_and_the_first_heading_over_later_ones() {
        assert_eq!(
            found("# STEP-1 first\n\n# STEP-1\n", "step-1"),
            Some("h-step-1".to_owned())
        );
        assert_eq!(
            found("# Part 2\n\n# Part\n\n# Part\n", "part-2"),
            Some("h-part-2".to_owned())
        );
        // No text, no name.
        assert_eq!(found("#\n", "section"), None);
    }

    #[test]
    fn a_label_is_one_line_of_at_most_200_characters() {
        let long = Headings::of(&format!("# {}\n", "x".repeat(300)));
        let heading = &long.list[0];
        assert_eq!(heading.label().chars().count(), 200);
        assert_eq!(heading.text.chars().count(), 300);
    }
}
