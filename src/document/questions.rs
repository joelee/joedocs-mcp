//! The questions of a Markdown body (JD-179 REQ-01, REQ-02): what an agent
//! marks with `<!-- ua:D-01 select:Red,Green -->`, read the same for the
//! page, the store and the tools, and the mistakes a write is refused for.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};

use super::links::{ShownText, markdown_options, without_html_comments};
use super::signs;

/// The most questions of one file (JD-179 D-05).
pub const MAX_QUESTIONS: usize = 100;
/// The most choices of a question.
pub const MAX_CHOICES: usize = 50;
/// The longest choice, in characters.
pub const MAX_CHOICE_CHARS: usize = 200;
/// The longest ID.
pub const MAX_ID_CHARS: usize = 40;
/// The longest question, answer, and comment on an answer, in characters.
pub const MAX_TEXT_CHARS: usize = 10_000;
/// How much of a marker a refusal quotes, in characters.
const QUOTED_CHARS: usize = 200;

/// A question: its marker, and the text it asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Its ID, one of its own in the file.
    pub id: String,
    /// What it takes as an answer.
    pub kind: Kind,
    /// The suggested answer.
    pub suggestion: Option<String>,
    /// Whether it must be answered.
    pub required: bool,
    /// The question's own Markdown, without markers and comments.
    pub text: String,
    /// Where the body writes its marker.
    pub at: Range<usize>,
    /// Where the body writes the marker that closes it, for a question
    /// longer than one paragraph.
    pub ends: Option<Range<usize>>,
    /// The line of the body its marker is on, from 1.
    pub line: usize,
}

impl Question {
    /// Whether `other` asks the same (JD-179 D-08): the same words, kind and
    /// choices. Line breaks, the suggestion and `required` do not count.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self
                .text
                .split_whitespace()
                .eq(other.text.split_whitespace())
    }
}

/// What a question takes as an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Any text.
    Text,
    /// A number.
    Number,
    /// `yes` or `no`.
    YesNo,
    /// One of the choices, or, unless it is strict, a text of one's own.
    Select {
        /// The choices, in order.
        choices: Vec<String>,
        /// Whether nothing else is taken.
        strict: bool,
    },
}

impl Kind {
    /// Whether a question of this kind takes `answer`.
    #[must_use]
    pub fn takes(&self, answer: &str) -> bool {
        match self {
            Self::Text => true,
            Self::Number => answer.parse::<f64>().is_ok_and(f64::is_finite),
            Self::YesNo => matches!(answer, "yes" | "no"),
            Self::Select { choices, strict } => {
                !strict || choices.iter().any(|choice| choice == answer)
            }
        }
    }

    /// Its name where it is stored: `text`, `number`, `yesno`, `select` or
    /// `select-strict`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        let word = self.word();
        word.strip_prefix("type:").unwrap_or(word)
    }

    /// The kind with that [`Kind::name`], and `choices` where it has them.
    #[must_use]
    pub fn named(name: &str, choices: Vec<String>) -> Option<Self> {
        match name {
            "text" => Some(Self::Text),
            "number" => Some(Self::Number),
            "yesno" => Some(Self::YesNo),
            "select" | "select-strict" => Some(Self::Select {
                choices,
                strict: name == "select-strict",
            }),
            _ => None,
        }
    }

    /// Its choices, when it has any.
    #[must_use]
    pub fn choices(&self) -> Option<&[String]> {
        match self {
            Self::Select { choices, .. } => Some(choices),
            Self::Text | Self::Number | Self::YesNo => None,
        }
    }

    /// Its word in a marker.
    fn word(&self) -> &'static str {
        match self {
            Self::Text => "type:text",
            Self::Number => "type:number",
            Self::YesNo => "yesno",
            Self::Select { strict: false, .. } => "select",
            Self::Select { strict: true, .. } => "select-strict",
        }
    }
}

/// The questions of a body, and its markers' mistakes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Questions {
    /// The questions, in order.
    pub questions: Vec<Question>,
    /// The mistakes, in order.
    pub mistakes: Vec<Mistake>,
    /// How many markers ask a question, with a mistake or not.
    count: usize,
    /// The first one too many.
    beyond: Option<Mistake>,
}

/// A mistake in a marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mistake {
    /// The line of the body the marker is on, from 1.
    pub line: usize,
    /// The marker as written, cut when it is long.
    pub marker: String,
    /// What is wrong, to follow the marker in a sentence.
    pub message: String,
    /// A correct marker.
    pub example: String,
}

/// Why a write is refused (JD-179 D-07): the first new mistake with its line,
/// its marker and a correct one, and how many more there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The first new mistake.
    pub mistake: Mistake,
    /// How many new ones follow it.
    pub more: usize,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Mistake {
            line,
            marker,
            message,
            example,
        } = &self.mistake;
        write!(
            f,
            "line {line}: {marker} {message}. Write, for example: {example}"
        )?;
        match self.more {
            0 => Ok(()),
            1 => write!(f, ". 1 more marker has a mistake"),
            more => write!(f, ". {more} more markers have a mistake"),
        }
    }
}

/// Reads the questions of `body`: a document file's Markdown without its
/// front matter.
#[must_use]
pub fn read(body: &str) -> Questions {
    if !signs::may_open(body) {
        return Questions::default();
    }
    let shown = ShownText::of(body);
    let mut found = Reader::of(body, &shown).questions();
    let lost = shown.lost_markers(body);
    let mut add = |at: Range<usize>, wrong: Wrong| found.mistakes.push(wrong.at(body, &at));
    for at in lost.raw {
        let wrong = Wrong::beside(
            "stands in raw HTML, where nothing can be answered: put an empty line between them",
            &body[at.clone()],
        );
        add(at, wrong);
    }
    for at in lost.cut {
        let marker = &body[at.clone()];
        let wrong = if marker.contains('\n') {
            Wrong::new(
                "is cut in two by an empty line, so other programs show it: write it on one line",
                "<!-- ua:D-01 yesno -->",
            )
        } else {
            Wrong::bar(marker)
        };
        add(at, wrong);
    }
    for start in lost.open {
        let line = body[start..].lines().next().unwrap_or_default();
        add(
            start..start + line.len(),
            Wrong::new("never closes: end it with -->", "<!-- ua:D-01 yesno -->"),
        );
    }
    found.mistakes.sort_by_key(|mistake| mistake.line);
    found
}

/// Checks the markers of `after`, the body a write makes of `before`, if
/// there was one (JD-179 D-06): only a mistake that the write makes is one,
/// so an old one never stops a change to the rest.
///
/// # Errors
///
/// The refusal, when there is a new mistake.
pub fn check(before: Option<&str>, after: &str) -> Result<(), Refusal> {
    let now = read(after);
    if now.mistakes.is_empty() && now.count <= MAX_QUESTIONS {
        return Ok(());
    }
    let was = before.map(read).unwrap_or_default();
    let mut old: HashMap<(&str, &str), usize> = HashMap::new();
    for mistake in &was.mistakes {
        *old.entry((&mistake.marker, &mistake.message)).or_default() += 1;
    }
    let mut new: Vec<&Mistake> = now
        .mistakes
        .iter()
        .filter(
            |mistake| match old.get_mut(&(mistake.marker.as_str(), mistake.message.as_str())) {
                Some(left) if *left > 0 => {
                    *left -= 1;
                    false
                }
                _ => true,
            },
        )
        .collect();
    if now.count > was.count.max(MAX_QUESTIONS)
        && let Some(mistake) = &now.beyond
    {
        let at = new.partition_point(|other| other.line <= mistake.line);
        new.insert(at, mistake);
    }
    let Some(first) = new.first() else {
        return Ok(());
    };
    Err(Refusal {
        mistake: (*first).clone(),
        more: new.len() - 1,
    })
}

/// What is wrong with a marker, and a right one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wrong {
    message: String,
    example: String,
}

impl Wrong {
    fn new(message: impl Into<String>, example: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            example: example.into(),
        }
    }

    /// For `marker`, right in itself, that stands where it cannot: the
    /// example has it after a question.
    fn beside(message: impl Into<String>, marker: &str) -> Self {
        let example = match inner(marker) {
            Inner::Opens(words) if parse(&words).is_ok() => {
                format!("Shall we do it? {}", cut(marker))
            }
            _ => "Shall we do it? <!-- ua:D-01 yesno -->".to_owned(),
        };
        Self::new(message, example)
    }

    /// For a bare `|` in `marker`.
    fn bar(marker: &str) -> Self {
        let commas = marker.replace("\\|", "\u{1}").replace('|', ",");
        let commas = commas.replace('\u{1}', "\\|");
        let right = matches!(inner(&commas), Inner::Opens(words) if parse(&words).is_ok());
        Self::new(
            "has a bare \"|\", which ends a table's cell: put commas between the choices",
            if right && commas.chars().count() <= QUOTED_CHARS {
                commas
            } else {
                "<!-- ua:D-01 select:Small,Large -->".to_owned()
            },
        )
    }

    /// The mistake of the marker that `body` writes at `at`.
    fn at(self, body: &str, at: &Range<usize>) -> Mistake {
        Mistake {
            line: line_of(body, at.start),
            marker: cut(&body[at.clone()]),
            message: self.message,
            example: self.example,
        }
    }
}

/// The line of `body` that has the byte `at`, from 1.
fn line_of(body: &str, at: usize) -> usize {
    1 + body[..at].matches('\n').count()
}

/// `marker`, cut when it is long.
fn cut(marker: &str) -> String {
    match marker.char_indices().nth(QUOTED_CHARS) {
        Some((end, _)) => format!("{}…", &marker[..end]),
        None => marker.to_owned(),
    }
}

/// What a marker says.
enum Inner {
    /// Asks a question, with these words.
    Opens(String),
    /// Closes the question of this ID.
    Closes(String),
}

/// What `marker`, a whole comment, says. A line break in it is a space, with
/// the quote marks of the line after it.
fn inner(marker: &str) -> Inner {
    let marker = marker.strip_prefix("<!--").unwrap_or(marker);
    let marker = marker.strip_suffix("-->").unwrap_or(marker);
    let mut lines = marker.lines();
    let mut text = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        text.push(' ');
        text.push_str(line.trim_start_matches([' ', '\t', '>']));
    }
    let text = text.trim();
    match text.strip_prefix("/ua:") {
        Some(id) => Inner::Closes(id.trim().to_owned()),
        None => Inner::Opens(text.strip_prefix("ua:").unwrap_or(text).trim().to_owned()),
    }
}

/// The words of a marker that asks a question.
#[derive(Debug, Clone)]
struct Marker {
    id: String,
    kind: Kind,
    suggestion: Option<String>,
    required: bool,
}

/// The ID that starts `text`, right or not; `None` when it starts with none.
fn id_of(text: &str) -> Option<&str> {
    let first = text.split_whitespace().next()?;
    let word = first.split(':').next().unwrap_or(first);
    let is_word = matches!(
        word,
        "select" | "select-strict" | "type" | "yesno" | "required" | "default"
    );
    (!is_word).then_some(first)
}

/// Whether `id` is an ID.
fn is_id(id: &str) -> bool {
    (1..=MAX_ID_CHARS).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Reads the words of a marker, what stands after `ua:`.
fn parse(text: &str) -> Result<Marker, Wrong> {
    let Some(id) = id_of(text) else {
        return Err(Wrong::new("has no ID", "<!-- ua:D-01 yesno -->"));
    };
    if !is_id(id) {
        return Err(Wrong::new(
            format!(
                "has the ID \"{}\": an ID is up to {MAX_ID_CHARS} letters, digits, \"-\", \"_\" and \".\"",
                cut(id)
            ),
            "<!-- ua:D-01 yesno -->",
        ));
    }
    let shows = |rest: &str| format!("<!-- ua:{id} {rest} -->");
    let words = words(&text[id.len()..]).ok_or_else(|| {
        Wrong::new(
            "has a double quote that is not closed",
            shows("select:\"On the icon\",Nowhere"),
        )
    })?;
    let mut kind: Option<Kind> = None;
    let mut default: Option<String> = None;
    let mut required = false;
    for word in &words {
        let (name, value) = match word.split_once(':') {
            Some((name, value)) => (name, Some(value)),
            None => (word.as_str(), None),
        };
        let asked = match (name, value) {
            ("select" | "select-strict", value) => Kind::Select {
                choices: choices(id, value.unwrap_or_default())?,
                strict: name == "select-strict",
            },
            ("type", Some("number")) => Kind::Number,
            ("type", Some("text")) => Kind::Text,
            ("yesno", None) => Kind::YesNo,
            ("required", None) => {
                required = true;
                continue;
            }
            ("default", Some(value)) => {
                if default.is_some() {
                    return Err(Wrong::new("has two defaults", shows("default:Blue")));
                }
                default = Some(one_value(id, value)?);
                continue;
            }
            _ => return Err(unknown(id, word, &words)),
        };
        if let Some(kind) = &kind {
            return Err(Wrong::new(
                format!(
                    "asks for two kinds of answer, {} and {}: give it one",
                    kind.word(),
                    asked.word()
                ),
                shows(if *kind == Kind::Number {
                    "type:number"
                } else {
                    "yesno"
                }),
            ));
        }
        kind = Some(asked);
    }
    let kind = kind.unwrap_or(Kind::Text);
    if required && default.is_some() {
        return Err(Wrong::new(
            "is required, so it takes no default",
            shows("required"),
        ));
    }
    let suggestion = default.map(|value| match value.to_ascii_lowercase() {
        lower if kind == Kind::YesNo => lower,
        _ => value,
    });
    if let Some(value) = &suggestion
        && !kind.takes(value)
    {
        let (what, example) = match &kind {
            Kind::Number => ("a number", "type:number default:30"),
            Kind::YesNo => ("yes or no", "yesno default:yes"),
            _ => ("one of its choices", "select-strict:Red,Blue default:Blue"),
        };
        return Err(Wrong::new(
            format!("has the default \"{}\", which is not {what}", cut(value)),
            shows(example),
        ));
    }
    Ok(Marker {
        id: id.to_owned(),
        kind,
        suggestion,
        required,
    })
}

/// The refusal of `word`, one of `words` that means nothing.
fn unknown(id: &str, word: &str, words: &[String]) -> Wrong {
    let listed = words
        .iter()
        .any(|word| word.starts_with("select") || word.starts_with("default:"));
    let hint = if listed {
        ": a choice or a default with a space or a comma goes in double quotes"
    } else {
        ""
    };
    let letters: String = word.chars().filter(char::is_ascii_alphabetic).collect();
    let example = match letters.to_ascii_lowercase().as_str() {
        _ if listed => "select:\"On the icon\",Nowhere",
        "yesno" => "yesno",
        "number" | "typenumber" => "type:number",
        "text" | "typetext" => "type:text",
        _ => "select:Red,Green default:Red",
    };
    Wrong::new(
        format!(
            "has the word \"{}\", which JoeDocs does not know{hint}",
            cut(word)
        ),
        format!("<!-- ua:{id} {example} -->"),
    )
}

/// `text` cut into words at the spaces outside double quotes; a space beside
/// a comma or after a colon cuts nothing. The quotes stay. `None` when one is
/// not closed.
fn words(text: &str) -> Option<Vec<String>> {
    let mut words = vec![String::new()];
    let mut quoted = false;
    for (at, c) in text.char_indices() {
        let word = words.last_mut()?;
        if c.is_whitespace() && !quoted {
            let joins = word.ends_with([',', ':']) || text[at..].trim_start().starts_with(',');
            if !joins {
                words.push(String::new());
            }
            continue;
        }
        quoted ^= c == '"';
        word.push(c);
    }
    words.retain(|word| !word.is_empty());
    (!quoted).then_some(words)
}

/// The values of `text`, written as CSV writes them (RFC 4180): commas
/// between, double quotes around what holds a comma or a space, `""` for a
/// quote. `\|` is a `|`, which on its own would end a table's cell: `None`.
fn values(text: &str) -> Option<Vec<String>> {
    let mut items = vec![String::new()];
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\\' if chars.peek() == Some(&'|') => chars.next()?,
            '|' => return None,
            '"' if quoted && chars.peek() == Some(&'"') => chars.next()?,
            '"' => {
                quoted = !quoted;
                continue;
            }
            ',' if !quoted => {
                items.push(String::new());
                continue;
            }
            c => c,
        };
        items.last_mut()?.push(c);
    }
    Some(
        items
            .iter()
            .map(|item| item.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|item| !item.is_empty())
            .collect(),
    )
}

/// The choices that `text` lists for the question `id`.
fn choices(id: &str, text: &str) -> Result<Vec<String>, Wrong> {
    let example = |rest: &str| format!("<!-- ua:{id} select:{rest} -->");
    let choices =
        values(text).ok_or_else(|| Wrong::bar(&format!("<!-- ua:{id} select:{text} -->")))?;
    if choices.is_empty() {
        return Err(Wrong::new(
            "has select without choices",
            example("Red,Green"),
        ));
    }
    if choices.len() > MAX_CHOICES {
        return Err(Wrong::new(
            format!(
                "has {} choices: a question takes at most {MAX_CHOICES}",
                choices.len()
            ),
            example("Red,Green"),
        ));
    }
    let mut seen = HashSet::new();
    for choice in &choices {
        let chars = choice.chars().count();
        if chars > MAX_CHOICE_CHARS {
            return Err(Wrong::new(
                format!("has a choice of {chars} characters: at most {MAX_CHOICE_CHARS}"),
                example("Red,Green"),
            ));
        }
        if !seen.insert(choice) {
            return Err(Wrong::new(
                format!("has the choice \"{choice}\" twice"),
                example("Red,Green"),
            ));
        }
    }
    Ok(choices)
}

/// The one value that `text` gives as the default of the question `id`.
fn one_value(id: &str, text: &str) -> Result<String, Wrong> {
    let mut found =
        values(text).ok_or_else(|| Wrong::bar(&format!("<!-- ua:{id} default:{text} -->")))?;
    let message = match (found.len(), found.pop()) {
        (1, Some(value)) => {
            let chars = value.chars().count();
            if chars <= MAX_TEXT_CHARS {
                return Ok(value);
            }
            format!("has a default of {chars} characters: at most {MAX_TEXT_CHARS}")
        }
        (0, _) => "has a default without a value".to_owned(),
        _ => "has a default of several values: one with a comma goes in double quotes".to_owned(),
    };
    Err(Wrong::new(
        message,
        format!("<!-- ua:{id} default:\"In the menu\" -->"),
    ))
}

/// A run of text in one block of a body: a paragraph, a heading, a table's
/// cell, or what a list item says before its first sub-block.
#[derive(Debug, Default)]
struct Run {
    bits: Vec<Bit>,
    cell: Option<Cell>,
}

/// Part of a [`Run`].
#[derive(Debug, PartialEq)]
enum Bit {
    /// Markdown, without the marks of the quote or list around it.
    Text(String),
    /// A marker, by its place in the list, and whether it is in a link.
    Mark(usize, bool),
}

/// A table's cell: the table, the row, 0 for the headings, and the column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Cell {
    table: usize,
    row: usize,
    column: usize,
}

impl Run {
    /// Its text without its markers.
    fn text(&self) -> String {
        text_of(&self.bits)
    }
}

fn text_of(bits: &[Bit]) -> String {
    bits.iter()
        .filter_map(|bit| match bit {
            Bit::Text(text) => Some(text.as_str()),
            Bit::Mark(..) => None,
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Collects the runs of a text.
struct Runs<'t> {
    text: &'t str,
    marks: HashMap<char, usize>,
    closed: Vec<Run>,
    open: Run,
    /// Up to where `open` has the text; `None` at the start of a line, whose
    /// quote marks and indent are no part of it.
    at: Option<usize>,
    /// How many links and images are open.
    links: usize,
    /// The first paragraph of a quote, whose first line can be a callout's
    /// title.
    callout: bool,
}

impl<'t> Runs<'t> {
    fn of(shown: &'t ShownText<'_>) -> Vec<Run> {
        let visible = shown.signs_shown();
        let mut runs = Self {
            text: shown.text(),
            marks: signs::by_mark(shown.signs()),
            closed: Vec::new(),
            open: Run::default(),
            at: None,
            links: 0,
            callout: false,
        };
        runs.marks.retain(|mark, _| visible.contains(mark));
        runs.read();
        runs.closed
    }

    fn read(&mut self) {
        let mut raw = false;
        let mut quote = false;
        let mut cell = Cell {
            table: 0,
            row: 0,
            column: 0,
        };
        for (event, at) in Parser::new_ext(self.text, markdown_options()).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => {
                    self.close();
                    raw = true;
                    quote = false;
                }
                Event::End(TagEnd::CodeBlock | TagEnd::HtmlBlock) => raw = false,
                _ if raw => {}
                Event::Start(tag) if signs::is_inline(&tag) => {
                    self.upto(at.start, at.start);
                    self.links += usize::from(is_link(tag.to_end()));
                }
                Event::End(tag) if signs::is_inline_end(tag) => {
                    self.upto(at.start, at.end);
                    self.links -= usize::from(is_link(tag));
                }
                Event::Start(tag) => {
                    self.close();
                    self.callout = quote && tag == Tag::Paragraph;
                    quote = matches!(tag, Tag::BlockQuote(_));
                    match tag {
                        Tag::Table(_) => cell.table += 1,
                        Tag::TableHead => (cell.row, cell.column) = (0, 0),
                        Tag::TableRow => (cell.row, cell.column) = (cell.row + 1, 0),
                        Tag::TableCell => self.open.cell = Some(cell),
                        _ => {}
                    }
                }
                Event::End(tag) => {
                    self.close();
                    cell.column += usize::from(tag == TagEnd::TableCell);
                }
                Event::Rule => self.close(),
                Event::SoftBreak | Event::HardBreak => {
                    self.upto(at.start, at.start);
                    self.line();
                }
                Event::TaskListMarker(_) => self.at = None,
                Event::Text(text) => match self.mark(&text) {
                    Some(mark) => {
                        self.upto(at.start, at.start);
                        self.open.bits.push(Bit::Mark(mark, self.links > 0));
                        self.at = Some(at.end);
                    }
                    None => self.upto(at.start, at.end),
                },
                Event::InlineHtml(html) if html.starts_with("<!--") => {
                    self.upto(at.start, at.start);
                    self.at = Some(at.end);
                }
                _ => self.upto(at.start, at.end),
            }
        }
        self.close();
    }

    /// The marker that `text` stands for.
    fn mark(&self, text: &str) -> Option<usize> {
        let mut chars = text.chars();
        let mark = self.marks.get(&chars.next()?)?;
        chars.next().is_none().then_some(*mark)
    }

    /// Adds the text up to `end`, for an event that starts at `start`.
    fn upto(&mut self, start: usize, end: usize) {
        let from = self.at.unwrap_or(start);
        if let Some(text) = self.text.get(from..end)
            && !text.is_empty()
        {
            self.open.bits.push(Bit::Text(text.to_owned()));
        }
        self.at = Some(end);
    }

    /// Ends a line. The first of a callout is its title, a run of its own.
    fn line(&mut self) {
        if self.callout && callout_kind(&self.open.text()).is_some() {
            self.close();
        } else {
            self.open.bits.push(Bit::Text("\n".to_owned()));
        }
        self.callout = false;
        self.at = None;
    }

    /// Ends the run.
    fn close(&mut self) {
        let mut run = std::mem::take(&mut self.open);
        self.at = None;
        if self.callout
            && let Some(len) = callout_kind(&run.text())
        {
            strip_start(&mut run.bits, len);
        }
        self.callout = false;
        if !run.bits.is_empty() || run.cell.is_some() {
            self.closed.push(run);
        }
    }
}

fn is_link(tag: TagEnd) -> bool {
    matches!(tag, TagEnd::Link | TagEnd::Image)
}

/// How long `[!type]` with its fold sign is at the start of a quote's
/// `text`, as the page reads callouts.
fn callout_kind(text: &str) -> Option<usize> {
    let (kind, after) = text.strip_prefix("[!")?.split_once(']')?;
    let valid = !kind.is_empty()
        && kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    valid.then(|| "[!]".len() + kind.len() + usize::from(after.starts_with(['-', '+'])))
}

/// Takes the first `len` bytes of text, spaces before them aside, out of
/// `bits`.
fn strip_start(bits: &mut [Bit], mut len: usize) {
    for bit in bits {
        if let Bit::Text(text) = bit {
            let text_len = text.trim_start().len();
            *text = text.trim_start().get(len..).unwrap_or_default().to_owned();
            len = len.saturating_sub(text_len);
            if len == 0 {
                return;
            }
        }
    }
}

/// Finds each marker's question.
struct Reader<'t> {
    body: &'t str,
    shown: &'t ShownText<'t>,
    runs: Vec<Run>,
    /// For each marker of `shown` that is not hidden, what it is.
    markers: Vec<Option<Role>>,
}

/// What a marker is.
enum Role {
    /// It asks the question `id`; `ends` is the marker that closes it.
    Opens {
        id: Option<String>,
        marker: Result<Marker, Wrong>,
        ends: Option<usize>,
    },
    /// It closes a question.
    Closes { wrong: Option<Wrong> },
}

/// What a marker asks: a text, or nothing that can be asked.
type Asked = Result<String, Wrong>;

impl<'t> Reader<'t> {
    fn of(body: &'t str, shown: &'t ShownText<'t>) -> Self {
        let runs = Runs::of(shown);
        let mut markers: Vec<Option<Role>> = shown.signs().iter().map(|_| None).collect();
        let mut seen = HashSet::new();
        let visible: std::collections::BTreeSet<usize> = runs
            .iter()
            .flat_map(|run| &run.bits)
            .filter_map(|bit| match bit {
                Bit::Mark(n, _) => Some(*n),
                Bit::Text(_) => None,
            })
            .collect();
        for &n in &visible {
            let written = &body[shown.signs()[n].at.clone()];
            markers[n] = Some(match inner(written) {
                Inner::Opens(text) => {
                    let id = id_of(&text).map(str::to_owned);
                    let twice = id.as_ref().is_some_and(|id| !seen.insert(id.clone()));
                    let marker = parse(&text).and_then(|marker| {
                        if twice {
                            Err(used_twice(&marker.id, &text))
                        } else if written.ends_with("--->") {
                            Err(Wrong::new(
                                "has a hyphen right before its end, so GitHub shows it: put a space between",
                                format!("<!-- ua:{} yesno -->", marker.id),
                            ))
                        } else {
                            Ok(marker)
                        }
                    });
                    Role::Opens {
                        id,
                        marker,
                        ends: None,
                    }
                }
                Inner::Closes(id) => Role::Closes {
                    wrong: close(&mut markers[..n], n, &id),
                },
            });
        }
        Self {
            body,
            shown,
            runs,
            markers,
        }
    }

    fn questions(&self) -> Questions {
        let mut asked: Vec<Option<Asked>> = self.markers.iter().map(|_| None).collect();
        self.ask_long(&mut asked);
        self.ask_short(&mut asked);
        let mut found = Questions::default();
        for (n, role) in self.markers.iter().enumerate() {
            let at = &self.shown.signs()[n].at;
            let written = &self.body[at.clone()];
            let (marker, ends, asked) = match role {
                None | Some(Role::Closes { wrong: None }) => continue,
                Some(Role::Closes { wrong: Some(wrong) }) => {
                    found.mistakes.push(wrong.clone().at(self.body, at));
                    continue;
                }
                Some(Role::Opens { marker, ends, .. }) => (marker, *ends, asked[n].take()),
            };
            found.count += 1;
            if found.count == MAX_QUESTIONS + 1 {
                let wrong = Wrong::new(
                    format!(
                        "is question {} of this file, which holds at most {MAX_QUESTIONS}: put some in another file",
                        found.count
                    ),
                    written,
                );
                found.beyond = Some(wrong.at(self.body, at));
            }
            let asked = asked.unwrap_or_else(|| Err(no_question(written)));
            match (marker.clone(), asked) {
                (Err(wrong), _) | (Ok(_), Err(wrong)) => {
                    found.mistakes.push(wrong.at(self.body, at));
                }
                (Ok(marker), Ok(text)) => found.questions.push(Question {
                    id: marker.id,
                    kind: marker.kind,
                    suggestion: marker.suggestion,
                    required: marker.required,
                    text,
                    at: at.clone(),
                    ends: ends.map(|last| self.shown.signs()[last].at.clone()),
                    line: line_of(self.body, at.start),
                }),
            }
        }
        found
    }

    /// The questions with a closing marker: what stands between the two.
    fn ask_long(&self, asked: &mut [Option<Asked>]) {
        let mut places = HashMap::new();
        for (r, run) in self.runs.iter().enumerate() {
            for (b, bit) in run.bits.iter().enumerate() {
                if let Bit::Mark(n, link) = bit {
                    places.insert(*n, (r, b, *link));
                }
            }
        }
        let mut inside: Option<(usize, &str)> = None;
        for (n, role) in self.markers.iter().enumerate() {
            let Some(Role::Opens { id, ends, .. }) = role else {
                continue;
            };
            if let Some((last, long)) = inside
                && n < last
            {
                asked[n] = Some(Err(Wrong::beside(
                    format!(
                        "stands inside the question {long}, which ends below it: put it after <!-- /ua:{long} -->"
                    ),
                    &self.body[self.shown.signs()[n].at.clone()],
                )));
                continue;
            }
            let (Some(last), Some(id)) = (*ends, id) else {
                continue;
            };
            inside = Some((last, id));
            let (Some(&(run, bit, link)), Some(&(last_run, _, _))) =
                (places.get(&n), places.get(&last))
            else {
                continue;
            };
            asked[n] = Some(self.long(id, (n, last), (run, bit), last_run, link));
        }
    }

    /// The question `id` between the markers `n` and `last`; the first is the
    /// `bit` of its `run`.
    fn long(
        &self,
        id: &str,
        (n, last): (usize, usize),
        (run, bit): (usize, usize),
        last_run: usize,
        link: bool,
    ) -> Asked {
        let example = format!("<!-- ua:{id} --> Which text? <!-- /ua:{id} -->");
        if link {
            return Err(in_link(&self.body[self.shown.signs()[n].at.clone()]));
        }
        let bits = &self.runs[run].bits;
        let since = bits[..bit]
            .iter()
            .rposition(|bit| matches!(bit, Bit::Mark(..)))
            .map_or(0, |n| n + 1);
        if !text_of(&bits[since..bit]).is_empty() {
            return Err(Wrong::new(
                format!(
                    "goes before the first word of its question, which <!-- /ua:{id} --> ends: start a paragraph with it"
                ),
                example,
            ));
        }
        if self.runs[run].cell.is_some() && run != last_run {
            return Err(Wrong::new(
                "asks a question that ends outside the table's cell it starts in",
                example,
            ));
        }
        let text = self.between(n, last);
        if text.is_empty() {
            return Err(no_question(&self.body[self.shown.signs()[n].at.clone()]));
        }
        measured(text)
    }

    /// What the body writes between the markers `n` and `last`, without
    /// comments and without the marks of the quote or list around them.
    fn between(&self, n: usize, last: usize) -> String {
        let (open, close) = (&self.shown.signs()[n].at, &self.shown.signs()[last].at);
        let line = self.body[..open.start].rfind('\n').map_or(0, |n| n + 1);
        let around: Vec<char> = self.body[line..open.start]
            .chars()
            .map(|c| if c == '>' { c } else { ' ' })
            .collect();
        let mut lines = self.body[open.end..close.start].split('\n');
        let mut text = lines.next().unwrap_or_default().to_owned();
        for line in lines {
            let mut line = line;
            for mark in &around {
                line = line.strip_prefix(*mark).unwrap_or(line);
            }
            text.push('\n');
            text.push_str(line);
        }
        without_html_comments(&text).trim().to_owned()
    }

    /// The other questions: what stands beside their markers.
    fn ask_short(&self, asked: &mut [Option<Asked>]) {
        // The marker that ends the long question a run starts in.
        let mut within: Option<usize> = None;
        for run in &self.runs {
            let mut part: Vec<&Bit> = Vec::new();
            for bit in &run.bits {
                match bit {
                    Bit::Mark(n, _) if within == Some(*n) => within = None,
                    _ if within.is_some() => {}
                    Bit::Mark(n, _) => match &self.markers[*n] {
                        Some(Role::Opens {
                            ends: Some(last), ..
                        }) => {
                            self.share(run, &std::mem::take(&mut part), asked);
                            within = Some(*last);
                        }
                        Some(Role::Opens { .. }) => part.push(bit),
                        _ => {}
                    },
                    Bit::Text(_) => part.push(bit),
                }
            }
            self.share(run, &part, asked);
        }
    }

    /// Shares the text of `part`, of `run`, out among its markers.
    fn share(&self, run: &Run, part: &[&Bit], asked: &mut [Option<Asked>]) {
        let mut marks: Vec<(usize, bool)> = Vec::new();
        // The text before each marker, then that after the last.
        let mut texts = vec![String::new()];
        for bit in part {
            match bit {
                Bit::Text(text) => {
                    if let Some(last) = texts.last_mut() {
                        last.push_str(text);
                    }
                }
                Bit::Mark(n, link) => {
                    marks.push((*n, *link));
                    texts.push(String::new());
                }
            }
        }
        let blank = |text: &String| text.trim().is_empty();
        let last = marks.len().saturating_sub(1);
        for (i, &(n, link)) in marks.iter().enumerate() {
            let text = if texts.iter().all(blank) {
                match run.cell {
                    Some(cell) if i == 0 => self.row(cell),
                    _ => String::new(),
                }
            } else if marks.len() == 1 {
                texts.concat()
            } else if blank(&texts[0]) {
                texts[i + 1].clone()
            } else if i == last && !blank(&texts[i]) {
                format!("{}{}", texts[i], texts[i + 1])
            } else {
                texts[i].clone()
            };
            let marker = &self.body[self.shown.signs()[n].at.clone()];
            asked[n] = Some(if link {
                Err(in_link(marker))
            } else if text.trim().is_empty() {
                Err(no_question(marker))
            } else {
                measured(text.trim().to_owned())
            });
        }
    }

    /// What a cell with only a marker asks: the rest of its row, and its
    /// column's heading.
    fn row(&self, cell: Cell) -> String {
        if cell.row == 0 {
            return String::new();
        }
        let mut row = Vec::new();
        let mut heading = String::new();
        for run in &self.runs {
            let Some(other) = run.cell.filter(|other| other.table == cell.table) else {
                continue;
            };
            if other.row == 0 && other.column == cell.column {
                heading = run.text();
            } else if other.row == cell.row && other.column != cell.column {
                let text = run.text();
                if !text.is_empty() {
                    row.push(text);
                }
            }
        }
        match (row.is_empty(), heading.is_empty()) {
            (true, _) => heading,
            (false, true) => row.join(" · "),
            (false, false) => format!("{} ({heading})", row.join(" · ")),
        }
    }
}

/// Pairs the marker `n`, which closes `id`, with the last of those `before`
/// it that opens `id`. What is wrong when there is none.
fn close(before: &mut [Option<Role>], n: usize, id: &str) -> Option<Wrong> {
    let example = "<!-- ua:D-01 --> Which text? <!-- /ua:D-01 -->";
    if id.is_empty() {
        return Some(Wrong::new("closes no question: it has no ID", example));
    }
    let opened = before.iter_mut().rev().find_map(|role| match role {
        Some(Role::Opens {
            id: Some(open),
            ends,
            ..
        }) if open == id => Some(ends),
        _ => None,
    });
    let id = cut(id);
    match opened {
        Some(ends @ None) => {
            *ends = Some(n);
            None
        }
        Some(Some(_)) => Some(Wrong::new(
            format!("closes {id}, which is closed already"),
            example,
        )),
        None => Some(Wrong::new(
            format!("closes {id}, which is not a question above it"),
            example,
        )),
    }
}

/// The refusal of a marker with the words `text` whose `id` is taken.
fn used_twice(id: &str, text: &str) -> Wrong {
    let new = format!("{id}-2");
    let new = if is_id(&new) { new } else { "D-02".to_owned() };
    let rest = &text[id.len()..];
    let example = format!("<!-- ua:{new}{rest} -->");
    Wrong::new(
        format!("has the ID {id}, which another question of this file has: give each its own"),
        if example.chars().count() > QUOTED_CHARS {
            format!("<!-- ua:{new} yesno -->")
        } else {
            example
        },
    )
}

fn no_question(marker: &str) -> Wrong {
    Wrong::beside(
        "has no question beside it: write the marker after its question, in the same paragraph, list item, heading or table cell",
        marker,
    )
}

fn in_link(marker: &str) -> Wrong {
    Wrong::beside(
        "stands inside a link or an image: write it after that",
        marker,
    )
}

/// `text`, unless it is too long for a question.
fn measured(text: String) -> Asked {
    let chars = text.chars().count();
    if chars <= MAX_TEXT_CHARS {
        return Ok(text);
    }
    Err(Wrong::new(
        format!("has a question of {chars} characters: at most {MAX_TEXT_CHARS}"),
        "Shall we do it? <!-- ua:D-01 yesno -->",
    ))
}

#[cfg(test)]
#[path = "questions_tests.rs"]
mod tests;
