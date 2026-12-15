//! Links in a Markdown body, found with the parser and options the web
//! interface renders with, so a link the page shows is found and text in a
//! code span or a fenced block never is: wiki links, bare document IDs
//! (`JD-12`) and quick links (`((JD-12))`, JD-138 D-02 and D-12).

use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

use super::{FilePath, MAX_KEY_LEN, is_project_key};

/// What a quick link names in its document (JD-138 D-02, D-12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickTarget {
    /// `((JD-88))`: the document at its latest revision.
    Document,
    /// `((JD-88r2))`: the document at revision 2.
    Revision(u64),
    /// `((JD-88-12))`: comment 12 of the document.
    Comment(u64),
    /// `((JD-137/<path>))` or `((JD-137r61/<path>))`: a file of the
    /// document, at the latest revision or at revision N. The path is as
    /// written, without a `.md` suffix.
    File {
        /// The revision, when one is given.
        revision: Option<u64>,
        /// The path (or a short form), as written.
        path: String,
    },
}

/// A quick link: a document ID and what it names in that document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickLink {
    /// The document's ID, as written (upper case).
    pub id: String,
    /// What it names.
    pub target: QuickTarget,
}

/// What text starting with `((` turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickParse {
    /// A quick link.
    Link(QuickLink),
    /// The shape of a quick link to a file that can never be one (a `#`, a
    /// path no file can have, a comment with a file): it stays text as a
    /// whole, so no part of it is linked (D-12).
    Text,
}

/// The quick link at the start of `text`, if it starts with one, and its
/// length in bytes: `((JD-88))`, `((JD-88r2))`, `((JD-88-12))`,
/// `((JD-137/<path>))` and `((JD-137r61/<path>))`. The key is upper case
/// and `r` lower case, as written; a path ends at the last `)` of the
/// first run of two or more `)` after it, so a name may hold `)`
/// (`((JD-1/notes/x (draft)))`), and never spans a line.
///
/// # Examples
///
/// ```
/// use joedocs::document::links::{QuickParse, QuickTarget, quick_link_at};
///
/// let Some((QuickParse::Link(link), len)) = quick_link_at("((JD-88r2)) and") else {
///     panic!("a quick link");
/// };
/// assert_eq!((link.id.as_str(), link.target, len), ("JD-88", QuickTarget::Revision(2), 11));
/// assert_eq!(quick_link_at("((jd-88))"), None);
/// ```
#[must_use]
pub fn quick_link_at(text: &str) -> Option<(QuickParse, usize)> {
    let rest = text.strip_prefix("((")?;
    let key_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .count();
    if key_len == 0 || key_len > MAX_KEY_LEN || !is_project_key(&rest[..key_len]) {
        return None;
    }
    let after_key = rest[key_len..].strip_prefix('-')?;
    let (number, after_id) = digits(after_key)?;
    let id = format!("{}-{number}", &rest[..key_len]);
    let mut at = 2 + key_len + 1 + number.len();
    let link = |target| QuickParse::Link(QuickLink { id, target });
    let (extra, after) = match after_id.as_bytes().first() {
        Some(b'r') => {
            let (n, after) = digits(&after_id[1..])?;
            at += 1 + n.len();
            (Some(Extra::Revision(n.parse().ok()?)), after)
        }
        Some(b'-') => {
            let (n, after) = digits(&after_id[1..])?;
            at += 1 + n.len();
            (Some(Extra::Comment(n.parse().ok()?)), after)
        }
        _ => (None, after_id),
    };
    if after.starts_with("))") {
        let target = match extra {
            None => QuickTarget::Document,
            Some(Extra::Revision(n)) => QuickTarget::Revision(n),
            Some(Extra::Comment(n)) => QuickTarget::Comment(n),
        };
        return Some((link(target), at + 2));
    }
    let raw = after.strip_prefix('/')?;
    let close = raw.find("))")?;
    let mut end = close + 2;
    while raw[end..].starts_with(')') {
        end += 1;
    }
    let path = &raw[..end - 2];
    if path.contains(['\n', '\r']) {
        return None;
    }
    let len = at + 1 + end;
    let revision = match extra {
        Some(Extra::Comment(_)) => return Some((QuickParse::Text, len)),
        Some(Extra::Revision(n)) => Some(n),
        None => None,
    };
    // A path no client may give is no file's: it stays text (D-12). The
    // main file's stem is allowed here, and resolved against the document.
    match FilePath::parse_client(path, "") {
        Ok(parsed) => Some((
            link(QuickTarget::File {
                revision,
                path: parsed.as_str(),
            }),
            len,
        )),
        Err(_) => Some((QuickParse::Text, len)),
    }
}

/// A revision or comment number after the ID.
enum Extra {
    Revision(u64),
    Comment(u64),
}

/// The ASCII digits at the start of `text` (at least one) and the rest.
fn digits(text: &str) -> Option<(&str, &str)> {
    let n = text.bytes().take_while(u8::is_ascii_digit).count();
    (n > 0).then(|| text.split_at(n))
}

/// A document ID (`KEY-123`) at the start of `text`, ending at a word
/// boundary: the bare-ID rule of the renderer and of the links table.
#[must_use]
pub fn document_id_at(text: &str) -> Option<&str> {
    let key_len = text
        .bytes()
        .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .count();
    if key_len == 0 || key_len > MAX_KEY_LEN {
        return None;
    }
    let rest = text[key_len..].strip_prefix('-')?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let end = key_len + 1 + digits;
    let next = text[end..].chars().next();
    if next.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some(&text[..end])
}

/// The parser options of the web interface's renderer.
#[must_use]
pub fn markdown_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_WIKILINKS
}

/// Where each wiki link and embed in `body` names its page: the byte range
/// of `Page` in `[[Page]]`, `[[Page|label]]`, `[[Page#heading]]`,
/// `[[Page#heading|label]]` and `![[Page]]`, without the spaces around it.
/// A link to a heading of the same page (`[[#heading]]`) has an empty
/// range. In order.
#[must_use]
pub fn wiki_pages(body: &str) -> Vec<Range<usize>> {
    let mut pages = Vec::new();
    for (event, range) in Parser::new_ext(body, markdown_options()).into_offset_iter() {
        let Event::Start(
            Tag::Link {
                link_type: LinkType::WikiLink { .. },
                ..
            }
            | Tag::Image {
                link_type: LinkType::WikiLink { .. },
                ..
            },
        ) = event
        else {
            continue;
        };
        let Some(raw) = body.get(range.clone()) else {
            continue;
        };
        let open = if raw.starts_with("![[") {
            3
        } else if raw.starts_with("[[") {
            2
        } else {
            continue;
        };
        let Some(inner) = raw.strip_suffix("]]").and_then(|rest| rest.get(open..)) else {
            continue;
        };
        let page = &inner[..inner.find(['#', '|']).unwrap_or(inner.len())];
        let start = range.start + open + (page.len() - page.trim_start().len());
        pages.push(start..start + page.trim().len());
    }
    pages
}

/// `text` with each of `ranges` (in order, not overlapping) replaced by
/// `with`.
#[must_use]
pub fn replace_ranges(text: &str, ranges: &[Range<usize>], with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for range in ranges {
        out.push_str(&text[at..range.start]);
        out.push_str(with);
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(body: &str) -> Vec<&str> {
        wiki_pages(body).into_iter().map(|r| &body[r]).collect()
    }

    #[test]
    fn every_wiki_link_form_names_its_page() {
        let body = "See [[Old]], [[Old|the old one]], [[ Old #Intro]], \
                    [[Old#Intro|intro]] and ![[Old]].\n\n- [[Other]] [[#Here]]\n";
        assert_eq!(
            pages(body),
            ["Old", "Old", "Old", "Old", "Old", "Other", ""]
        );
    }

    #[test]
    fn links_in_code_are_not_links() {
        let body = "`[[Old]]` and\n\n```\n[[Old]]\n```\n\n    [[Old]]\n\n[[Old]]\n";
        let found = wiki_pages(body);
        assert_eq!(found.len(), 1);
        assert_eq!(&body[found[0].clone()], "Old");
        assert!(body[..found[0].start].ends_with("\n\n[["));
    }

    fn quick(text: &str) -> Option<(QuickParse, usize)> {
        quick_link_at(text)
    }

    fn link(id: &str, target: QuickTarget) -> QuickParse {
        QuickParse::Link(QuickLink {
            id: id.into(),
            target,
        })
    }

    fn file(revision: Option<u64>, path: &str) -> QuickTarget {
        QuickTarget::File {
            revision,
            path: path.into(),
        }
    }

    #[test]
    fn the_three_quick_link_forms_parse() {
        assert_eq!(
            quick("((JD-88)) rest"),
            Some((link("JD-88", QuickTarget::Document), 9))
        );
        assert_eq!(
            quick("((JD-88r2))"),
            Some((link("JD-88", QuickTarget::Revision(2)), 11))
        );
        assert_eq!(
            quick("((JD-88-12))"),
            Some((link("JD-88", QuickTarget::Comment(12)), 12))
        );
        assert_eq!(
            quick("((NT2-3))"),
            Some((link("NT2-3", QuickTarget::Document), 9))
        );
    }

    #[test]
    fn other_case_and_shapes_are_not_quick_links() {
        for text in [
            "((jd-88))",
            "((JD-88R2))",
            "((Jd-88))",
            "(JD-88)",
            "((JD-88)",
            "((JD-))",
            "((JD-88r))",
            "((JD-88-))",
            "((JD-88x))",
            "((2D-8))",
            "((JD-88/no close)",
            "((JD-88/line\nbreak))",
            "(( JD-88))",
            "((JD-1r99999999999999999999999))",
        ] {
            assert_eq!(quick(text), None, "{text}");
        }
    }

    #[test]
    fn a_file_quick_link_ends_at_its_closing_run() {
        assert_eq!(
            quick("((JD-137/amendments/01-review))."),
            Some((link("JD-137", file(None, "amendments/01-review")), 31))
        );
        assert_eq!(
            quick("((JD-137r61/amendments/01-review.md))"),
            Some((link("JD-137", file(Some(61), "amendments/01-review")), 37))
        );
        let text = "((JD-1/notes/x (draft))) after";
        assert_eq!(
            quick(text),
            Some((link("JD-1", file(None, "notes/x (draft)")), 24))
        );
        assert_eq!(&text[24..], " after");
        assert_eq!(
            quick("((JD-1/AMD01))"),
            Some((link("JD-1", file(None, "AMD01")), 14))
        );
    }

    #[test]
    fn a_path_no_client_may_give_stays_text_as_a_whole() {
        for (text, len) in [
            ("((JD-1/notes/x#heading)) after", 24),
            ("((JD-1/~comments/1))", 20),
            ("((JD-1/../x))", 13),
            ("((JD-1/a//b))", 13),
            ("((JD-1/a|b))", 12),
            ("((JD-1/a/b/c/d/e/f))", 20),
            ("((JD-1/))", 9),
            ("((JD-1-3/x))", 12),
        ] {
            assert_eq!(quick(text), Some((QuickParse::Text, len)), "{text}");
        }
    }

    #[test]
    fn bare_ids_end_at_a_word_boundary() {
        assert_eq!(document_id_at("JD-1 and"), Some("JD-1"));
        assert_eq!(document_id_at("JD-1x"), None);
        assert_eq!(document_id_at("JD-1-2"), None);
        assert_eq!(document_id_at("JD-1/x"), Some("JD-1"));
        assert_eq!(document_id_at("jd-1"), None);
    }

    #[test]
    fn ranges_are_replaced_in_place() {
        let body = "[[Old|x]] and [[Old#h]] but not Old";
        let ranges = wiki_pages(body);
        assert_eq!(
            replace_ranges(body, &ranges, "New name"),
            "[[New name|x]] and [[New name#h]] but not Old"
        );
        assert_eq!(replace_ranges(body, &[], "New"), body);
    }
}
