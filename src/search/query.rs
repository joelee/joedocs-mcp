//! The forgiving text query grammar and its FTS5 translation.
//!
//! A query is a list of terms. A term is a bare word or a `"quoted
//! phrase"`, optionally starting with `-` (exclude it) and ending with `*`
//! (match it as a prefix). `title:` or `body:` (any case) written right
//! before a word or phrase limits it to that column; written with nothing
//! after it, it is dropped. Terms must all match, except that terms joined
//! by an upper-case `OR` match if any of them does.
//!
//! A quick link (`((JD-88))`, its key in any case) is a term of its own,
//! read before quotes and spaces: results must link to what it names, or
//! must not after a `-` (JD-164 D-14). Beside an `OR`, right after a
//! `title:` or `body:`, or in quotes, it is words like any other text.
//!
//! `type:`, `status:`, `project:` and `tag:` (or `tags:`, any case) with a
//! value right after them narrow the search (JD-168 D-08): `type:plans`,
//! `type:plans,issues` for either, `-type:plans` for neither. The value runs
//! to the next space or quote mark. The same prefix again adds to its
//! values, with or without an `OR` between; an `OR` between a filter and
//! anything else is refused. Which values exist is the store's to check.
//! Without a value, in quotes, or right after `title:` or `body:`, the
//! prefix is a word.
//!
//! Every term is quoted when translated, so no input can produce an invalid
//! FTS5 expression: an unclosed quote runs to the end of the query, and
//! terms without a letter or digit are ignored.

use super::Invalid;
use crate::document::links::{QuickLink, typed_quick_link_at};

/// Longest query accepted, in characters.
pub const MAX_QUERY_CHARS: usize = 1000;

/// Most terms in one query.
pub const MAX_TERMS: usize = 64;

/// A column of the full-text index a term can be limited to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    /// The title, aliases (or a sub-file's path).
    Title,
    /// The body.
    Body,
}

impl Column {
    /// The prefixes, as written in a query (matched ignoring case).
    const PREFIXES: [(Self, &'static str); 2] = [(Self::Title, "title:"), (Self::Body, "body:")];

    /// The FTS5 column name.
    fn name(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Body => "body",
        }
    }

    /// The column whose prefix `rest` starts with, and the prefix's length
    /// in characters.
    fn at(rest: &str) -> Option<(Self, usize)> {
        Self::PREFIXES.into_iter().find_map(|(column, prefix)| {
            rest.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                .then_some((column, prefix.len()))
        })
    }
}

/// What a filter in the text looks at (JD-168 D-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterKey {
    /// The document's type.
    Type,
    /// The file's own `status`.
    Status,
    /// The document's project.
    Project,
    /// The file's own `tags`.
    Tag,
}

impl FilterKey {
    /// The prefixes, as written in a query (matched ignoring case).
    const PREFIXES: [(Self, &'static str); 5] = [
        (Self::Type, "type:"),
        (Self::Status, "status:"),
        (Self::Project, "project:"),
        (Self::Tag, "tag:"),
        (Self::Tag, "tags:"),
    ];

    /// Its name: `type`, `status`, `project` or `tag`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Status => "status",
            Self::Project => "project",
            Self::Tag => "tag",
        }
    }
}

/// A filter in the text, such as `-type:plans,ideas` (JD-168 D-08).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFilter {
    /// What it looks at.
    pub key: FilterKey,
    /// Whether its values are left out.
    pub excluded: bool,
    /// Its values as written, at least one and none empty.
    pub values: Vec<String>,
    /// The text it was read from, without its `-`.
    pub written: String,
}

impl TextFilter {
    /// The filter `rest` starts with, and its length in bytes; `None` for a
    /// prefix with no value right after it.
    fn at(rest: &str, excluded: bool) -> Option<(Self, usize)> {
        let (key, prefix) = FilterKey::PREFIXES.into_iter().find(|(_, prefix)| {
            rest.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })?;
        let len = rest
            .find(|c: char| c.is_whitespace() || c == '"')
            .unwrap_or(rest.len());
        let written = &rest[..len];
        let values: Vec<String> = written[prefix.len()..]
            .split(',')
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        (!values.is_empty()).then(|| {
            let filter = Self {
                key,
                excluded,
                values,
                written: written.to_owned(),
            };
            (filter, len)
        })
    }
}

/// One word or phrase.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Term {
    text: String,
    prefix: bool,
    column: Option<Column>,
    /// Written in double quotes (closed or not).
    quoted: bool,
    /// The query's last term, still being typed: it runs to the end of the
    /// query, which ends in a letter or digit.
    typing: bool,
}

impl Term {
    fn to_fts5(&self) -> String {
        let star = if self.prefix { "*" } else { "" };
        let column = self
            .column
            .map(|c| format!("{} : ", c.name()))
            .unwrap_or_default();
        format!("{column}\"{}\"{star}", self.text.replace('"', "\"\""))
    }

    /// Whether a comment, which has no title, can match it.
    fn in_comments(&self) -> bool {
        self.column != Some(Column::Title)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Term {
        term: Term,
        excluded: bool,
    },
    Or,
    /// A quick link, and the text it was read from, its `-` included.
    Link {
        link: QuickLink,
        excluded: bool,
        written: String,
    },
    Filter(TextFilter),
}

impl Token {
    fn filter(&self) -> Option<&TextFilter> {
        match self {
            Self::Filter(filter) => Some(filter),
            _ => None,
        }
    }

    /// A word on its own, without the commas after it: neither in quotes,
    /// nor limited to a column, nor ending in `*`.
    fn bare_word(&self) -> Option<&str> {
        match self {
            Self::Term { term, .. } if !term.quoted && !term.prefix && term.column.is_none() => {
                Some(term.text.trim_end_matches(','))
            }
            _ => None,
        }
    }
}

/// A query's words for one full-text index, as FTS5 expressions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    /// The words to find, with those to leave out; `None` for a query of
    /// quick links and filters only.
    pub find: Option<String>,
    /// The words to leave out, when there are none to find.
    pub leave_out: Option<String>,
}

/// A parsed text query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Every group must match; a group matches if any of its terms does.
    groups: Vec<Vec<Term>>,
    /// No document matching one of these is returned.
    excluded: Vec<Term>,
    /// The quick links every result must link to.
    links: Vec<QuickLink>,
    /// The quick links no result may link to.
    excluded_links: Vec<QuickLink>,
    /// The filters, in the order written.
    filters: Vec<TextFilter>,
}

impl Query {
    /// Parses `input`. Returns `None` when there is nothing to search for
    /// (empty or only punctuation).
    ///
    /// # Errors
    ///
    /// Returns [`Invalid`] when the query is too long, has too many terms (a
    /// filter counts each of its values), joins a filter to something else
    /// with `OR`, or only excludes words or links.
    pub fn parse(input: &str) -> Result<Option<Self>, Invalid> {
        if input.chars().count() > MAX_QUERY_CHARS {
            return Err(Invalid(format!(
                "must be at most {MAX_QUERY_CHARS} characters"
            )));
        }
        let tokens = tokenize(input);
        let terms: usize = tokens
            .iter()
            .map(|token| match token {
                Token::Or => 0,
                Token::Filter(filter) => filter.values.len(),
                Token::Term { .. } | Token::Link { .. } => 1,
            })
            .sum();
        if terms > MAX_TERMS {
            return Err(Invalid(format!("must have at most {MAX_TERMS} terms")));
        }
        if let Some(filter) = mixed_filter(&tokens) {
            let minus = if filter.excluded { "-" } else { "" };
            let written = &filter.written;
            return Err(Invalid(format!(
                "OR cannot join {minus}{written} with something else. Leave out the OR, or put \
                 {written} in quotes to search for the words"
            )));
        }
        let mut query = Self {
            groups: Vec::new(),
            excluded: Vec::new(),
            links: Vec::new(),
            excluded_links: Vec::new(),
            filters: Vec::new(),
        };
        let mut joined = false;
        for token in tokens {
            match token {
                Token::Or => joined = !query.groups.is_empty(),
                Token::Filter(filter) => {
                    query.filters.push(filter);
                    joined = false;
                }
                Token::Link { link, excluded, .. } => {
                    if excluded {
                        query.excluded_links.push(link);
                    } else {
                        query.links.push(link);
                    }
                    joined = false;
                }
                Token::Term {
                    term,
                    excluded: true,
                } => {
                    query.excluded.push(term);
                    joined = false;
                }
                Token::Term { term, .. } => {
                    match query.groups.last_mut() {
                        Some(group) if joined => group.push(term),
                        _ => query.groups.push(vec![term]),
                    }
                    joined = false;
                }
            }
        }
        if query.groups.is_empty() && query.links.is_empty() && query.filters.is_empty() {
            if query.excluded.is_empty() && query.excluded_links.is_empty() {
                return Ok(None);
            }
            return Err(Invalid(
                "needs at least one word to find; -word only excludes".to_owned(),
            ));
        }
        Ok(Some(query))
    }

    /// The filter `input` ends in while it has no value yet, such as `type:`
    /// in `cache -type:` (JD-168 D-16). Until it has one it is a word.
    #[must_use]
    pub fn open_filter(input: &str) -> Option<FilterKey> {
        let tokens = tokenize(input);
        let word = tokens.last()?.bare_word()?;
        FilterKey::PREFIXES
            .into_iter()
            .find_map(|(key, prefix)| word.eq_ignore_ascii_case(prefix).then_some(key))
    }

    /// Whether [`Query::parse`] refuses `input` for a filter that more typing
    /// may make whole (JD-168 D-16): one beside an `OR`, or the beginning of
    /// one that leaves out, such as `-sta`, with nothing to find.
    #[must_use]
    pub fn is_unfinished(input: &str) -> bool {
        if input.chars().count() > MAX_QUERY_CHARS {
            return false;
        }
        let tokens = tokenize(input);
        if mixed_filter(&tokens).is_some() {
            return true;
        }
        let excludes = |token: &Token| {
            matches!(
                token,
                Token::Term { excluded: true, .. } | Token::Link { excluded: true, .. }
            )
        };
        tokens.iter().all(excludes)
            && tokens
                .last()
                .and_then(Token::bare_word)
                .is_some_and(|word| {
                    FilterKey::PREFIXES.iter().any(|(_, prefix)| {
                        prefix
                            .get(..word.len())
                            .is_some_and(|start| start.eq_ignore_ascii_case(word))
                    })
                })
    }

    /// The quick links to find: a result links to every one (JD-164 D-14).
    #[must_use]
    pub fn links(&self) -> &[QuickLink] {
        &self.links
    }

    /// The quick links to leave out: a result links to none.
    #[must_use]
    pub fn excluded_links(&self) -> &[QuickLink] {
        &self.excluded_links
    }

    /// The filters, in the order written (JD-168 D-08).
    #[must_use]
    pub fn filters(&self) -> &[TextFilter] {
        &self.filters
    }

    /// The query's words for `doc_fts`.
    #[must_use]
    pub fn words(&self) -> Words {
        Words {
            find: self.to_fts5(),
            leave_out: self.excluded_fts5().filter(|_| self.groups.is_empty()),
        }
    }

    /// The query's words for `comment_fts`; `None` when no comment can
    /// match them, and when the query has neither words nor a quick link to
    /// find (JD-168 D-12).
    #[must_use]
    pub fn comment_words(&self) -> Option<Words> {
        if !self.groups.is_empty() {
            return self.to_comment_fts5().map(|find| Words {
                find: Some(find),
                leave_out: None,
            });
        }
        if self.links.is_empty() {
            return None;
        }
        let excluded = self.excluded_in_comments();
        Some(Words {
            find: None,
            leave_out: (!excluded.is_empty()).then(|| excluded.join(" OR ")),
        })
    }

    /// The FTS5 `MATCH` expression, exclusions included. `None` when the
    /// query has no words to find, only quick links.
    #[must_use]
    pub fn to_fts5(&self) -> Option<String> {
        if self.groups.is_empty() {
            return None;
        }
        let groups: Vec<String> = self
            .groups
            .iter()
            .map(|group| {
                let terms: Vec<String> = group.iter().map(Term::to_fts5).collect();
                if terms.len() == 1 {
                    terms.join("")
                } else {
                    format!("({})", terms.join(" OR "))
                }
            })
            .collect();
        let wanted = groups.join(" AND ");
        if self.excluded.is_empty() {
            return Some(wanted);
        }
        let excluded: Vec<String> = self.excluded.iter().map(Term::to_fts5).collect();
        Some(format!("({wanted}) NOT ({})", excluded.join(" OR ")))
    }

    /// The FTS5 `MATCH` expression for `comment_fts`, whose one column is
    /// the body (JD-137 AMD01-REQ-02). A comment has no title, so `title:`
    /// terms are left out of their groups and of the exclusions. `None`
    /// when a group is left with no term: no comment can match it, and
    /// dropping the group would widen the match.
    fn to_comment_fts5(&self) -> Option<String> {
        let mut groups = Vec::new();
        for group in &self.groups {
            let terms: Vec<String> = group
                .iter()
                .filter(|t| t.in_comments())
                .map(Term::to_fts5)
                .collect();
            if terms.is_empty() {
                return None;
            }
            groups.push(one_of(&terms));
        }
        let wanted = groups.join(" AND ");
        let excluded = self.excluded_in_comments();
        if excluded.is_empty() {
            Some(wanted)
        } else {
            Some(format!("({wanted}) NOT ({})", excluded.join(" OR ")))
        }
    }

    /// The exclusions a comment can match.
    fn excluded_in_comments(&self) -> Vec<String> {
        self.excluded
            .iter()
            .filter(|t| t.in_comments())
            .map(Term::to_fts5)
            .collect()
    }
}

/// How a term was quoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quote {
    None,
    Open,
    Closed,
}

/// How the top bar's suggestions read a query (JD-112 REQ-04): the title
/// steps search `doc_titles`, which has one column, and the text step the
/// body column of `doc_fts`. `-word`, `OR` and `*` mean what they mean in
/// the full search.
impl Query {
    /// Whether the text step runs whatever the titles find: the query has
    /// text in double quotes, or a `body:` term, that is not excluded and
    /// not a `title:` term.
    #[must_use]
    pub fn wants_text(&self) -> bool {
        self.wanted().any(|t| {
            t.column != Some(Column::Title) && (t.quoted || t.column == Some(Column::Body))
        })
    }

    /// The words searched for (not excluded), in lower case: what a
    /// suggestion marks in a title.
    #[must_use]
    pub fn wanted_words(&self) -> Vec<String> {
        self.wanted().flat_map(|t| words(&t.text)).collect()
    }

    /// The words never offered as close matches, in lower case: those of
    /// one-word exclusions that are neither quoted nor `body:` (`-release`,
    /// `-title:release`), which rule out every title the word could match.
    /// A `body:` or phrase exclusion leaves its words to the close matches;
    /// the exclusion itself still removes what matches it.
    #[must_use]
    pub fn excluded_words(&self) -> Vec<String> {
        self.excluded
            .iter()
            .filter(|t| !t.quoted && t.column != Some(Column::Body))
            .map(|t| words(&t.text))
            .filter(|w| w.len() == 1)
            .flatten()
            .collect()
    }

    /// The title steps' `MATCH` expression, and whether `close` changed it.
    /// `body:` terms are left out; a quoted phrase is searched as its words;
    /// the term being typed, and the last word of a phrase being typed, are
    /// prefixes. `close` gives, for a word in lower case and whether it is a
    /// prefix, other words to accept in its place (none for the exact
    /// step); an unquoted term of several words (such as `items/aur`) is
    /// searched as written. `None` when no term is left.
    pub fn titles_fts5(
        &self,
        close: &mut dyn FnMut(&str, bool) -> Vec<String>,
    ) -> Option<(String, bool)> {
        let mut changed = false;
        let mut term = |t: &Term| -> Option<String> {
            if t.column == Some(Column::Body) {
                return None;
            }
            let prefix = t.prefix || t.typing;
            let star = |p: bool| if p { "*" } else { "" };
            let words = words(&t.text);
            if !t.quoted && words.len() > 1 {
                return Some(format!("{}{}", quote(&t.text), star(prefix)));
            }
            let last = words.len().saturating_sub(1);
            let parts: Vec<String> = words
                .iter()
                .enumerate()
                .map(|(i, word)| {
                    let prefix = prefix && i == last;
                    let mut alternatives = vec![format!("{}{}", quote(word), star(prefix))];
                    for other in close(word, prefix) {
                        changed = true;
                        alternatives.push(format!("{}{}", quote(&other), star(prefix)));
                    }
                    one_of(&alternatives)
                })
                .collect();
            (!parts.is_empty()).then(|| all_of(&parts))
        };
        let wanted = self.expression(&mut term)?;
        Some((wanted, changed))
    }

    /// The text step's `MATCH` expression over the body column, `title:`
    /// terms left out. The term being typed is a prefix when `forced` (the
    /// step runs whatever the titles find); otherwise only its unfinished
    /// last word is left out, and the words punctuation has already ended
    /// are kept (`cache` in `cache,r`, JD-117), so only full words search
    /// the text then. `None` when no term is left.
    #[must_use]
    pub fn text_fts5(&self, forced: bool) -> Option<String> {
        self.expression(&mut |t| {
            if t.column == Some(Column::Title) {
                return None;
            }
            if t.typing && !forced {
                return finished(&t.text).map(|text| format!("body : {}", quote(text)));
            }
            let star = if t.prefix || t.typing { "*" } else { "" };
            Some(format!("body : {}{star}", quote(&t.text)))
        })
    }

    /// The exclusions as the full search reads them, for `doc_fts`: any
    /// entry matching this is left out of every suggestion step, as it is
    /// left out of the Search page (JD-112 AMD01-02). `None` without
    /// exclusions.
    #[must_use]
    pub fn excluded_fts5(&self) -> Option<String> {
        (!self.excluded.is_empty()).then(|| {
            self.excluded
                .iter()
                .map(Term::to_fts5)
                .collect::<Vec<_>>()
                .join(" OR ")
        })
    }

    fn wanted(&self) -> impl Iterator<Item = &Term> {
        self.groups.iter().flatten()
    }

    /// The expression `wanted` gives for each term, leaving out terms it
    /// gives nothing for, and groups left empty. Exclusions are applied
    /// apart, with [`Query::excluded_fts5`].
    fn expression(&self, wanted: &mut dyn FnMut(&Term) -> Option<String>) -> Option<String> {
        let groups: Vec<String> = self
            .groups
            .iter()
            .filter_map(|group| {
                let terms: Vec<String> = group.iter().filter_map(&mut *wanted).collect();
                (!terms.is_empty()).then(|| one_of(&terms))
            })
            .collect();
        (!groups.is_empty()).then(|| groups.join(" AND "))
    }
}

/// `text` as an FTS5 string.
fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// The words of `text` in lower case: its runs of letters and digits.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The finished words of `text`, a term still being typed: all of it up to
/// the end of its second-to-last word (`rate-limit` in `rate-limit/ret`).
/// `None` when it has only the word being typed, and for a document ID
/// being typed (`JD-1`, in any case), whose key is no word to search the
/// text for (JD-122 DEV-03).
fn finished(text: &str) -> Option<&str> {
    if is_id_start(text) {
        return None;
    }
    let done = text
        .trim_end_matches(char::is_alphanumeric)
        .trim_end_matches(|c: char| !c.is_alphanumeric());
    (!done.is_empty()).then_some(done)
}

/// Whether `text` is a document ID or the start of one: a project key,
/// in any case, a dash, and digits or none; or an ID without its dash
/// (`jd12`, JD-148 REQ-18).
fn is_id_start(text: &str) -> bool {
    crate::document::DocumentId::from_typed(text).is_some()
        || text.split_once('-').is_some_and(|(key, n)| {
            crate::document::is_project_key(&key.to_ascii_uppercase())
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

/// `parts` joined by `OR`, in parentheses when there are several.
fn one_of(parts: &[String]) -> String {
    match parts {
        [one] => one.clone(),
        _ => format!("({})", parts.join(" OR ")),
    }
}

/// `parts` joined by `AND`, in parentheses when there are several (a
/// phrase's words, which may sit in an `OR` group).
fn all_of(parts: &[String]) -> String {
    match parts {
        [one] => one.clone(),
        _ => format!("({})", parts.join(" AND ")),
    }
}

/// The first filter an `OR` joins to anything but a filter of the same kind
/// that also finds (JD-168 D-10). An `OR` with nothing before or after it
/// joins nothing.
fn mixed_filter(tokens: &[Token]) -> Option<&TextFilter> {
    let mut before: Option<&Token> = None;
    let mut joined = false;
    for token in tokens {
        if *token == Token::Or {
            joined = before.is_some();
            continue;
        }
        if let Some(before) = before.filter(|_| joined) {
            let (left, right) = (before.filter(), token.filter());
            let same = left
                .zip(right)
                .is_some_and(|(l, r)| l.key == r.key && !l.excluded && !r.excluded);
            if !same && let Some(filter) = left.or(right) {
                return Some(filter);
            }
        }
        joined = false;
        before = Some(token);
    }
    None
}

/// The terms of `input`, a quick link beside an `OR` as words (JD-164
/// D-14): an `OR` between a link and a word has no meaning yet.
fn tokenize(input: &str) -> Vec<Token> {
    let tokens = scan(input, true);
    let or = |at: Option<usize>| {
        at.and_then(|at| tokens.get(at))
            .is_some_and(|token| *token == Token::Or)
    };
    let mut out = Vec::with_capacity(tokens.len());
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Link { written, .. } if or(at.checked_sub(1)) || or(Some(at + 1)) => {
                out.extend(scan(written, false));
            }
            _ => out.push(token.clone()),
        }
    }
    out
}

/// The terms of `input`, with its quick links and filters when `special` is
/// set, else their text as words.
fn scan(input: &str, special: bool) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let excluded = c == '-';
        if excluded {
            chars.next();
        }
        if special && chars.peek() == Some(&'(') {
            let rest: String = chars.clone().collect();
            if let Some((link, len)) = typed_quick_link_at(&rest) {
                let text = &rest[..len];
                chars.by_ref().take(text.chars().count()).for_each(drop);
                tokens.push(Token::Link {
                    link,
                    excluded,
                    written: format!("{}{text}", if excluded { "-" } else { "" }),
                });
                continue;
            }
        }
        if special && chars.peek().is_some_and(|c| "tspTSP".contains(*c)) {
            let rest: String = chars.clone().collect();
            if let Some((filter, len)) = TextFilter::at(&rest, excluded) {
                chars
                    .by_ref()
                    .take(rest[..len].chars().count())
                    .for_each(drop);
                tokens.push(Token::Filter(filter));
                continue;
            }
        }
        let ahead: String = chars.clone().take(6).collect();
        let column = match Column::at(&ahead) {
            Some((column, len)) => {
                chars.by_ref().take(len).for_each(drop);
                // With nothing right after it, the prefix is dropped.
                if chars.peek().is_none_or(|c| c.is_whitespace()) {
                    continue;
                }
                Some(column)
            }
            None => None,
        };
        let (mut text, quote) = if chars.peek() == Some(&'"') {
            chars.next();
            let mut text = String::new();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '"' {
                    closed = true;
                    break;
                }
                text.push(c);
            }
            let open = !closed && !text.is_empty();
            (text, if open { Quote::Open } else { Quote::Closed })
        } else {
            let mut text = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                text.push(c);
                chars.next();
            }
            (text, Quote::None)
        };
        let typing = quote != Quote::Closed
            && chars.peek().is_none()
            && input.ends_with(char::is_alphanumeric);
        let quoted = quote != Quote::None;
        let prefix = if quoted {
            chars.next_if_eq(&'*').is_some()
        } else {
            let trimmed = text.trim_end_matches('*').len();
            let prefix = trimmed < text.len();
            text.truncate(trimmed);
            prefix
        };
        if !quoted && !excluded && !prefix && column.is_none() && text == "OR" {
            tokens.push(Token::Or);
        } else if text.chars().any(char::is_alphanumeric) {
            tokens.push(Token::Term {
                term: Term {
                    text,
                    prefix,
                    column,
                    quoted,
                    typing,
                },
                excluded,
            });
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fts(input: &str) -> Option<String> {
        Query::parse(input).unwrap().and_then(|q| q.to_fts5())
    }

    #[test]
    fn words_are_quoted_and_all_required() {
        assert_eq!(fts("rate limit").unwrap(), r#""rate" AND "limit""#);
        assert_eq!(fts("  single ").unwrap(), r#""single""#);
    }

    #[test]
    fn phrases_prefixes_and_exclusions_translate() {
        assert_eq!(
            fts(r#""rate limit" retry -redis auth*"#).unwrap(),
            r#"("rate limit" AND "retry" AND "auth"*) NOT ("redis")"#
        );
        assert_eq!(fts(r#""rate lim"*"#).unwrap(), r#""rate lim"*"#);
        assert_eq!(
            fts(r#"a -"two words" -b"#).unwrap(),
            r#"("a") NOT ("two words" OR "b")"#
        );
    }

    #[test]
    fn or_joins_neighbouring_terms() {
        assert_eq!(
            fts("redis OR valkey cache").unwrap(),
            r#"("redis" OR "valkey") AND "cache""#
        );
        assert_eq!(fts("a OR b OR c").unwrap(), r#"("a" OR "b" OR "c")"#);
        // A leading, trailing or doubled OR is ignored, and lower-case "or"
        // is an ordinary word.
        assert_eq!(fts("OR a OR").unwrap(), r#""a""#);
        assert_eq!(fts("a OR OR b").unwrap(), r#"("a" OR "b")"#);
        assert_eq!(fts("a or b").unwrap(), r#""a" AND "or" AND "b""#);
        assert_eq!(fts(r#""OR""#).unwrap(), r#""OR""#);
        // An exclusion breaks an OR chain.
        assert_eq!(fts("a OR -b c").unwrap(), r#"("a" AND "c") NOT ("b")"#);
    }

    #[test]
    fn title_and_body_limit_the_term_after_them() {
        assert_eq!(fts("title:x").unwrap(), r#"title : "x""#);
        assert_eq!(fts(r#"body:"a b""#).unwrap(), r#"body : "a b""#);
        assert_eq!(
            fts("Body:x TITLE:y").unwrap(),
            r#"body : "x" AND title : "y""#
        );
        assert_eq!(fts("title:deliv*").unwrap(), r#"title : "deliv"*"#);
        assert_eq!(
            fts(r#"title:"rate lim"*"#).unwrap(),
            r#"title : "rate lim"*"#
        );
        assert_eq!(
            fts("cache -body:redis").unwrap(),
            r#"("cache") NOT (body : "redis")"#
        );
        assert_eq!(
            fts("title:a OR body:b").unwrap(),
            r#"(title : "a" OR body : "b")"#
        );
        // A prefixed OR is a word, not the operator.
        assert_eq!(
            fts("a title:OR b").unwrap(),
            r#""a" AND title : "OR" AND "b""#
        );
    }

    #[test]
    fn a_prefix_with_nothing_after_it_is_dropped() {
        assert_eq!(fts("title:"), None);
        assert_eq!(fts("-body: "), None);
        assert_eq!(fts("title: word").unwrap(), r#""word""#);
        assert_eq!(fts("a body:").unwrap(), r#""a""#);
        assert_eq!(fts("title:*"), None);
        assert_eq!(fts(r#"title:"""#), None);
    }

    #[test]
    fn other_prefixes_are_text() {
        assert_eq!(fts("note:x").unwrap(), r#""note:x""#);
        assert_eq!(fts("titles:x").unwrap(), r#""titles:x""#);
        assert_eq!(fts(r#""title:x""#).unwrap(), r#""title:x""#);
    }

    #[test]
    fn a_prefixed_term_counts_once() {
        let many = vec!["title:w"; MAX_TERMS].join(" ");
        assert!(Query::parse(&many).is_ok());
        let more = vec!["body:w"; MAX_TERMS + 1].join(" ");
        assert!(Query::parse(&more).unwrap_err().0.contains("terms"));
    }

    #[test]
    fn hostile_input_still_translates_safely() {
        assert_eq!(fts("title:title:x").unwrap(), r#"title : "title:x""#);
        assert_eq!(fts("body:-x").unwrap(), r#"body : "-x""#);
        assert_eq!(fts(r#"title:x"y"#).unwrap(), r#"title : "x" AND "y""#);
        assert_eq!(
            fts(r#"body:NEAR(a title:a"b"c"#).unwrap(),
            r#"body : "NEAR(a" AND title : "a" AND "b" AND "c""#
        );
        assert_eq!(fts(r#"title:"a""b""#).unwrap(), r#"title : "a" AND "b""#);
        assert_eq!(fts(r#"say "hello"#).unwrap(), r#""say" AND "hello""#);
        assert_eq!(fts(r#"a"b"#).unwrap(), r#""a" AND "b""#);
        assert_eq!(
            fts(r"NEAR(a b) col:x ^y").unwrap(),
            r#""NEAR(a" AND "b)" AND "col:x" AND "^y""#
        );
        assert_eq!(fts(r#""""#), None);
        assert_eq!(fts("- * -- ** ..."), None);
        assert_eq!(fts(""), None);
        assert_eq!(fts("a**").unwrap(), r#""a"*"#);
    }

    fn titles(input: &str) -> Option<String> {
        let query = Query::parse(input).unwrap()?;
        query
            .titles_fts5(&mut |_, _| Vec::new())
            .map(|(e, changed)| {
                assert!(!changed);
                e
            })
    }

    fn text(input: &str, forced: bool) -> Option<String> {
        Query::parse(input).unwrap()?.text_fts5(forced)
    }

    fn wants_text(input: &str) -> bool {
        Query::parse(input).unwrap().unwrap().wants_text()
    }

    #[test]
    fn the_word_being_typed_is_a_prefix_in_the_titles() {
        assert_eq!(titles("deliv").unwrap(), r#""deliv"*"#);
        assert_eq!(titles("rate lim").unwrap(), r#""rate" AND "lim"*"#);
        // A space or punctuation ends the word.
        assert_eq!(titles("rate ").unwrap(), r#""rate""#);
        assert_eq!(titles("rate.").unwrap(), r#""rate""#);
        assert_eq!(titles("Rate Lim").unwrap(), r#""rate" AND "lim"*"#);
        // A term with other characters is searched as written.
        assert_eq!(titles("items/aur").unwrap(), r#""items/aur"*"#);
        assert_eq!(titles("JD-10").unwrap(), r#""JD-10"*"#);
        assert_eq!(titles("a* b").unwrap(), r#""a"* AND "b"*"#);
    }

    #[test]
    fn phrases_are_words_in_the_titles() {
        assert_eq!(
            titles(r#""approval gate"#).unwrap(),
            r#"("approval" AND "gate"*)"#
        );
        assert_eq!(
            titles(r#""approval gate""#).unwrap(),
            r#"("approval" AND "gate")"#
        );
        assert_eq!(
            titles(r#""approval gate "#).unwrap(),
            r#"("approval" AND "gate")"#
        );
    }

    #[test]
    fn titles_keep_or_and_leave_out_body_terms_and_exclusions() {
        assert_eq!(
            titles("redis OR valkey -cache").unwrap(),
            r#"("redis" OR "valkey")"#
        );
        assert_eq!(titles("title:plan body:migration").unwrap(), r#""plan""#);
        assert_eq!(titles("body:migration"), None);
        assert_eq!(titles("plan -body:redis -title:old").unwrap(), r#""plan""#);
    }

    #[test]
    fn exclusions_keep_their_columns_as_in_the_full_search() {
        // JD-112 AMD01-02: applied apart, to `doc_fts`, in every step.
        let excluded = |input: &str| Query::parse(input).unwrap().unwrap().excluded_fts5();
        assert_eq!(excluded("redis OR valkey -cache").unwrap(), r#""cache""#);
        assert_eq!(
            excluded(r#"plan -body:redis -title:old -"two words""#).unwrap(),
            r#"body : "redis" OR title : "old" OR "two words""#
        );
        assert_eq!(excluded("plan"), None);
    }

    #[test]
    fn close_words_join_the_word_they_stand_for() {
        let query = Query::parse("relase -redis tailsc").unwrap().unwrap();
        let mut asked = Vec::new();
        let (expr, changed) = query
            .titles_fts5(&mut |word, prefix| {
                asked.push((word.to_owned(), prefix));
                match word {
                    "relase" => vec!["release".to_owned(), "relapse".to_owned()],
                    _ => Vec::new(),
                }
            })
            .unwrap();
        assert!(changed);
        assert_eq!(
            expr,
            r#"("relase" OR "release" OR "relapse") AND "tailsc"*"#
        );
        assert_eq!(
            asked,
            [("relase".to_owned(), false), ("tailsc".to_owned(), true)],
            "never an excluded word"
        );
        assert_eq!(query.excluded_words(), ["redis"]);
    }

    #[test]
    fn only_one_word_exclusions_outside_the_text_hold_back_close_words() {
        let excluded = |input: &str| Query::parse(input).unwrap().unwrap().excluded_words();
        assert_eq!(excluded("relase -release"), ["release"]);
        assert_eq!(excluded("relase -title:release"), ["release"]);
        assert_eq!(excluded("relase -body:release"), Vec::<String>::new());
        assert_eq!(
            excluded(r#"relase -"release candidate""#),
            Vec::<String>::new()
        );
        assert_eq!(excluded(r#"relase -"release""#), Vec::<String>::new());
        assert_eq!(excluded("relase -items/aur"), Vec::<String>::new());
    }

    #[test]
    fn the_text_step_searches_full_words_in_the_body() {
        assert_eq!(text("tailscale ", false).unwrap(), r#"body : "tailscale""#);
        assert_eq!(text("tailscale", false), None, "still being typed");
        assert_eq!(
            text("tailscale ser", false).unwrap(),
            r#"body : "tailscale""#
        );
        assert_eq!(
            text("tailscale -funnel ", false).unwrap(),
            r#"body : "tailscale""#
        );
        assert_eq!(text("title:plan ", false), None);
        assert_eq!(
            text("title:plan cache -title:old ", false).unwrap(),
            r#"body : "cache""#
        );
    }

    #[test]
    fn the_text_step_keeps_the_finished_words_of_the_term_being_typed() {
        // JD-117: punctuation ends a word, so only the unfinished part of
        // the last term is left out.
        assert_eq!(text("cache,r", false).unwrap(), r#"body : "cache""#);
        assert_eq!(text("cache,", false).unwrap(), r#"body : "cache,""#);
        assert_eq!(
            text("redis cache,r", false).unwrap(),
            r#"body : "redis" AND body : "cache""#
        );
        assert_eq!(text("items/aur", false).unwrap(), r#"body : "items""#);
        assert_eq!(
            text("rate-limit/ret", false).unwrap(),
            r#"body : "rate-limit""#
        );
        assert_eq!(text(",r", false), None, "no finished word");
        assert_eq!(text("title:cache,r", false), None);
        // Forced, the whole term is a prefix as before.
        assert_eq!(text("body:cache,r", true).unwrap(), r#"body : "cache,r"*"#);
        // The title step still searches the term as written.
        assert_eq!(titles("cache,r").unwrap(), r#""cache,r"*"#);
        assert_eq!(titles("items/aur").unwrap(), r#""items/aur"*"#);
    }

    #[test]
    fn a_document_id_being_typed_has_no_finished_word() {
        // JD-122 DEV-03: the key of an ID being typed is not a word to
        // search the text for, in any case. (`JD-` ends in punctuation, so
        // it is a finished term, searched as written as before JD-117.)
        // Nor is an ID typed without its dash (JD-148 REQ-18).
        for typed in ["JD-1", "JD-12", "jd-1", "NS8-4", "jd12", "jDd-4566"] {
            assert_eq!(text(typed, false), None, "{typed}");
        }
        // Finished terms before it still count; so do other dashed words.
        assert_eq!(text("cache JD-1", false).unwrap(), r#"body : "cache""#);
        assert_eq!(text("rate-l", false).unwrap(), r#"body : "rate""#);
        // Forced, the ID is a prefix as before.
        assert_eq!(text("JD-1", true).unwrap(), r#"body : "JD-1"*"#);
    }

    #[test]
    fn quotes_and_body_terms_force_the_text_step() {
        assert!(wants_text(r#""approval gate"#));
        assert!(wants_text(r#"x "approval gate""#));
        assert!(wants_text("body:migr"));
        assert!(!wants_text("tailscale "));
        assert!(!wants_text(r#"title:"approval gate""#));
        assert!(!wants_text(r#"plan -"approval gate""#));
        assert_eq!(
            text(r#""approval gate"#, true).unwrap(),
            r#"body : "approval gate"*"#
        );
        assert_eq!(
            text(r#""approval gate""#, true).unwrap(),
            r#"body : "approval gate""#
        );
        assert_eq!(text("body:migr", true).unwrap(), r#"body : "migr"*"#);
    }

    #[test]
    fn unusable_queries_are_refused() {
        let err = Query::parse("-redis").unwrap_err();
        assert!(err.0.contains("at least one word"), "{err:?}");
        let long = "a".repeat(MAX_QUERY_CHARS + 1);
        assert!(Query::parse(&long).unwrap_err().0.contains("at most"));
        let many = vec!["w"; MAX_TERMS + 1].join(" ");
        assert!(Query::parse(&many).unwrap_err().0.contains("terms"));
    }

    fn comment(input: &str) -> Option<String> {
        Query::parse(input)
            .unwrap()
            .and_then(|q| q.comment_words())
            .and_then(|words| words.find)
    }

    /// JD-137 AMD01-REQ-02: `comment_fts` has only `body`, so `title:`
    /// terms match no comment; a group left with none finds no comment.
    #[test]
    fn the_comment_expression_leaves_out_title_terms() {
        assert_eq!(comment("title:x"), None);
        assert_eq!(comment("title:x OR body:y").unwrap(), r#"body : "y""#);
        assert_eq!(comment("title:x y"), None);
        assert_eq!(comment("y -title:x").unwrap(), r#""y""#);
        assert_eq!(comment("y -z").unwrap(), r#"("y") NOT ("z")"#);
        assert_eq!(comment("y -z -title:x").unwrap(), r#"("y") NOT ("z")"#);
        assert_eq!(comment("title:a OR b c").unwrap(), r#""b" AND "c""#);
        assert_eq!(
            comment("a OR b c*").unwrap(),
            fts("a OR b c*").unwrap(),
            "without title terms it is the documents' expression"
        );
    }

    /// The quick links of `input`, to find and to leave out, as
    /// `JD-1/<file>#<heading>`, and its words' expression.
    fn links(input: &str) -> (Vec<String>, Vec<String>, Option<String>) {
        let query = Query::parse(input).unwrap().unwrap();
        let names = |links: &[QuickLink]| {
            links
                .iter()
                .map(|link| format!("{} {:?} {:?}", link.id, link.target, link.heading))
                .collect()
        };
        (
            names(query.links()),
            names(query.excluded_links()),
            query.to_fts5(),
        )
    }

    #[test]
    fn a_quick_link_is_a_term_of_its_own() {
        let whole = "JD-1 Document None";
        for (input, found, left_out, words) in [
            ("((JD-1))", vec![whole], vec![], None),
            ("((jd-1)) a", vec![whole], vec![], Some(r#""a""#)),
            ("a -((JD-1)) b", vec![], vec![whole], Some(r#""a" AND "b""#)),
            ("((JD-1))a*", vec![whole], vec![], Some(r#""a"*"#)),
            ("((JD-1)) -a", vec![whole], vec![], None),
        ] {
            let (links, excluded, fts) = links(input);
            assert_eq!(links, found, "{input}");
            assert_eq!(excluded, left_out, "{input}");
            assert_eq!(fts.as_deref(), words, "{input}");
        }
        // Read before quotes and spaces.
        let (found, _, words) = links(r#"((JD-1/notes/x (y)#In "the" - scope)) "a b""#);
        assert_eq!(words.as_deref(), Some(r#""a b""#));
        assert_eq!(
            found,
            [r#"JD-1 File { revision: None, path: "notes/x (y)" } Some("In \"the\" - scope")"#]
        );
    }

    #[test]
    fn a_quick_link_beside_or_and_one_that_is_none_are_words() {
        for (input, words) in [
            ("((JD-1)) OR a", r#"("((JD-1))" OR "a")"#),
            ("a OR ((JD-1#x y))", r#"("a" OR "((JD-1#x") AND "y))""#),
            // As `a -x OR b` is today.
            ("a -((JD-1)) OR b", r#"(("a" OR "b")) NOT ("((JD-1))")"#),
            ("((JD-1-2#x))", r#""((JD-1-2#x))""#),
            ("((JD-1", r#""((JD-1""#),
            ("x((JD-1))", r#""x((JD-1))""#),
            (r#""((JD-1))""#, r#""((JD-1))""#),
            ("title:((JD-1))", r#"title : "((JD-1))""#),
        ] {
            let (found, left_out, fts) = links(input);
            assert_eq!((found.len(), left_out.len()), (0, 0), "{input}");
            assert_eq!(fts.as_deref(), Some(words), "{input}");
        }
        assert!(Query::parse("-((JD-1))").is_err());
        assert!(Query::parse(&"((JD-1)) ".repeat(MAX_TERMS + 1)).is_err());
    }

    /// The filters of `input`, as `[-]key=value,value`, and its words.
    fn filters(input: &str) -> (Vec<String>, Option<String>) {
        let Some(query) = Query::parse(input).unwrap() else {
            return (Vec::new(), None);
        };
        let filters = query.filters().iter().map(|filter| {
            let minus = if filter.excluded { "-" } else { "" };
            format!("{minus}{}={}", filter.key.name(), filter.values.join(","))
        });
        (filters.collect(), query.to_fts5())
    }

    #[test]
    fn a_prefix_with_a_value_right_after_it_is_a_filter() {
        for (input, found, words) in [
            ("type:plans", vec!["type=plans"], None),
            ("TYPE:Plans", vec!["type=Plans"], None),
            ("type:plans,issues", vec!["type=plans,issues"], None),
            ("type:a type:b", vec!["type=a", "type=b"], None),
            (
                "type:a status:b x",
                vec!["type=a", "status=b"],
                Some(r#""x""#),
            ),
            ("-type:plans,ideas", vec!["-type=plans,ideas"], None),
            ("type:plans,", vec!["type=plans"], None),
            ("type:,plans,,x", vec!["type=plans,x"], None),
            ("tag:web/ui tags:b", vec!["tag=web/ui", "tag=b"], None),
            ("project:a-b", vec!["project=a-b"], None),
            (r#"type:plans"x y""#, vec!["type=plans"], Some(r#""x y""#)),
            ("-status:done", vec!["-status=done"], None),
            ("tag:caf\u{e9}", vec!["tag=caf\u{e9}"], None),
            // A value is as written: which exist is the store's to say.
            ("type:plan* a", vec!["type=plan*"], Some(r#""a""#)),
        ] {
            let (filters, fts) = filters(input);
            assert_eq!(filters, found, "{input}");
            assert_eq!(fts.as_deref(), words, "{input}");
        }
    }

    #[test]
    fn a_prefix_without_a_value_right_after_it_is_a_word() {
        for (input, words) in [
            ("type:", r#""type:""#),
            ("type: plans", r#""type:" AND "plans""#),
            ("type:, plans", r#""type:," AND "plans""#),
            (r#"type:"plans""#, r#""type:" AND "plans""#),
            (r#""type:plans""#, r#""type:plans""#),
            ("title:type:plans", r#"title : "type:plans""#),
            ("body:tag:x", r#"body : "tag:x""#),
            ("--type:plans a -b", r#""a""#),
            ("types:plans", r#""types:plans""#),
            ("mytype:plans", r#""mytype:plans""#),
            ("type", r#""type""#),
            ("projects status", r#""projects" AND "status""#),
            // The words of a quick link beside an OR stay words.
            (
                "a OR ((JD-1#x type:y))",
                r#"("a" OR "((JD-1#x") AND "type:y))""#,
            ),
        ] {
            let (found, fts) = filters(input);
            assert_eq!(found, Vec::<String>::new(), "{input}");
            let fts = fts.unwrap();
            assert!(fts.contains(words), "{input}: {fts}");
        }
    }

    #[test]
    fn or_joins_filters_of_one_kind_and_nothing_else() {
        for (input, found) in [
            ("type:a OR type:b", vec!["type=a", "type=b"]),
            ("tag:a OR tags:b OR tag:c", vec!["tag=a", "tag=b", "tag=c"]),
            // It joins nothing here.
            ("OR type:a", vec!["type=a"]),
            ("type:a OR", vec!["type=a"]),
            ("type:a OR OR type:b", vec!["type=a", "type=b"]),
            ("a OR b type:c", vec!["type=c"]),
        ] {
            assert_eq!(filters(input).0, found, "{input}");
        }
        for (input, named) in [
            ("cache OR type:plans", "type:plans"),
            ("type:plans OR cache", "type:plans"),
            ("Type:plans OR status:draft", "Type:plans"),
            ("((JD-1)) OR type:plans", "type:plans"),
            ("type:a OR -type:b", "type:a"),
            ("-type:a OR type:b", "-type:a"),
            ("a OR b OR tag:c", "tag:c"),
        ] {
            let message = Query::parse(input).unwrap_err().0;
            let start = format!("OR cannot join {named} with something else.");
            assert!(message.starts_with(&start), "{input}: {message}");
            let quoted = named.trim_start_matches('-');
            assert!(message.contains(&format!("put {quoted} in quotes")));
        }
    }

    #[test]
    fn filters_need_no_words_and_count_their_values() {
        assert_eq!(filters("type:a -b"), (vec!["type=a".into()], None));
        assert!(Query::parse("-b").is_err());
        assert!(Query::parse("-((JD-1))").is_err());
        assert!(Query::parse("-((JD-1)) tag:a").is_ok());
        let values = |n: usize| format!("type:{}", vec!["a"; n].join(","));
        assert!(Query::parse(&values(MAX_TERMS)).is_ok());
        assert!(Query::parse(&values(MAX_TERMS + 1)).is_err());
        assert!(Query::parse(&format!("w {}", values(MAX_TERMS))).is_err());
        // Nothing to find in a comment, and nothing to suggest.
        let query = Query::parse("type:a -b").unwrap().unwrap();
        assert_eq!(query.comment_words(), None);
        assert_eq!(query.words().leave_out.as_deref(), Some(r#""b""#));
        assert_eq!(query.wanted_words(), Vec::<String>::new());
        assert!(!query.wants_text());
    }

    #[test]
    fn a_prefix_at_the_end_waits_for_its_value() {
        for (input, key) in [
            ("type:", Some(FilterKey::Type)),
            ("cache -Status: ", Some(FilterKey::Status)),
            ("project:,", Some(FilterKey::Project)),
            ("type:plans tags:", Some(FilterKey::Tag)),
            ("type:plans,", None),
            ("type: plans", None),
            ("\"type:", None),
            ("title:type:", None),
            ("types:", None),
            ("type", None),
            ("", None),
        ] {
            assert_eq!(Query::open_filter(input), key, "{input}");
        }
    }

    #[test]
    fn a_filter_being_typed_is_not_yet_wrong() {
        for (input, unfinished) in [
            ("-s", true),
            ("-Stat", true),
            ("-type:", true),
            ("-redis -ta", true),
            ("type:plans OR", false),
            ("type:plans OR ty", true),
            ("cache OR type:plans", true),
            // Refused for the words, whatever is typed next.
            ("-redis", false),
            ("-\"ty", false),
            ("-ty -redis", false),
            ("-statuses", false),
            // Not refused.
            ("cache -ty", false),
            ("type:plans -s", false),
            ("ty", false),
            ("", false),
        ] {
            assert_eq!(Query::is_unfinished(input), unfinished, "{input}");
        }
        let long = format!("{}cache OR type:plans", "x".repeat(MAX_QUERY_CHARS));
        assert!(!Query::is_unfinished(&long));
    }
}
