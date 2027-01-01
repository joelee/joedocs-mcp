//! The characters that stand for the questions' markers of a body (JD-179
//! REQ-01) while [`ShownText`](super::links::ShownText) reads it.
//!
//! A marker is an HTML comment. In a sentence it is no trouble, but one at
//! the start of a line opens a block of raw HTML, and what follows it on the
//! line would not be read as Markdown. So each marker becomes a character
//! that the body does not have, written as an entity: beside emphasis an
//! entity counts as punctuation, as the comment does.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};

use super::links::{Part, Sign, html_comments, markdown_options, outside, written_at};

/// The characters to choose from: Unicode's first private plane.
const PRIVATE: std::ops::RangeInclusive<u32> = 0xF_0000..=0xF_FFFD;

/// The most markers of one body that get a character. A file holds far
/// fewer questions; the others stay comments, which the page hides.
const MOST: usize = 1_000;

/// How often the text is read again to find markers that turn out to be in
/// code or in raw HTML once those before them have their character.
const ROUNDS: usize = 4;

/// Whether `text` starts with a marker: `<!-- ua:` or `<!-- /ua:`, spaces
/// or not.
pub(super) fn opens_marker(text: &str) -> bool {
    text.strip_prefix("<!--").is_some_and(|inner| {
        let inner = inner.trim_start();
        inner.starts_with("ua:") || inner.starts_with("/ua:")
    })
}

/// Whether `text` could have a marker: a quick look.
pub(super) fn may_open(text: &str) -> bool {
    text.contains("<!--") && text.contains("ua:")
}

/// Whether `c` could stand for a marker.
pub(super) fn is_one(c: char) -> bool {
    PRIVATE.contains(&u32::from(c))
}

/// A text with its markers replaced.
pub(super) struct Signed {
    /// The new text; `None` when nothing was replaced.
    pub(super) text: Option<String>,
    pub(super) parts: Vec<Part>,
    pub(super) signs: Vec<Sign>,
    /// Where the body writes the markers in raw HTML.
    pub(super) raw: Vec<Range<usize>>,
}

/// A marker of a text, and what is written in its place.
struct Found {
    /// Where the text has it.
    at: Range<usize>,
    /// Where the body writes it.
    written: Range<usize>,
    mark: char,
    /// A line break before its character, and one after it.
    before: String,
    after: String,
}

/// Puts a character in the place of each marker of `text`, which is made of
/// the parts `kept` of `body`. A marker in code is no marker, and one in raw
/// HTML stays a comment.
pub(super) fn place(body: &str, text: &str, kept: &[Range<usize>]) -> Signed {
    let mut found = if may_open(text) {
        markers(body, text, kept)
    } else {
        Vec::new()
    };
    let mut raw = Vec::new();
    for round in 1.. {
        if found.is_empty() {
            break;
        }
        let (signed, parts) = replaced(text, kept, &found);
        let seen = Seen::of(&signed);
        if found.iter().all(|marker| seen.shown.contains(&marker.mark)) {
            let signs = found
                .into_iter()
                .map(|marker| Sign {
                    mark: marker.mark,
                    at: marker.written,
                })
                .collect();
            return Signed {
                text: Some(signed),
                parts,
                signs,
                raw,
            };
        }
        let (stay, lost): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|marker| round < ROUNDS && seen.shown.contains(&marker.mark));
        found = stay;
        raw.extend(
            lost.into_iter()
                .filter(|marker| !seen.in_code.contains(&marker.mark))
                .map(|marker| marker.written),
        );
    }
    Signed {
        text: None,
        parts: kept.iter().cloned().map(Part::Written).collect(),
        signs: Vec::new(),
        raw,
    }
}

/// `text` with the character of each of `found` in its place, and what it
/// is made of.
fn replaced(text: &str, kept: &[Range<usize>], found: &[Found]) -> (String, Vec<Part>) {
    let mut out = String::with_capacity(text.len());
    let mut parts = Vec::new();
    let mut at = 0;
    for marker in found {
        out.push_str(&text[at..marker.at.start]);
        written_parts(kept, &(at..marker.at.start), &mut parts);
        let sign = format!("{}{}{}", marker.before, entity(marker.mark), marker.after);
        out.push_str(&sign);
        parts.push(Part::Sign(sign));
        at = marker.at.end;
    }
    out.push_str(&text[at..]);
    written_parts(kept, &(at..text.len()), &mut parts);
    (out, parts)
}

/// Adds the parts of the body that `range` of the text its `kept` parts make
/// is written in.
fn written_parts(kept: &[Range<usize>], range: &Range<usize>, parts: &mut Vec<Part>) {
    let mut from = 0;
    for part in kept {
        let here = from..from + part.len();
        from = here.end;
        let start = range.start.max(here.start);
        let end = range.end.min(here.end);
        if start < end {
            let shift = |at: usize| part.start + (at - here.start);
            parts.push(Part::Written(shift(start)..shift(end)));
        }
    }
}

/// `c` as an entity.
fn entity(c: char) -> String {
    format!("&#x{:X};", u32::from(c))
}

/// Where the characters of a text ended up.
#[derive(Default)]
struct Seen {
    /// In text, which the page shows.
    shown: HashSet<char>,
    /// In code, as the entity.
    in_code: HashSet<char>,
}

impl Seen {
    fn of(text: &str) -> Self {
        let mut seen = Self::default();
        let mut block = false;
        for event in Parser::new_ext(text, markdown_options()) {
            match event {
                Event::Start(Tag::CodeBlock(_)) => block = true,
                Event::End(TagEnd::CodeBlock) => block = false,
                Event::Text(run) if !block => {
                    seen.shown.extend(run.chars().filter(|c| is_one(*c)));
                }
                Event::Text(code) | Event::Code(code) => {
                    seen.in_code.extend(numeric_entities(&code));
                }
                _ => {}
            }
        }
        seen
    }
}

/// The characters that numeric entities (`&#x2014;`, `&#8212;`) of `text`
/// write.
fn numeric_entities(text: &str) -> impl Iterator<Item = char> {
    text.split("&#").skip(1).filter_map(|rest| {
        let (digits, _) = rest.split_once(';')?;
        let number = match digits.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => digits.parse().ok()?,
        };
        char::from_u32(number)
    })
}

/// The markers of `text` outside code, in order, each with a character that
/// `body` does not have.
fn markers(body: &str, text: &str, kept: &[Range<usize>]) -> Vec<Found> {
    let used: HashSet<char> = body
        .chars()
        .chain(numeric_entities(body))
        .filter(|c| is_one(*c))
        .collect();
    let mut marks = PRIVATE
        .filter_map(char::from_u32)
        .filter(|c| !used.contains(c));
    let events: Vec<_> = Parser::new_ext(text, markdown_options())
        .into_offset_iter()
        .collect();
    let mut found: Vec<Found> = Vec::new();
    let mut add = |at: Range<usize>, before: String, after: String| {
        if found.len() == MOST || !opens_marker(&text[at.clone()]) {
            return;
        }
        // A comment over several blocks may have been cut out of it.
        let (Some(start), Some(last)) = (written_at(kept, at.start), written_at(kept, at.end - 1))
        else {
            return;
        };
        if last + 1 - start != at.len() {
            return;
        }
        if let Some(mark) = marks.next() {
            found.push(Found {
                at,
                written: start..last + 1,
                mark,
                before,
                after,
            });
        }
    };
    for (i, (event, at)) in events.iter().enumerate() {
        match event {
            Event::InlineHtml(html) if html.starts_with("<!--") => {
                add(at.clone(), String::new(), String::new());
            }
            Event::Start(Tag::HtmlBlock) => {
                let end = events[i..]
                    .iter()
                    .position(|(event, _)| matches!(event, Event::End(TagEnd::HtmlBlock)))
                    .map_or(events.len(), |n| i + n);
                let around = (
                    i.checked_sub(1).map(|i| &events[i].0),
                    events.get(end + 1).map(|(event, _)| event),
                );
                let comments = html_comments(&text[at.clone()]);
                let count = comments.len();
                let breaks = Breaks::of(text, at, &comments, around);
                for (n, comment) in comments.into_iter().enumerate() {
                    add(
                        at.start + comment.start..at.start + comment.end,
                        breaks.before(n == 0),
                        breaks.after(n + 1 == count),
                    );
                }
            }
            _ => {}
        }
    }
    found
}

/// The empty lines a marker at the start of a line needs around its
/// character, so that the blocks around it stay as they are without one.
struct Breaks {
    before: bool,
    after: bool,
    /// A line break, with the quote marks and the indent of its line.
    line: String,
}

impl Breaks {
    /// For the raw HTML `block` of `text` with `comments`, between the events
    /// `around` it.
    fn of(
        text: &str,
        block: &Range<usize>,
        comments: &[Range<usize>],
        (previous, next): (Option<&Event<'_>>, Option<&Event<'_>>),
    ) -> Self {
        let raw = &text[block.clone()];
        let alone = outside(raw.len(), comments)
            .into_iter()
            .all(|part| raw[part].trim().is_empty());
        let start = block.start + comments.first().map_or(0, |comment| comment.start);
        let line = text[..start].rfind('\n').map_or(0, |n| n + 1);
        let follows_text = text[..line]
            .lines()
            .next_back()
            .is_some_and(|above| !above.trim_matches([' ', '\t', '>']).is_empty())
            && !matches!(
                previous,
                None | Some(
                    Event::Start(_)
                        | Event::Rule
                        | Event::End(
                            TagEnd::Heading(_)
                                | TagEnd::CodeBlock
                                | TagEnd::Table
                                | TagEnd::HtmlBlock
                        )
                )
            );
        let ends =
            |tags: &[TagEnd]| matches!(previous, Some(Event::End(tag)) if tags.contains(tag));
        // A line after a table would be one more row of it, and one after a
        // list or a quote would go on in its last paragraph.
        let before = ends(&[TagEnd::Table])
            || (!alone
                && matches!(
                    previous,
                    Some(Event::End(
                        TagEnd::List(_) | TagEnd::BlockQuote(_) | TagEnd::FootnoteDefinition
                    ))
                ));
        // Beside the text above it, a marker alone on its line belongs to
        // that text, and not to the text below. An indented block of code,
        // or a list that starts at 2, would go on in its paragraph.
        let after = alone
            && match next {
                None | Some(Event::End(_) | Event::Start(Tag::HtmlBlock)) => false,
                Some(Event::Rule) => true,
                Some(Event::Start(tag)) if !is_inline(tag) && *tag != Tag::Paragraph => true,
                Some(_) => follows_text,
            };
        let quiet = |c: char| {
            if c == '>' || c.is_whitespace() {
                c
            } else {
                ' '
            }
        };
        Self {
            before,
            after,
            line: std::iter::once('\n')
                .chain(text[line..start].chars().map(quiet))
                .collect(),
        }
    }

    fn before(&self, first: bool) -> String {
        if self.before && first {
            self.line.clone()
        } else {
            String::new()
        }
    }

    fn after(&self, last: bool) -> String {
        if self.after && last {
            self.line.clone()
        } else {
            String::new()
        }
    }
}

/// Whether `tag` stands within a line, not around whole blocks.
pub(super) fn is_inline(tag: &Tag<'_>) -> bool {
    is_inline_end(tag.to_end())
}

/// [`is_inline`] for the end of a tag.
pub(super) fn is_inline_end(tag: TagEnd) -> bool {
    matches!(
        tag,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link
            | TagEnd::Image
    )
}

/// `events` with each of `signs` an event of its own, and without the line
/// break of a marker that has its line to itself.
pub(super) fn apart<'a>(events: Vec<Event<'a>>, signs: &[Sign]) -> Vec<Event<'a>> {
    let known: HashSet<char> = signs.iter().map(|sign| sign.mark).collect();
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        let Event::Text(text) = &event else {
            out.push(event);
            continue;
        };
        if !text.contains(|c| known.contains(&c)) {
            out.push(event);
            continue;
        }
        let mut at = 0;
        for (n, c) in text.char_indices().filter(|(_, c)| known.contains(c)) {
            if at < n {
                out.push(Event::Text(text[at..n].to_owned().into()));
            }
            out.push(Event::Text(c.to_string().into()));
            at = n + c.len_utf8();
        }
        if at < text.len() {
            out.push(Event::Text(text[at..].to_owned().into()));
        }
    }
    let quiet = |event: &Event<'_>| is_sign(event, &known) || is_blank(event);
    let is_break = |event: &Event<'_>| matches!(event, Event::SoftBreak | Event::HardBreak);
    let mut dropped = HashSet::new();
    for i in (0..out.len()).filter(|&i| is_sign(&out[i], &known)) {
        let above = out[..i].iter().rposition(|event| !quiet(event));
        let below = out[i..]
            .iter()
            .position(|event| !quiet(event))
            .map(|n| i + n);
        let breaks = |at: Option<usize>| at.filter(|&at| is_break(&out[at]));
        let ends = |at: Option<usize>| at.is_none_or(|at| is_block_edge(&out[at]));
        if breaks(below).is_some() || ends(below) {
            if let Some(above) = breaks(above) {
                dropped.insert(above);
            } else if ends(above) {
                dropped.extend(breaks(below));
            }
        }
    }
    let mut i = 0;
    out.retain(|_| {
        i += 1;
        !dropped.contains(&(i - 1))
    });
    out
}

/// What the page has in the place of a marker (JD-179 STEP-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InPlace {
    /// Something to see, which can have a paragraph to itself.
    Shown,
    /// Only an address: a paragraph with nothing else goes.
    Address,
}

/// `events`, which [`apart`] made, without the characters but those of
/// `kept`, nor the paragraphs that hold nothing else.
pub(super) fn without<'a>(
    events: Vec<Event<'a>>,
    signs: &[Sign],
    kept: &HashMap<char, InPlace>,
) -> Vec<Event<'a>> {
    let known: HashSet<char> = signs.iter().map(|sign| sign.mark).collect();
    let mut out: Vec<Event<'a>> = Vec::with_capacity(events.len());
    // Where an open paragraph starts in `out`, while it holds only markers
    // with nothing to see in their place, and whether it holds any.
    let mut bare: Option<(usize, bool)> = None;
    for event in events {
        if let Some(mark) = sign_of(&event, &known) {
            let kept = kept.get(&mark);
            if kept == Some(&InPlace::Shown) {
                bare = None;
            } else if let Some((_, signed)) = &mut bare {
                *signed = true;
            }
            if kept.is_some() {
                out.push(event);
            }
            continue;
        }
        match &event {
            Event::Start(Tag::Paragraph) => bare = Some((out.len(), false)),
            Event::End(TagEnd::Paragraph) => {
                if let Some((start, true)) = bare.take() {
                    let addresses = out.split_off(start);
                    out.extend(
                        addresses
                            .into_iter()
                            .filter(|event| sign_of(event, &known).is_some()),
                    );
                    continue;
                }
            }
            event if is_blank(event) => {}
            _ => bare = None,
        }
        out.push(event);
    }
    out
}

fn is_sign(event: &Event<'_>, known: &HashSet<char>) -> bool {
    sign_of(event, known).is_some()
}

/// The character that `event` is alone, when it stands for a marker.
fn sign_of(event: &Event<'_>, known: &HashSet<char>) -> Option<char> {
    let Event::Text(text) = event else {
        return None;
    };
    let mut chars = text.chars();
    let mark = chars.next().filter(|c| known.contains(c))?;
    chars.next().is_none().then_some(mark)
}

fn is_blank(event: &Event<'_>) -> bool {
    matches!(event, Event::Text(text) if text.trim().is_empty())
}

fn is_block_edge(event: &Event<'_>) -> bool {
    match event {
        Event::Start(tag) => !is_inline(tag),
        Event::End(tag) => !is_inline_end(*tag),
        _ => false,
    }
}

/// The place of each of `signs` in the list, by its character.
pub(super) fn by_mark(signs: &[Sign]) -> HashMap<char, usize> {
    signs
        .iter()
        .enumerate()
        .map(|(i, sign)| (sign.mark, i))
        .collect()
}
