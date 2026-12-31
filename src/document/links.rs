//! Links in a Markdown body, found with the parser and options the web
//! interface renders with, so a link the page shows is found and text in a
//! code span or a fenced block never is: wiki links, bare document IDs
//! (`JD-12`) and quick links (`((JD-12))`, JD-138 D-02 and D-12).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream};

pub(crate) use super::signs::InPlace;
use super::{FilePath, MAX_KEY_LEN, is_project_key, signs};

/// What a quick link names in its document (JD-138 D-02, D-12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickTarget {
    /// `((JD-88))`: the document at its latest revision.
    Document,
    /// `((JD-88r2))`: the document at revision 2.
    Revision(u64),
    /// `((JD-88-12))`: comment 12 of the document.
    Comment(u64),
    /// `((JD-88-A3))`: the approval record `JD-88-A3` (JD-173 AMD01-D-10).
    Approval(u64),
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
    /// The heading it opens, as written after the first `#`.
    pub heading: Option<String>,
}

/// What text starting with `((` turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickParse {
    /// A quick link.
    Link(QuickLink),
    /// The shape of a quick link that can never be one (a path no file can
    /// have, a comment or an approval with a file or a heading): it stays
    /// text as a whole, so no part of it is linked (D-12).
    Text,
}

/// The quick link at the start of `text`, if it starts with one, and its
/// length in bytes: `((JD-88))`, `((JD-88r2))`, `((JD-88-12))`,
/// `((JD-88-A3))`, `((JD-137/<path>))` and `((JD-137r61/<path>))`, each but
/// a comment's and an approval's also with `#<heading>` before the `))`.
/// The key and `A` are upper case and `r` lower case, as written; a path or
/// heading ends at the last `)` of the first run of two or more `)` after
/// it, so a name may hold `)` (`((JD-1/notes/x (draft)))`), and never spans
/// a line: a head with `/` that does not close in `text`, or meets a line
/// break first, is [`QuickParse::Text`] to the end of `text`. One with only
/// a heading that does not close is no quick link, so its document is still
/// a bare ID.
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
    let link = |target, heading| {
        QuickParse::Link(QuickLink {
            id,
            target,
            heading,
        })
    };
    let (target, after) = target_at(after_id)?;
    at += after_id.len() - after.len();
    if after.starts_with("))") {
        return Some((link(target, None), at + 2));
    }
    // What stands beside the document has no file and no heading.
    let beside = matches!(target, QuickTarget::Comment(_) | QuickTarget::Approval(_));
    if let Some(raw) = after.strip_prefix('#') {
        let (heading, end) = closed(raw)?;
        let heading = heading_name(heading)?;
        let parsed = if beside {
            QuickParse::Text
        } else {
            link(target, Some(heading))
        };
        return Some((parsed, at + 1 + end));
    }
    let raw = after.strip_prefix('/')?;
    // A head with `/` that does not close in this run (formatting split
    // it, or a line break comes first) stays text to the run's end, its
    // ID included (AMD01-REQ-06).
    let Some((named, end)) = closed(raw) else {
        return Some((QuickParse::Text, text.len()));
    };
    let len = at + 1 + end;
    // No path holds a `#`, so the first one starts the heading (JD-164
    // D-18).
    let (path, heading) = match named.split_once('#') {
        None => (named, None),
        Some((path, heading)) => match heading_name(heading) {
            Some(heading) => (path, Some(heading)),
            None => return Some((QuickParse::Text, len)),
        },
    };
    if beside {
        return Some((QuickParse::Text, len));
    }
    let revision = match target {
        QuickTarget::Revision(n) => Some(n),
        _ => None,
    };
    // A path no client may give is no file's: it stays text (D-12). The
    // main file's stem is allowed here, and resolved against the document.
    match FilePath::parse_client(path, "") {
        Ok(parsed) => Some((
            link(
                QuickTarget::File {
                    revision,
                    path: parsed.as_str(),
                },
                heading,
            ),
            len,
        )),
        Err(_) => Some((QuickParse::Text, len)),
    }
}

/// What the start of `after_id`, the text after a document's ID in a quick
/// link, names beside the document (`r2`, `-12`, `-A3`), and what follows
/// it: the document itself when it is none of them.
fn target_at(after_id: &str) -> Option<(QuickTarget, &str)> {
    let (rest, target): (&str, fn(u64) -> QuickTarget) =
        if let Some(rest) = after_id.strip_prefix('r') {
            (rest, QuickTarget::Revision)
        } else if let Some(rest) = after_id.strip_prefix("-A") {
            (rest, QuickTarget::Approval)
        } else if let Some(rest) = after_id.strip_prefix('-') {
            (rest, QuickTarget::Comment)
        } else {
            return Some((QuickTarget::Document, after_id));
        };
    let (n, after) = digits(rest)?;
    Some((target(n.parse().ok()?), after))
}

/// [`quick_link_at`] for text a person typed to search for or open: the
/// key, and an approval's `A`, may be in any case (`((jd-88-a3))`).
#[must_use]
pub fn typed_quick_link_at(text: &str) -> Option<(QuickLink, usize)> {
    let rest = text.strip_prefix("((")?;
    let key = &rest[..rest.find('-')?];
    if key.len() > MAX_KEY_LEN {
        return None;
    }
    // Only ASCII changes, so every length stays as in `text`.
    let mut written = format!("(({}{}", key.to_ascii_uppercase(), &rest[key.len()..]);
    if let Some((number, after)) = digits(&rest[key.len() + 1..])
        && after.starts_with("-a")
    {
        let letter = "((".len() + key.len() + "-".len() + number.len() + "-".len();
        written.replace_range(letter..=letter, "A");
    }
    match quick_link_at(&written)? {
        (QuickParse::Link(link), len) => Some((link, len)),
        (QuickParse::Text, _) => None,
    }
}

/// What `raw` holds before the `))` that closes a quick link, and where the
/// link ends in it: at the end of the first run of two or more `)`. `None`
/// when nothing closes it on its line.
fn closed(raw: &str) -> Option<(&str, usize)> {
    let mut end = raw.find("))")? + 2;
    while raw[end..].starts_with(')') {
        end += 1;
    }
    let inner = &raw[..end - 2];
    (!inner.contains(['\n', '\r'])).then_some((inner, end))
}

/// The heading a quick link names, without the spaces around it; `None`
/// when it names none.
fn heading_name(written: &str) -> Option<String> {
    let name = written.trim();
    (!name.is_empty()).then(|| name.to_owned())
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

/// How much of one body is read again to find the HTML comments that run
/// over several blocks (JD-168 AMD01-D-06): each one has the body read once
/// more. Those beyond it are shown as written.
const READ_AGAIN_BYTES: usize = 16 * 1024 * 1024;

/// A body as the page shows it, and where it is written: without the HTML
/// comments that run on past their own block, from `<!--` in a sentence to
/// a `-->` paragraphs later. To Markdown those are text, one paragraph
/// after another; a browser hides them, and what stands around them closes
/// up, so they are cut out before the text is read. The comments that stay
/// within a block, `%%comments%%` too, are dropped from [`Self::events`].
///
/// A question's marker (`<!-- ua:D-01 yesno -->`, JD-179 REQ-01) is such a
/// comment too, but one at the start of a line would turn the line into raw
/// HTML. So the text has a character in the place of each, its [`Sign`].
#[derive(Debug)]
pub struct ShownText<'a> {
    text: Cow<'a, str>,
    /// What `text` is made of, in order.
    parts: Vec<Part>,
    /// The markers with a character in their place, in order.
    signs: Vec<Sign>,
    /// Where the body writes the markers in raw HTML, which no question can
    /// have.
    raw: Vec<Range<usize>>,
    /// Where the body writes the comments over several blocks.
    cut: Vec<Range<usize>>,
}

/// Part of a shown text.
#[derive(Debug, Clone)]
pub(super) enum Part {
    /// What the body writes there.
    Written(Range<usize>),
    /// What stands for a marker.
    Sign(String),
}

impl Part {
    fn len(&self) -> usize {
        match self {
            Self::Written(range) => range.len(),
            Self::Sign(text) => text.len(),
        }
    }
}

/// A question's marker in a [`ShownText`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sign {
    /// The character in its place, which the body itself does not have.
    pub mark: char,
    /// Where the body writes the marker.
    pub at: Range<usize>,
}

impl<'a> ShownText<'a> {
    /// `body` without its comments over several blocks, and with its
    /// questions' markers as [`Sign`]s.
    #[must_use]
    pub fn of(body: &'a str) -> Self {
        let mut text = Cow::Borrowed(body);
        let mut kept = vec![Range {
            start: 0,
            end: body.len(),
        }];
        let mut cut = Vec::new();
        let mut read = 0;
        while read < READ_AGAIN_BYTES {
            let Some(comment) = comment_over_blocks(&text) else {
                break;
            };
            read += text.len();
            let ends = |at: usize| written_at(&kept, at);
            if let (Some(start), Some(last)) = (ends(comment.start), ends(comment.end - 1)) {
                cut.push(start..last + 1);
            }
            kept = without(&kept, &comment);
            text = kept.iter().map(|part| &body[part.clone()]).collect();
        }
        let signed = signs::place(body, &text, &kept);
        Self {
            text: signed.text.map_or(text, Cow::Owned),
            parts: signed.parts,
            signs: signed.signs,
            raw: signed.raw,
            cut,
        }
    }

    /// The events of the text as the renderer reads them (JD-138 D-03,
    /// AMD01-REQ-03): parsed with its options, each run of text merged, and
    /// the comments left dropped. The links table and the file headings read
    /// the same events, so the index sees what the page shows.
    #[must_use]
    pub fn events(&self) -> Vec<Event<'_>> {
        self.events_with(&HashMap::new())
    }

    /// [`Self::events`], with the markers whose character is in `kept` left
    /// in, each as a text of that one character.
    pub(crate) fn events_with(&self, kept: &HashMap<char, InPlace>) -> Vec<Event<'_>> {
        let events = drop_comments(&self.merged_events());
        if self.signs.is_empty() {
            return events;
        }
        signs::without(signs::apart(events, &self.signs), &self.signs, kept)
    }

    fn merged_events(&self) -> Vec<Event<'_>> {
        TextMergeStream::new(Parser::new_ext(&self.text, markdown_options())).collect()
    }

    /// The text, a character for each marker.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The markers with a character in their place.
    pub(crate) fn signs(&self) -> &[Sign] {
        &self.signs
    }

    /// The characters of the markers a `%%comment%%` does not hide.
    pub(super) fn signs_shown(&self) -> HashSet<char> {
        drop_comments(&self.merged_events())
            .iter()
            .filter_map(|event| match event {
                Event::Text(text) => Some(text.chars().filter(|c| signs::is_one(*c))),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// Where the body writes markers that are no question's: those in raw
    /// HTML, and those that an empty line or a table's bar cuts in two or
    /// that never close, which other programs show.
    pub(super) fn lost_markers(&self, body: &str) -> LostMarkers {
        let is_marker = |at: &Range<usize>| body.get(at.clone()).is_some_and(signs::opens_marker);
        let mut open = Vec::new();
        if signs::may_open(&self.text) {
            openings(&self.text, &mut |at| {
                if signs::opens_marker(&self.text[at..])
                    && let Some(at) = self.source(&(at..at + 1))
                {
                    open.push(at.start);
                }
                true
            });
        }
        LostMarkers {
            raw: self.raw.clone(),
            cut: self
                .cut
                .iter()
                .filter(|at| is_marker(at))
                .cloned()
                .collect(),
            open,
        }
    }

    /// Where the body writes `range` of the text; `None` when a comment cut
    /// it in two, or a marker stands in it.
    fn source(&self, range: &Range<usize>) -> Option<Range<usize>> {
        let mut at = 0;
        for part in &self.parts {
            let here = at..at + part.len();
            if let Part::Written(written) = part
                && range.start >= here.start
                && range.end <= here.end
            {
                let start = written.start + (range.start - here.start);
                return Some(start..start + range.len());
            }
            at = here.end;
        }
        None
    }

    /// Where the text has a character for a marker, with the line breaks
    /// around it that the body does not write.
    fn unwritten(&self) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut at = 0;
        for part in &self.parts {
            let here = at..at + part.len();
            at = here.end;
            if let Part::Sign(_) = part {
                found.push(here);
            }
        }
        found
    }
}

/// Markers of a body that no question can have ([`ShownText::lost_markers`]).
#[derive(Debug, Default)]
pub(super) struct LostMarkers {
    /// In raw HTML.
    pub(super) raw: Vec<Range<usize>>,
    /// Cut in two by an empty line or a table's bar.
    pub(super) cut: Vec<Range<usize>>,
    /// Never closed: where they open.
    pub(super) open: Vec<usize>,
}

/// Where a body writes the character at `at` of the text its `parts` make.
pub(super) fn written_at(parts: &[Range<usize>], at: usize) -> Option<usize> {
    let mut from = 0;
    for part in parts {
        if at < from + part.len() {
            return Some(part.start + (at - from));
        }
        from += part.len();
    }
    None
}

/// `parts` of a body without `cut`, a range of the text they make.
fn without(parts: &[Range<usize>], cut: &Range<usize>) -> Vec<Range<usize>> {
    let mut left = Vec::with_capacity(parts.len() + 1);
    let mut at = 0;
    for part in parts {
        let here = at..at + part.len();
        let before = cut.start.clamp(here.start, here.end) - here.start;
        let after = cut.end.clamp(here.start, here.end) - here.start;
        left.push(part.start..part.start + before);
        left.push(part.start + after..part.end);
        at = here.end;
    }
    left.retain(|part| !part.is_empty());
    left
}

/// The first HTML comment of `text` that opens in one block and closes in a
/// later one: a `<!--` the page would show, outside code and not escaped,
/// up to the first `-->` after it. `None` too when that never comes.
fn comment_over_blocks(text: &str) -> Option<Range<usize>> {
    if text.find("<!--")? > text.rfind("-->")? {
        return None;
    }
    let mut first = None;
    openings(text, &mut |at| {
        first = Some(at);
        false
    });
    let open = first?;
    // `<!-->` is a whole comment, as in `html_comments`.
    let after = open + "<!".len();
    let close = text[after..].find("-->")?;
    Some(open..after + close + "-->".len())
}

/// Gives `found` where `text` writes each `<!--` that the page would show:
/// one outside code that is not escaped and not a comment's within its
/// block. Stops when `found` says so, with `false`.
fn openings(text: &str, found: &mut impl FnMut(usize) -> bool) {
    let (events, sources) = placed_events(text);
    let mut in_code = false;
    for kept in kept_events(&events) {
        let (i, parts) = match kept {
            Kept::Whole(i) => (i, None),
            Kept::Parts(i, parts) => (i, Some(parts)),
        };
        let (Event::Text(run) | Event::Html(run)) = &events[i] else {
            match &events[i] {
                Event::Start(Tag::CodeBlock(_)) => in_code = true,
                Event::End(TagEnd::CodeBlock) => in_code = false,
                _ => {}
            }
            continue;
        };
        if in_code {
            continue;
        }
        let whole = 0..run.len();
        for part in parts.as_deref().unwrap_or(&[whole]) {
            for (at, _) in run[part.clone()].match_indices("<!--") {
                if let Some(open) = opening_at(text, &sources[i], part.start + at)
                    && !found(open)
                {
                    return;
                }
            }
        }
    }
}

/// Where `text` writes the `<!--` at `at` of a run made of `pieces`; `None`
/// when it is written with an entity or a backslash, to be shown.
fn opening_at(text: &str, pieces: &[Piece], at: usize) -> Option<usize> {
    let piece = pieces.get(pieces.partition_point(|p| p.at.end <= at))?;
    let open = piece.source.start + (at - piece.at.start);
    let written = piece.verbatim && text[open..].starts_with("<!--");
    // A backslash that escapes is no part of the run; one that is escaped
    // itself is.
    let escaped =
        text[..open].ends_with('\\') && !pieces.iter().any(|p| p.source.contains(&(open - 1)));
    (written && !escaped).then_some(open)
}

/// A run of text cut at its `==highlights==`, as the renderer reads it:
/// each part with whether it is highlighted. A `==` with no closing pair
/// (or an empty pair) stays in the text.
#[must_use]
pub fn highlight_parts(text: &str) -> Vec<(&str, bool)> {
    highlight_ranges(text)
        .into_iter()
        .map(|(part, highlighted)| (&text[part], highlighted))
        .collect()
}

/// [`highlight_parts`], as where each part is in `text`.
fn highlight_ranges(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut parts = Vec::new();
    let mut at = 0;
    while let Some(start) = text[at..].find("==").map(|n| at + n) {
        let after = start + 2;
        match text[after..].find("==") {
            Some(len) if len > 0 => {
                parts.push((at..start, false));
                parts.push((after..after + len, true));
                at = after + len + 2;
            }
            _ => break,
        }
    }
    parts.push((at..text.len(), false));
    parts
}

/// A `#tag` at the start of `text`: letters, digits, `_`, `-` and `/`, not
/// only digits. The renderer shows it as a tag chip, never a link, and
/// reads one where `#` starts a run of text or follows whitespace.
#[must_use]
pub fn tag_at(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('#')?;
    let len: usize = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
        .map(char::len_utf8)
        .sum();
    let name = &rest[..len];
    (!name.is_empty() && !name.chars().all(|c| c.is_ascii_digit())).then(|| &text[..=len])
}

/// Removes `%%comments%%` that open and close within one paragraph (or
/// heading, list item or table cell), and HTML comments (`<!-- ... -->`),
/// which may also run over several lines and blank ones, both outside code.
/// A comment that does not close, or a `%%` one that would cut formatting in
/// half, stays as written.
#[must_use]
pub fn drop_comments<'a>(events: &[Event<'a>]) -> Vec<Event<'a>> {
    kept_events(events)
        .into_iter()
        .map(|kept| match kept {
            Kept::Whole(i) => events[i].clone(),
            Kept::Parts(i, parts) => {
                let (Event::Text(text) | Event::Html(text)) = &events[i] else {
                    return events[i].clone();
                };
                let mut left = String::new();
                for part in parts {
                    left.push_str(&text[part]);
                }
                match &events[i] {
                    Event::Html(_) => Event::Html(left.into()),
                    _ => Event::Text(left.into()),
                }
            }
        })
        .collect()
}

/// What [`drop_comments`] leaves of an event, by its index.
enum Kept {
    /// The event as it is.
    Whole(usize),
    /// These parts of a run of text or a line of raw HTML.
    Parts(usize, Vec<Range<usize>>),
}

/// What [`drop_comments`] leaves of `events`.
fn kept_events(events: &[Event<'_>]) -> Vec<Kept> {
    let mut out = Vec::with_capacity(events.len());
    let mut in_code = false;
    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Text(text) if !in_code && text.contains("%%") => {
                i = keep_outside_comments(events, i, text, &mut out);
                continue;
            }
            Event::Start(Tag::HtmlBlock) => {
                i = keep_outside_html_comments(events, i, &mut out);
                continue;
            }
            // The parser gives a comment within a line as one event, and
            // only one that closes.
            Event::InlineHtml(html) if html.starts_with("<!--") => {
                i += 1;
                continue;
            }
            _ => {}
        }
        out.push(Kept::Whole(i));
        i += 1;
    }
    out
}

/// Adds what is left of the raw HTML block that opens at `events[start]`
/// without its comments (nothing, when it held no more than those), and
/// returns the index to go on from.
fn keep_outside_html_comments(events: &[Event<'_>], start: usize, out: &mut Vec<Kept>) -> usize {
    let lines = events[start + 1..]
        .iter()
        .take_while(|event| !matches!(event, Event::End(TagEnd::HtmlBlock)));
    // A comment runs over lines, each an event of its own; an indented
    // line's spaces can come as text.
    let mut html = String::new();
    let mut places = Vec::new();
    for line in lines {
        let from = html.len();
        if let Event::Html(raw) | Event::Text(raw) = line {
            html.push_str(raw);
        }
        places.push(from..html.len());
    }
    let end = start + 1 + places.len();
    let left = outside(html.len(), &html_comments(&html));
    if left.iter().all(|part| html[part.clone()].trim().is_empty()) {
        return end + 1;
    }
    out.push(Kept::Whole(start));
    for (i, place) in (start + 1..end).zip(places) {
        let first = left.partition_point(|part| part.end <= place.start);
        let parts = left[first..]
            .iter()
            .take_while(|part| part.start < place.end)
            .map(|part| part.start.max(place.start)..part.end.min(place.end))
            .map(|part| part.start - place.start..part.end - place.start)
            .collect();
        out.push(Kept::Parts(i, parts));
    }
    end
}

/// Where the comments are in `html`, in order. One that does not close is
/// not one.
pub(super) fn html_comments(html: &str) -> Vec<Range<usize>> {
    let mut comments = Vec::new();
    let mut at = 0;
    while let Some(open) = html[at..].find("<!--").map(|n| at + n) {
        // `<!-->` and `<!--->` are whole comments, so the end may share the
        // opening's dashes.
        let after = open + "<!".len();
        let Some(close) = html[after..].find("-->") else {
            break;
        };
        at = after + close + "-->".len();
        comments.push(open..at);
    }
    comments
}

/// The parts of `0..len` outside `cut`, which is in order.
pub(super) fn outside(len: usize, cut: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut parts = Vec::with_capacity(cut.len() + 1);
    let mut at = 0;
    for range in cut {
        parts.push(at..range.start);
        at = range.end;
    }
    parts.push(at..len);
    parts
}

/// Adds what is left of `text`, the text at `events[i]`, without its
/// comments, and returns the index to go on from.
fn keep_outside_comments(events: &[Event<'_>], i: usize, text: &str, out: &mut Vec<Kept>) -> usize {
    let mut parts = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find("%%").map(|n| at + n) {
        let after = open + 2;
        if let Some(close) = text[after..].find("%%") {
            parts.push(at..open);
            at = after + close + 2;
            continue;
        }
        // Unclosed here: look for the end in a later text of the same run.
        if let Some((j, tail)) = closing_in_run(events, i + 1) {
            parts.push(at..open);
            out.push(Kept::Parts(i, parts));
            out.push(Kept::Parts(j, vec![tail]));
            return j + 1;
        }
        break;
    }
    parts.push(at..text.len());
    out.push(Kept::Parts(i, parts));
    i + 1
}

/// The first text after `events[start..]`, within the same run of inline
/// events and with its formatting balanced, that closes a comment, and what
/// follows the `%%` in it.
fn closing_in_run(events: &[Event<'_>], start: usize) -> Option<(usize, Range<usize>)> {
    let mut depth = 0_i32;
    for (j, event) in events.iter().enumerate().skip(start) {
        match event {
            Event::Text(t) => {
                if let Some(close) = t.find("%%")
                    && depth == 0
                {
                    return Some((j, close + 2..t.len()));
                }
            }
            Event::Code(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_) => {}
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }) => {
                depth += 1;
            }
            Event::End(
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => return None,
        }
    }
    None
}

/// `body` as written, without the HTML comments the page hides.
#[must_use]
pub fn without_html_comments(body: &str) -> Cow<'_, str> {
    if !body.contains("<!--") {
        return Cow::Borrowed(body);
    }
    let shown = ShownText::of(body);
    let text = &*shown.text;
    let mut comments = shown.unwritten();
    for (event, source) in Parser::new_ext(text, markdown_options()).into_offset_iter() {
        match event {
            Event::Start(Tag::HtmlBlock) => comments.extend(
                html_comments(&text[source.clone()])
                    .into_iter()
                    .map(|c| source.start + c.start..source.start + c.end),
            ),
            Event::InlineHtml(html) if html.starts_with("<!--") => comments.push(source),
            _ => {}
        }
    }
    comments.sort_unstable_by_key(|comment| comment.start);
    outside(text.len(), &comments)
        .into_iter()
        .map(|part| &text[part])
        .collect()
}

/// A wiki link or embed, and where a body names its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiPage {
    /// The byte range of `Page` in `[[Page]]`, `[[Page|label]]`,
    /// `[[Page#heading]]`, `[[Page#heading|label]]` and `![[Page]]`, without
    /// the spaces around it; `None` when a comment stands inside it.
    pub at: Option<Range<usize>>,
    /// The page's name, as the page shows it; empty for a link to a heading
    /// of the same page (`[[#heading]]`).
    pub page: String,
}

/// The wiki links and embeds in `body`, in order. One in an HTML comment is
/// not a link; one in a `%%comment%%` is given while it has a place, so that
/// it follows its page as the links the page shows do.
#[must_use]
pub fn wiki_pages(body: &str) -> Vec<WikiPage> {
    let shown = ShownText::of(body);
    let text = &*shown.text;
    let (events, sources) = placed_events(text);
    let mut pages = Vec::new();
    for (i, event) in events.iter().enumerate() {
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
        let Some(range) = sources[i].first().map(|piece| &piece.source) else {
            continue;
        };
        let Some(raw) = text.get(range.clone()) else {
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
        let page = page.trim();
        let found = WikiPage {
            at: shown.source(&(start..start + page.len())),
            page: page.to_owned(),
        };
        pages.push((i, found));
    }
    if pages.iter().any(|(_, link)| link.at.is_none()) {
        let mut seen = vec![false; events.len()];
        for kept in kept_events(&events) {
            if let Kept::Whole(i) = kept {
                seen[i] = true;
            }
        }
        pages.retain(|(i, link)| link.at.is_some() || seen[*i]);
    }
    pages.into_iter().map(|(_, link)| link).collect()
}

/// A quick link to a sub-file at its document's latest revision, and where
/// a body writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLink {
    /// The byte range of `JD-1/items/x` in `((JD-1/items/x#Heading))`;
    /// `None` when a comment stands inside it.
    pub at: Option<Range<usize>>,
    /// The document's ID.
    pub id: String,
    /// The file's path or short form, without `.md`.
    pub path: String,
}

/// The quick links in `body` to a sub-file at its document's latest
/// revision, in order, found as [`body_links`] finds them: those a rename
/// of the file rewrites (JD-164 D-19).
#[must_use]
pub fn file_links(body: &str) -> Vec<FileLink> {
    let shown = ShownText::of(body);
    let (events, sources) = placed_events(&shown.text);
    let mut place = Place::default();
    let mut links = Vec::new();
    for kept in kept_events(&events) {
        let (i, parts) = match kept {
            Kept::Whole(i) => (i, None),
            Kept::Parts(i, parts) => (i, Some(parts)),
        };
        place.pass(&events[i]);
        let Event::Text(text) = &events[i] else {
            continue;
        };
        if !place.holds_links() {
            continue;
        }
        let whole = 0..text.len();
        let run = Run::of(text, &sources[i], parts.as_deref().unwrap_or(&[whole]));
        text_links(&run.text, &mut |range, link| {
            let PartLink::Quick(QuickLink {
                id,
                target:
                    QuickTarget::File {
                        revision: None,
                        path,
                    },
                ..
            }) = link
            else {
                return;
            };
            // `JD-1/items/x`: from after `((` to the heading or the `))`.
            let written = &run.text[range.start + 2..range.end - 2];
            let start = range.start + 2;
            let end = start + written.find('#').unwrap_or(written.len());
            let at = run.source(start..end).and_then(|at| shown.source(&at));
            links.push(FileLink { at, id, path });
        });
    }
    links
}

/// The events of `body` with each run of text merged, as
/// [`ShownText::events`] reads them before it drops comments, and for each
/// where the body writes its text or raw HTML, or all of the link or embed it
/// starts (nothing for another event).
fn placed_events(body: &str) -> (Vec<Event<'_>>, Vec<Vec<Piece>>) {
    let mut events: Vec<Event<'_>> = Vec::new();
    let mut sources: Vec<Vec<Piece>> = Vec::new();
    let mut run = String::new();
    let mut pieces: Vec<Piece> = Vec::new();
    for (event, source) in Parser::new_ext(body, markdown_options()).into_offset_iter() {
        if let Event::Text(text) = &event {
            let start = run.len();
            run.push_str(text);
            pieces.push(Piece {
                at: start..run.len(),
                verbatim: body.get(source.clone()) == Some(&**text),
                source,
            });
            continue;
        }
        if !pieces.is_empty() {
            events.push(Event::Text(std::mem::take(&mut run).into()));
            sources.push(std::mem::take(&mut pieces));
        }
        sources.push(match &event {
            Event::Html(html) => vec![Piece {
                at: 0..html.len(),
                verbatim: body.get(source.clone()) == Some(&**html),
                source,
            }],
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => vec![Piece {
                at: 0..0,
                verbatim: false,
                source,
            }],
            _ => Vec::new(),
        });
        events.push(event);
    }
    if !pieces.is_empty() {
        events.push(Event::Text(run.into()));
        sources.push(pieces);
    }
    (events, sources)
}

/// Part of a run of text, and where the body writes it.
#[derive(Clone)]
struct Piece {
    /// Its range in the run.
    at: Range<usize>,
    /// Its range in the body.
    source: Range<usize>,
    /// Whether the body writes it as it is, not as an entity.
    verbatim: bool,
}

/// A run of text without its comments.
struct Run {
    text: String,
    pieces: Vec<Piece>,
    /// Where in `text` each part starts, in order: a comment was taken out
    /// before it.
    cuts: Vec<usize>,
}

impl Run {
    /// The `parts` of `text`, which `pieces` place in the body.
    fn of(text: &str, pieces: &[Piece], parts: &[Range<usize>]) -> Self {
        let mut run = Self {
            text: String::new(),
            pieces: Vec::new(),
            cuts: Vec::new(),
        };
        for part in parts {
            run.cuts.push(run.text.len());
            let first = pieces.partition_point(|p| p.at.end <= part.start);
            for piece in pieces[first..].iter().take_while(|p| p.at.start < part.end) {
                let from = piece.at.start.max(part.start);
                let to = piece.at.end.min(part.end);
                let source = if piece.verbatim {
                    let start = piece.source.start + (from - piece.at.start);
                    start..start + (to - from)
                } else {
                    piece.source.clone()
                };
                let at = run.text.len();
                run.text.push_str(&text[from..to]);
                run.pieces.push(Piece {
                    at: at..run.text.len(),
                    source,
                    verbatim: piece.verbatim,
                });
            }
        }
        run
    }

    /// Where the body writes `range` of the run's text, which is not empty;
    /// `None` when a comment stands inside it, or an end of it is inside an
    /// entity.
    fn source(&self, range: Range<usize>) -> Option<Range<usize>> {
        let next = self.cuts.partition_point(|cut| *cut <= range.start);
        if self.cuts.get(next).is_some_and(|cut| *cut < range.end) {
            return None;
        }
        // The pieces are in order and touch, so the first that ends after
        // a position holds it.
        let holding = |at: usize| {
            self.pieces
                .get(self.pieces.partition_point(|p| p.at.end <= at))
        };
        let first = holding(range.start)?;
        let last = holding(range.end.checked_sub(1)?)?;
        let start = if first.verbatim {
            first.source.start + (range.start - first.at.start)
        } else {
            (range.start == first.at.start).then_some(first.source.start)?
        };
        let end = if last.verbatim {
            last.source.start + (range.end - last.at.start)
        } else {
            (range.end == last.at.end).then_some(last.source.end)?
        };
        Some(start..end)
    }
}

/// Where in a body's events the reader is: links are read only in text
/// outside code blocks and other links.
#[derive(Default)]
struct Place {
    in_code: bool,
    in_link: usize,
}

impl Place {
    /// Moves past `event`.
    fn pass(&mut self, event: &Event<'_>) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => self.in_code = true,
            Event::End(TagEnd::CodeBlock) => self.in_code = false,
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => self.in_link += 1,
            Event::End(TagEnd::Link | TagEnd::Image) => {
                self.in_link = self.in_link.saturating_sub(1);
            }
            _ => {}
        }
    }

    /// Whether text here may hold bare IDs and quick links.
    fn holds_links(&self) -> bool {
        !self.in_code && self.in_link == 0
    }
}

/// How a body names a document, for the links table (JD-138 D-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyLinkKind {
    /// A wiki link or embed: its target is the page name as written,
    /// resolved when read.
    Wiki,
    /// A bare document ID.
    Id,
    /// A quick link.
    Quick,
}

impl BodyLinkKind {
    /// The stored name: `wiki`, `id` or `quick`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wiki => "wiki",
            Self::Id => "id",
            Self::Quick => "quick",
        }
    }
}

/// One link in a body (JD-138 D-03, D-15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyLink {
    /// How it names its target.
    pub kind: BodyLinkKind,
    /// A wiki link's page name; an ID or quick link's document ID.
    pub target: String,
    /// A sub-file quick link's path (or short form), as written.
    pub file: Option<String>,
}

/// The links in `body`, in order: wiki links and embeds (their page name;
/// none for a link to a heading of the same page), bare document IDs and
/// quick links, found as the renderer finds them, so text in code, in a
/// link's own text, or a quick link that stays text is never one. A quick
/// link to a comment counts as a link to its document, and one to a heading
/// as a link to its document or file.
#[must_use]
pub fn body_links(body: &str) -> Vec<BodyLink> {
    let mut links = Vec::new();
    let mut place = Place::default();
    let shown = ShownText::of(body);
    for event in shown.events() {
        place.pass(&event);
        match event {
            Event::Start(
                Tag::Link {
                    link_type: LinkType::WikiLink { .. },
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type: LinkType::WikiLink { .. },
                    dest_url,
                    ..
                },
            ) => {
                let page = dest_url.split('#').next().unwrap_or_default().trim();
                if !page.is_empty() {
                    links.push(BodyLink {
                        kind: BodyLinkKind::Wiki,
                        target: page.to_owned(),
                        file: None,
                    });
                }
            }
            Event::Text(text) if place.holds_links() => {
                text_links(&text, &mut |_, link| links.push(link.into()));
            }
            _ => {}
        }
    }
    links
}

/// A bare ID or a quick link in a run of text.
enum PartLink {
    Id(String),
    Quick(QuickLink),
}

impl From<PartLink> for BodyLink {
    fn from(link: PartLink) -> Self {
        match link {
            PartLink::Id(id) => Self {
                kind: BodyLinkKind::Id,
                target: id,
                file: None,
            },
            PartLink::Quick(link) => Self {
                kind: BodyLinkKind::Quick,
                target: link.id,
                file: match link.target {
                    QuickTarget::File { path, .. } => Some(path),
                    _ => None,
                },
            },
        }
    }
}

/// The bare IDs and quick links in one run of text, each with where it is
/// in the run, as the renderer's `words` finds them: part by part between
/// highlights, a `#tag` read as a tag and never an ID.
fn text_links(text: &str, found: &mut impl FnMut(Range<usize>, PartLink)) {
    for (part, _) in highlight_ranges(text) {
        let start = part.start;
        part_links(&text[part], &mut |range, link| {
            found(start + range.start..start + range.end, link);
        });
    }
}

/// [`text_links`] for one part of a run.
fn part_links(text: &str, found: &mut impl FnMut(Range<usize>, PartLink)) {
    let mut at = 0;
    let mut previous: Option<char> = None;
    while let Some(c) = text[at..].chars().next() {
        if c == '('
            && let Some((parsed, len)) = quick_link_at(&text[at..])
        {
            if let QuickParse::Link(link) = parsed {
                found(at..at + len, PartLink::Quick(link));
            }
            at += len;
            previous = Some(')');
            continue;
        }
        if c == '#'
            && previous.is_none_or(char::is_whitespace)
            && let Some(tag) = tag_at(&text[at..])
        {
            at += tag.len();
            previous = tag.chars().last();
            continue;
        }
        let boundary = previous.is_none_or(|p| !p.is_alphanumeric() && p != '_');
        if c.is_ascii_uppercase()
            && boundary
            && let Some(id) = document_id_at(&text[at..])
        {
            found(at..at + id.len(), PartLink::Id(id.to_owned()));
            at += id.len();
            previous = id.chars().last();
            continue;
        }
        at += c.len_utf8();
        previous = Some(c);
    }
}

/// The longest heading [`first_heading`] keeps, in characters.
pub const MAX_HEADING_CHARS: usize = 200;

/// The first level-1 heading of `body` (`# Title` or a `===` underline,
/// outside code), as plain text: inline markup dropped, spaces collapsed,
/// cut at [`MAX_HEADING_CHARS`] characters. `None` when there is none, or
/// it is empty (JD-138 D-13).
#[must_use]
pub fn first_heading(body: &str) -> Option<String> {
    let mut text = String::new();
    let mut inside = false;
    let shown = ShownText::of(body);
    for event in shown.events() {
        match event {
            Event::Start(Tag::Heading {
                level: pulldown_cmark::HeadingLevel::H1,
                ..
            }) => inside = true,
            Event::End(TagEnd::Heading(pulldown_cmark::HeadingLevel::H1)) => {
                let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if collapsed.is_empty() {
                    text.clear();
                    inside = false;
                    continue;
                }
                return Some(collapsed.chars().take(MAX_HEADING_CHARS).collect());
            }
            Event::Text(t) | Event::Code(t) if inside => text.push_str(&t),
            Event::SoftBreak | Event::HardBreak if inside => text.push(' '),
            _ => {}
        }
    }
    None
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

    /// What `body` writes for each wiki link's page.
    fn pages(body: &str) -> Vec<&str> {
        let written = |link: WikiPage| {
            let written = &body[link.at?];
            assert_eq!(written, link.page);
            Some(written)
        };
        wiki_pages(body).into_iter().filter_map(written).collect()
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
        let at = found[0].at.clone().unwrap();
        assert_eq!(&body[at.clone()], "Old");
        assert!(body[..at.start].ends_with("\n\n[["));
    }

    #[test]
    fn wiki_links_in_html_comments_are_not_links() {
        let body =
            "é <!-- [[One]] --> [[Two]] <!-- [[Three]]\n\n[[Four]] --> [[ Five ]]\n\n[[Six]]\n";
        assert_eq!(pages(body), ["Two", "Five", "Six"]);
    }

    /// Bodies with quick links to sub-files, each with what its links write.
    const FILE_LINKS: &[(&str, &[&str])] = &[
        ("See ((JD-1/items/x)).\n", &["JD-1/items/x"]),
        (
            "((JD-1/items/x.md#In scope)) and ((JD-2/AMD01#a (b)))\n",
            &["JD-1/items/x.md", "JD-2/AMD01"],
        ),
        // Another revision, a comment, a heading or the document alone.
        ("((JD-1r2/items/x)) ((JD-1-3)) ((JD-1#x)) ((JD-1))\n", &[]),
        // Code, a link's own text, and text that stays text.
        (
            "`((JD-1/a))` [((JD-1/b))](u) [[((JD-1/c))]] ((JD-1/d) e\n\n    ((JD-1/f))\n",
            &[],
        ),
        ("```\n((JD-1/a))\n```\n\n((JD-1/b))\n", &["JD-1/b"]),
        // Text the parser cuts: escapes, entities, tables, quotes, lists.
        (
            "é \\* &amp; ((JD-1/a\\_b)) ((JD-1/a&amp;b)) ((JD-1/c&amp;))\n",
            &["JD-1/a\\_b", "JD-1/a&amp;b", "JD-1/c&amp;"],
        ),
        (
            "| a | b |\n|---|---|\n| é ((JD-1/a)) | **((JD-1/b))** |\n",
            &["JD-1/a", "JD-1/b"],
        ),
        (
            "> - ((JD-1/a))\n>   more ((JD-1/b))\n\n# ((JD-1/c))\n",
            &["JD-1/a", "JD-1/b", "JD-1/c"],
        ),
        // Highlights and comments, which the renderer takes out.
        (
            "==é ((JD-1/a))== ((JD-1/b)) ==((JD-1/c))\n",
            &["JD-1/a", "JD-1/b", "JD-1/c"],
        ),
        (
            "%%é ((JD-1/a))%% ((JD-1/b)) %%x%% ((JD-1/c)) %% ((JD-1/d))\n",
            &["JD-1/b", "JD-1/c", "JD-1/d"],
        ),
        (
            "é <!-- ((JD-1/a)) --> ((JD-1/b)) <!-- ((JD-1/c))\n\n((JD-1/d)) --> ((JD-1/e))\n\n<!-- é\n\n--> ((JD-1/f))\n",
            &["JD-1/b", "JD-1/e"],
        ),
        (
            "((JD-1/a)) %%x `y` **((JD-1/b))** z%% ((JD-1/c))\n",
            &["JD-1/a", "JD-1/c"],
        ),
        (
            "#tag((JD-1/a)) x_((JD-1/b)) (((JD-1/c)))\n",
            &["JD-1/a", "JD-1/b", "JD-1/c)"],
        ),
    ];

    #[test]
    fn a_file_link_is_found_where_the_body_writes_it() {
        for (body, written) in FILE_LINKS {
            let found: Vec<&str> = file_links(body)
                .into_iter()
                .map(|link| &body[link.at.unwrap()])
                .collect();
            assert_eq!(found, *written, "{body}");
        }
    }

    #[test]
    fn a_link_with_a_comment_in_it_is_found_without_a_place() {
        // On the page each reads `((JD-1/ab))`; a new name would take the
        // comment with it.
        for link in [
            "((JD-1/a<!-- x\n\ny -->b))",
            "((JD-1/a%%x%%b))",
            "((JD-1%%x%%/ab#c))",
            "((JD-1/%%x%%a%%%%b))",
        ] {
            let body = format!("{link} ((JD-1/c))\n");
            let found: Vec<(String, Option<&str>)> = file_links(&body)
                .into_iter()
                .map(|link| (link.path, link.at.map(|at| &body[at])))
                .collect();
            let expected = [("ab".into(), None), ("c".into(), Some("JD-1/c"))];
            assert_eq!(found, expected, "{body}");
            assert_eq!(body_links(&body).len(), 2, "{body}");
        }
        // A comment beside the name leaves it its place.
        for link in ["((JD-1/ab%%x%%))", "((%%x%%JD-1/ab#a%%x%%b))"] {
            let found = file_links(link);
            assert_eq!(&link[found[0].at.clone().unwrap()], "JD-1/ab", "{link}");
        }
    }

    #[test]
    fn a_wiki_link_with_a_comment_in_its_page_is_found_without_a_place() {
        for (body, page) in [
            ("[[A<!-- x -->b]]\n", "Ab"),
            ("![[A <!-- x\n\ny -->b#c]]\n", "A b"),
        ] {
            let split = WikiPage {
                at: None,
                page: page.into(),
            };
            assert_eq!(wiki_pages(body), [split], "{body}");
            assert_eq!(body_links(body)[0].target, page, "{body}");
        }
        // One the page hides is none; without a comment in it, it is read,
        // as before.
        let hidden = "%%[[A]] [[A<!-- x\n\ny -->b]]%% [[A]]\n";
        assert_eq!(wiki_pages(hidden).len(), 2);
        assert_eq!(pages(hidden), ["A", "A"]);
        let beside = "[[<!-- x -->A<!-- x -->#b<!-- x -->c]] [[A|b<!-- x -->c]]\n";
        assert_eq!(pages(beside), ["A", "A"]);
    }

    #[test]
    fn file_links_are_the_links_the_index_holds() {
        // The same links as `body_links`, but for those of a revision.
        for (body, _) in FILE_LINKS {
            let indexed: Vec<(String, String)> = body_links(&body.replace("r2/", "x/"))
                .into_iter()
                .filter_map(|link| Some((link.target, link.file?)))
                .collect();
            let found: Vec<(String, String)> = file_links(body)
                .into_iter()
                .map(|link| (link.id, link.path))
                .collect();
            assert_eq!(found, indexed, "{body}");
        }
    }

    fn quick(text: &str) -> Option<(QuickParse, usize)> {
        quick_link_at(text)
    }

    fn link(id: &str, target: QuickTarget) -> QuickParse {
        QuickParse::Link(QuickLink {
            id: id.into(),
            target,
            heading: None,
        })
    }

    fn at(id: &str, target: QuickTarget, heading: &str) -> QuickParse {
        QuickParse::Link(QuickLink {
            id: id.into(),
            target,
            heading: Some(heading.into()),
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
    fn a_quick_link_may_name_an_approval() {
        // JD-173 AMD01-REQ-12: an approval's ID, as the Approvals tab shows
        // it. Like a comment, it has no file and no heading.
        assert_eq!(
            quick("((JD-42-A3)) x"),
            Some((link("JD-42", QuickTarget::Approval(3)), 12))
        );
        for text in ["((JD-42-A3/x))", "((JD-42-A3#x))", "((JD-42-A3/a (b)))"] {
            assert_eq!(quick(text), Some((QuickParse::Text, text.len())), "{text}");
        }
        for text in [
            "((JD-42-A))",
            "((JD-42-a3))",
            "((JD-42-A3)",
            "((JD-42-A3x))",
            "((JD-42-A3r2))",
            "((JD-42r2-A3))",
            "((JD-42-A99999999999999999999999))",
        ] {
            assert_eq!(quick(text), None, "{text}");
        }
        for text in ["((jd-42-a3)) x", "((JD-42-a3)) x", "((Jd-42-A3)) x"] {
            let typed = QuickLink {
                id: "JD-42".to_owned(),
                target: QuickTarget::Approval(3),
                heading: None,
            };
            assert_eq!(typed_quick_link_at(text), Some((typed, 12)), "{text}");
        }
        assert_eq!(typed_quick_link_at("((jd-42-a3/x))"), None);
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
    fn a_quick_link_may_name_a_heading() {
        // JD-164 D-18: everything after the first `#`, to the last `)` of
        // the closing run.
        use QuickTarget::{Document, Revision};
        for (text, parsed, len) in [
            ("((JD-88#Scope)) x", at("JD-88", Document, "Scope"), 15),
            ("((JD-88# Scope ))", at("JD-88", Document, "Scope"), 17),
            ("((JD-88r2#Scope))", at("JD-88", Revision(2), "Scope"), 17),
            (
                "((JD-137/AMD01#AMD01-03)).",
                at("JD-137", file(None, "AMD01"), "AMD01-03"),
                25,
            ),
            (
                "((JD-137r61/notes/x.md#In scope))",
                at("JD-137", file(Some(61), "notes/x"), "In scope"),
                33,
            ),
            (
                "((JD-1#Scope (draft))) after",
                at("JD-1", Document, "Scope (draft)"),
                22,
            ),
            ("((JD-1#f())) x", at("JD-1", Document, "f()"), 12),
            (
                "((JD-1#C# and #tags))",
                at("JD-1", Document, "C# and #tags"),
                21,
            ),
        ] {
            assert_eq!(quick(text), Some((parsed, len)), "{text}");
        }
        // A comment has no headings.
        for text in ["((JD-88-4#x))", "((JD-88-4#see JD-3))"] {
            assert_eq!(quick(text), Some((QuickParse::Text, text.len())), "{text}");
            assert_eq!(found(text), [], "{text}");
        }
        // No heading, or none that closes here: read as before, with the
        // document's bare ID.
        for text in [
            "((JD-88#))",
            "((JD-88# ))",
            "((JD-88#open",
            "((JD-88#line\nbreak))",
        ] {
            assert_eq!(quick(text), None, "{text}");
            assert_eq!(
                found(text),
                [row(BodyLinkKind::Id, "JD-88", None)],
                "{text}"
            );
        }
        // The links table records the document and the file only.
        assert_eq!(
            found("((JD-88#Scope)) ((JD-88r2#JD-3)) ((JD-5/AMD01#AMD01-03))"),
            [
                row(BodyLinkKind::Quick, "JD-88", None),
                row(BodyLinkKind::Quick, "JD-88", None),
                row(BodyLinkKind::Quick, "JD-5", Some("AMD01")),
            ]
        );
    }

    #[test]
    fn a_path_no_client_may_give_stays_text_as_a_whole() {
        for (text, len) in [
            ("((JD-1/notes/x#)) after", 17),
            ("((JD-1/../x#heading))", 21),
            ("((JD-1-3/x#heading))", 20),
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
    fn a_sub_file_head_that_never_closes_stays_text_to_the_end_of_its_run() {
        // JD-138 AMD01-REQ-06 (JD-140 LOW-02, A-06): no `))` in the run,
        // or a line break before it, and the whole rest is text, so the ID
        // before `/` is not read as a bare ID.
        use BodyLinkKind::Id;
        for text in [
            "((JD-5/notes/",
            "((JD-5r2/notes/x",
            "((JD-5-3/x",
            "((JD-88/no close)",
            "((JD-88/line\nbreak))",
            "((JD-5/notes/ and JD-2 later",
        ] {
            assert_eq!(quick(text), Some((QuickParse::Text, text.len())), "{text}");
        }
        assert_eq!(found("((JD-5/notes/_x_))"), []);
        assert_eq!(found("JD-5/x"), [row(Id, "JD-5", None)]);
        // Only a head with `/` reaches to the end of the run.
        assert_eq!(
            found("((JD-5 and JD-2"),
            [row(Id, "JD-5", None), row(Id, "JD-2", None)]
        );
    }

    #[test]
    fn bare_ids_end_at_a_word_boundary() {
        assert_eq!(document_id_at("JD-1 and"), Some("JD-1"));
        assert_eq!(document_id_at("JD-1x"), None);
        assert_eq!(document_id_at("JD-1-2"), None);
        assert_eq!(document_id_at("JD-1/x"), Some("JD-1"));
        assert_eq!(document_id_at("jd-1"), None);
    }

    fn found(body: &str) -> Vec<(BodyLinkKind, String, Option<String>)> {
        body_links(body)
            .into_iter()
            .map(|l| (l.kind, l.target, l.file))
            .collect()
    }

    fn row(
        kind: BodyLinkKind,
        target: &str,
        file: Option<&str>,
    ) -> (BodyLinkKind, String, Option<String>) {
        (kind, target.to_owned(), file.map(str::to_owned))
    }

    #[test]
    fn a_body_lists_its_wiki_id_and_quick_links_in_order() {
        use BodyLinkKind::{Id, Quick, Wiki};
        let body = "See [[Other plan|it]], ![[Embed#x]], [[#Here]], JD-1 and ((JD-2r3)), \
                    ((JD-3-4)), ((JD-5/AMD01)), ((JD-6/notes/x (draft))) and ((JD-7-A2)).\n";
        assert_eq!(
            found(body),
            [
                row(Wiki, "Other plan", None),
                row(Wiki, "Embed", None),
                row(Id, "JD-1", None),
                row(Quick, "JD-2", None),
                row(Quick, "JD-3", None),
                row(Quick, "JD-5", Some("AMD01")),
                row(Quick, "JD-6", Some("notes/x (draft)")),
                row(Quick, "JD-7", None),
            ]
        );
    }

    #[test]
    fn links_in_code_link_text_or_left_as_text_are_not_listed() {
        let body = "`JD-1 ((JD-2))` and\n\n```\n[[Old]] JD-3\n```\n\n    JD-4\n\n\
                    [JD-5 ((JD-6))](https://x.test) ((JD-7/a|b)) JD-8x aJD-9 ((jd-10)) \
                    JD-11-A1 `((JD-12-A1))` ((JD-13-a1)) ((JD-14-A1/x))\n";
        assert_eq!(found(body), []);
    }

    #[test]
    fn hidden_comments_and_tags_give_no_rows() {
        // JD-138 AMD01-REQ-03 (JD-140 MED-03): the index reads what the
        // page shows, through the renderer's own comment filter and tag
        // rule.
        use BodyLinkKind::{Id, Quick};
        for body in [
            "%%((JD-2))%%",
            "a %%JD-2%% b",
            "%%a *JD-2* b%%",
            "#JD-2",
            "x #JD-2",
            "x ==#JD-2==",
            "a <!-- JD-2 ((JD-2)) --> b",
            "<!--\nJD-2\n\n[[JD-2]]\n-->",
        ] {
            assert_eq!(found(body), [], "{body}");
        }
        for (body, kind) in [
            ("JD-2", Id),
            ("(JD-2)", Id),
            ("a#JD-2", Id),
            ("((JD-2))", Quick),
            ("an %%open JD-2", Id),
            ("x ==JD-2==", Id),
        ] {
            assert_eq!(found(body), [row(kind, "JD-2", None)], "{body}");
        }
        assert_eq!(
            first_heading("# Public %%draft%%\n"),
            Some("Public".to_owned())
        );
        assert_eq!(
            first_heading("# %%all hidden%%\n\n# Next\n"),
            Some("Next".to_owned())
        );
        assert_eq!(
            first_heading("One <!-- x\n\n# Hidden\n\n--> two\n\n# Next <!-- x\n\n# y -->\n"),
            Some("Next".to_owned())
        );
        assert_eq!(
            first_heading("# <!-- hidden -->\n\n<!--\n# Hidden\n-->\n\n# Next<!-- x -->\n"),
            Some("Next".to_owned())
        );
    }

    #[test]
    fn a_body_reads_without_its_html_comments() {
        for (body, left) in [
            ("No comment.", "No comment."),
            ("a <!-- x -->b", "a b"),
            ("a\n\n<!-- x\n\ny -->\n\nb", "a\n\n\n\nb"),
            ("> <!-- x\n> y -->\n> b", "> \n> b"),
            ("é <!-- é -->`<!-- kept -->`", "é `<!-- kept -->`"),
            ("```\n<!-- kept -->\n```", "```\n<!-- kept -->\n```"),
            ("a\n\n<!-- kept\n\nb", "a\n\n<!-- kept\n\nb"),
            ("a <!-- x\n\ny --> b <!-- z -->c", "a  b c"),
            ("a <!-- x\n\ny --> `<!-- kept` b", "a  `<!-- kept` b"),
        ] {
            assert_eq!(without_html_comments(body), left, "{body}");
        }
    }

    #[test]
    fn the_first_level_1_heading_is_plain_text() {
        assert_eq!(
            first_heading("Intro\n\n## Two\n\n# Amendment 01 - *Review* `fixes`\n\n# Later\n"),
            Some("Amendment 01 - Review fixes".to_owned())
        );
        assert_eq!(
            first_heading("Setext   title\n===\n"),
            Some("Setext title".to_owned())
        );
        assert_eq!(first_heading("```\n# not\n```\n\n## Two\n"), None);
        assert_eq!(first_heading("No heading\n"), None);
        assert_eq!(first_heading("#\n\n# Real\n"), Some("Real".to_owned()));
        let long = format!("# {}\n", "x".repeat(300));
        assert_eq!(first_heading(&long).map(|h| h.chars().count()), Some(200));
        assert_eq!(
            first_heading("# [[Link]] and [text](https://x.test)\n"),
            Some("Link and text".to_owned())
        );
    }

    #[test]
    fn ranges_are_replaced_in_place() {
        let body = "[[Old|x]] and [[Old#h]] but not Old";
        let ranges: Vec<_> = wiki_pages(body).into_iter().filter_map(|l| l.at).collect();
        assert_eq!(
            replace_ranges(body, &ranges, "New name"),
            "[[New name|x]] and [[New name#h]] but not Old"
        );
        assert_eq!(replace_ranges(body, &[], "New"), body);
    }
}
