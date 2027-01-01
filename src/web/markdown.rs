//! Obsidian-style Markdown to safe HTML, on the server.
//!
//! `pulldown-cmark` parses the body (front matter is split off first) with
//! tables, footnotes, strikethrough, task lists and wiki links. The events
//! are then filtered before `pulldown-cmark` writes them out:
//!
//! - raw HTML, block or inline, becomes text, so it is escaped and shown,
//!   except its comments (`<!-- ... -->`), which are dropped;
//! - links keep only `http`, `https`, `mailto`, relative and `#` targets,
//!   and external ones get `rel="noopener noreferrer"`; images are never
//!   loaded, only linked;
//! - wiki links, embeds and document IDs resolve through a [`Resolver`];
//! - `> [!type] Title` block quotes become callouts, folded with `-`/`+`;
//! - `==highlights==`, `#tags` and `%%comments%%` are handled in text;
//! - headings get prefixed, unique IDs, collected for an "On this page"
//!   list;
//! - Mermaid blocks become placeholders that the page's script draws with
//!   Pele, and `PlantUML` blocks an image from the configured server.
//!
//! Every `Html` event that reaches the writer is written here, from escaped
//! parts; everything else is escaped by `pulldown-cmark`. So the output has
//! no element, attribute or URL scheme this module did not write.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use pulldown_cmark::{CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Tag, TagEnd};

use super::plantuml;
use super::quick_links::QuickLinks;
use crate::document::front_matter;
pub use crate::document::headings::Heading;
use crate::document::headings::{self, Headings, slug};
use crate::document::keys::KeyList;
use crate::document::links::{
    InPlace, QuickLink, QuickParse, ShownText, document_id_at, highlight_parts, quick_link_at,
    tag_at,
};
use crate::document::questions;
use crate::store::{LinkFiles, TextLink};

/// Where a wiki link points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The document.
    pub id: String,
    /// The file of a multi-file document, if not its main file.
    pub file: Option<String>,
}

/// The document a quick link names (JD-138 D-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickDocument {
    /// Live: its title and latest revision.
    Live {
        /// Its title.
        title: String,
        /// Its latest revision.
        revision: u64,
        /// Whether its project is one the reader views: outside their
        /// project set, a link shows only what was written (JD-164 D-21).
        inside: bool,
    },
    /// Archived.
    Archived,
    /// No such document.
    Missing,
}

/// A comment a quick link names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentState {
    /// Live (a restored comment is live again).
    Live,
    /// Removed: its link still opens its place on the Comments tab.
    Removed,
    /// Never given.
    Missing,
}

/// An approval record a quick link names (JD-173 AMD01-REQ-12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalRecord {
    /// An approval, of the main file or of a sub-file.
    Approval {
        /// The sub-file's path when it was approved.
        file: Option<String>,
        /// Whether it was withdrawn, or follows one that was.
        withdrawn: bool,
    },
    /// The withdrawal of approval `of`.
    Withdrawal {
        /// The number of the approval it withdrew.
        of: u64,
    },
}

/// Resolves links against the store, for [`render`].
pub trait Resolver {
    /// The document (or file) a wiki link target names: a title or alias,
    /// or a file of the document being shown.
    fn wiki(&self, target: &str) -> Option<Target>;
    /// Whether `id` is a live document.
    fn document(&self, id: &str) -> bool;
    /// The document `id`, for a quick link.
    fn quick_document(&self, id: &str) -> QuickDocument;
    /// Comment `number` of the live document `id`.
    fn comment(&self, id: &str, number: u64) -> CommentState;
    /// Approval record `number` of the live document `id`, if there is one.
    fn approval(&self, id: &str, number: u64) -> Option<ApprovalRecord>;
    /// The files of the live document `id` at the latest revision or at
    /// `revision` (one that exists). The renderer asks once per document
    /// and revision in a render.
    fn files(&self, id: &str, revision: Option<u64>) -> LinkFiles;
    /// The key list of the live document `id`'s project as it is now, for
    /// a short form (JD-138 D-14); `None` when it cannot be read. The
    /// renderer asks only when a short form is needed, once per project in
    /// a render (AMD01-REQ-02).
    fn key_list(&self, id: &str) -> Option<Arc<KeyList>>;
    /// The headings of the live document `id`'s main file, or of its
    /// sub-file `file`, as they are now, for a quick link to one (JD-164
    /// D-18). The renderer asks for each such link, so the resolver keeps
    /// what it has read: a page reads a file once.
    fn headings(&self, id: &str, file: Option<&str>) -> Rc<Headings>;
}

/// A rendered document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendered {
    /// The HTML.
    pub html: String,
    /// The headings, in order.
    pub headings: Vec<Heading>,
    /// Whether it has a Mermaid diagram, so the page loads Pele.
    pub needs_pele: bool,
    /// Whether it has a fenced code block with a language class, so the
    /// page offers highlight.js (JD-141 amendment 01 D-09).
    pub needs_highlight: bool,
    /// Its `PlantUML` diagrams when the server draws them, each once, for
    /// the image cache.
    pub diagrams: Vec<plantuml::Diagram>,
    /// The links to documents it resolved, in order: wiki links and bare
    /// document IDs, for the link map (JD-122 D-14).
    pub links: Vec<TextLink>,
}

/// [`render_with`] for a `PlantUML` server URL, or `""` for source (tests).
#[cfg(test)]
#[must_use]
pub fn render(markdown: &str, resolver: &dyn Resolver, plantuml_url: &str) -> Rendered {
    render_with(
        markdown,
        resolver,
        &plantuml::Diagrams::server_or_source(plantuml_url),
    )
}

/// Renders a document file (front matter and body) or a body alone,
/// drawing `PlantUML` diagrams as `diagrams` says. When the server draws
/// them, each block is an image from
/// `/admin/diagrams/<key>.svg`, and [`Rendered::diagrams`] lists them.
#[must_use]
pub fn render_with(
    markdown: &str,
    resolver: &dyn Resolver,
    diagrams: &plantuml::Diagrams,
) -> Rendered {
    let body = front_matter::split(markdown).map_or(markdown, |(_, body)| body);
    let shown = ShownText::of(body);
    let events = shown.events();
    let headings = headings::headings(&events);
    let items = events.into_iter().map(Item::Md).collect();
    written(items, headings, true, resolver, diagrams)
}

/// What the document page shows for the question with an ID where it ends;
/// `None` for nothing to see. The control of a question in one place takes
/// the second argument as its element's `id`.
pub(crate) type Controls<'c> = &'c dyn Fn(&str, Option<&str>) -> Option<String>;

/// The `id` of the element where a page shows question `id`.
pub(crate) fn question_anchor(id: &str) -> String {
    format!("q-{id}")
}

/// [`render_with`], for the page where the questions are answered (JD-179
/// REQ-03): each has its address where it starts, and its control, HTML
/// that `controls` writes from escaped parts, where it ends.
#[must_use]
pub(crate) fn render_asking(
    markdown: &str,
    resolver: &dyn Resolver,
    diagrams: &plantuml::Diagrams,
    controls: Controls<'_>,
) -> Rendered {
    let body = front_matter::split(markdown).map_or(markdown, |(_, body)| body);
    let shown = ShownText::of(body);
    let headings = headings::headings(&shown.events());
    let places = places(body, &shown, controls);
    let kept = places.iter().map(|(mark, (kept, _))| (*mark, *kept));
    let items = shown
        .events_with(&kept.collect())
        .into_iter()
        .map(|event| match placed(&event, &places) {
            Some(html) => Item::Own(html.to_owned()),
            None => Item::Md(event),
        })
        .collect();
    written(items, headings, true, resolver, diagrams)
}

/// The Markdown of a question, `text`, rendered to stand on the page beside
/// the question itself: without the `id`s that the page has already.
#[must_use]
pub(crate) fn render_question(
    text: &str,
    resolver: &dyn Resolver,
    diagrams: &plantuml::Diagrams,
) -> Rendered {
    let shown = ShownText::of(text);
    let items = shown.events().into_iter().map(Item::Md).collect();
    written(items, Vec::new(), false, resolver, diagrams)
}

/// The words of `markdown` on one line, without its marks.
#[must_use]
pub(crate) fn plain(markdown: &str) -> String {
    let mut text = String::new();
    for event in ShownText::of(markdown).events() {
        match event {
            Event::Text(part) | Event::Code(part) | Event::Html(part) | Event::InlineHtml(part) => {
                text.push_str(&part);
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::Start(Tag::Paragraph | Tag::Item | Tag::TableCell | Tag::CodeBlock(_))
            | Event::End(TagEnd::Item | TagEnd::Paragraph | TagEnd::Heading(_)) => text.push(' '),
            _ => {}
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What stands in the place of a marker: whether it can be seen, and its
/// HTML.
type Places = HashMap<char, (InPlace, String)>;

/// What `controls` puts in the text `shown` of `body`, by the character of
/// the marker it replaces.
fn places(body: &str, shown: &ShownText<'_>, controls: Controls<'_>) -> Places {
    let marks: HashMap<usize, char> = shown
        .signs()
        .iter()
        .map(|sign| (sign.at.start, sign.mark))
        .collect();
    let mut places = Places::new();
    let mut put = |at: usize, kept: InPlace, html: String| {
        if let Some(mark) = marks.get(&at) {
            places.insert(*mark, (kept, html));
        }
    };
    for question in questions::read(body).questions {
        let anchor = question_anchor(&question.id);
        let address = || format!("<span class=\"ua-at\" id=\"{}\"></span>", escape(&anchor));
        let starts = question.at.start;
        if let Some(ends) = question.ends {
            put(starts, InPlace::Address, address());
            if let Some(control) = controls(&question.id, None) {
                put(ends.start, InPlace::Shown, control);
            }
        } else if let Some(control) = controls(&question.id, Some(&anchor)) {
            put(starts, InPlace::Shown, control);
        } else {
            put(starts, InPlace::Address, address());
        }
    }
    places
}

/// The HTML that `places` has for the marker `event` stands for.
fn placed<'p>(event: &Event<'_>, places: &'p Places) -> Option<&'p str> {
    let Event::Text(text) = event else {
        return None;
    };
    let mut chars = text.chars();
    let (_, html) = places.get(&chars.next()?)?;
    chars.next().is_none().then_some(html)
}

/// Writes `items` out, whose headings are `headings`; without `anchors`,
/// no element gets an `id`.
fn written(
    items: Vec<Item<'_>>,
    headings: Vec<Heading>,
    anchors: bool,
    resolver: &dyn Resolver,
    diagrams: &plantuml::Diagrams,
) -> Rendered {
    let mut renderer = Renderer {
        resolver,
        plantuml_url: diagrams.server_url().trim_end_matches('/'),
        draw_here: matches!(diagrams, plantuml::Diagrams::Cli(_)),
        diagrams: Vec::new(),
        out: Vec::with_capacity(items.len()),
        headings,
        headings_shown: 0,
        anchors,
        needs_pele: false,
        needs_highlight: false,
        closings: Vec::new(),
        quotes: Vec::new(),
        links: RefCell::new(Vec::new()),
        quick_links: QuickLinks::new(resolver),
        paragraphs: 0,
        items: 0,
    };
    renderer.run(items);
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, renderer.out.into_iter());
    Rendered {
        html,
        headings: renderer.headings,
        needs_pele: renderer.needs_pele,
        needs_highlight: renderer.needs_highlight,
        diagrams: renderer.diagrams,
        links: renderer.links.into_inner(),
    }
}

/// An event to write: one from the parser, or HTML this module wrote.
/// Keeping them apart means raw HTML from the document can never pass as
/// this module's own.
enum Item<'a> {
    Md(Event<'a>),
    Own(String),
}

/// What a block quote turned into, to close it.
enum Quote {
    Plain,
    Callout { folds: bool },
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "two say how to render, two what the page needs"
)]
struct Renderer<'r, 'a> {
    resolver: &'r dyn Resolver,
    plantuml_url: &'r str,
    /// Whether the server draws `PlantUML` diagrams (`Diagrams::Cli`).
    draw_here: bool,
    diagrams: Vec<plantuml::Diagram>,
    out: Vec<Event<'a>>,
    /// The body's headings, and how many of them are written.
    headings: Vec<Heading>,
    headings_shown: usize,
    /// Whether elements get an `id`.
    anchors: bool,
    needs_pele: bool,
    needs_highlight: bool,
    /// How to close each open link: `</a>`, `</span>` or nothing.
    closings: Vec<&'static str>,
    quotes: Vec<Quote>,
    /// The links to documents resolved so far, for [`Rendered::links`].
    links: RefCell<Vec<TextLink>>,
    /// The quick links, each thing they name looked up once per render.
    quick_links: QuickLinks<'r>,
    /// Open paragraphs and list items: a soft line break shows as one
    /// in a paragraph outside list items, as Obsidian shows it (Q-48).
    paragraphs: usize,
    items: usize,
}

impl<'a> Renderer<'_, 'a> {
    fn run(&mut self, mut events: Vec<Item<'a>>) {
        let mut i = 0;
        while i < events.len() {
            let item = std::mem::replace(&mut events[i], Item::Md(Event::SoftBreak));
            i += 1;
            let event = match item {
                Item::Own(html) => {
                    self.out.push(Event::Html(html.into()));
                    continue;
                }
                Item::Md(event) => event,
            };
            match event {
                Event::Start(Tag::BlockQuote(_)) => {
                    if let Some(open) = callout(&mut events, i) {
                        self.quotes.push(Quote::Callout { folds: open.folds });
                        self.out.push(Event::Html(open.html.into()));
                    } else {
                        self.quotes.push(Quote::Plain);
                        self.out.push(Event::Start(Tag::BlockQuote(None)));
                    }
                }
                Event::End(TagEnd::BlockQuote(_)) => match self.quotes.pop() {
                    Some(Quote::Callout { folds: true }) => self.html("</div></details>"),
                    Some(Quote::Callout { folds: false }) => self.html("</div></div>"),
                    _ => self.out.push(Event::End(TagEnd::BlockQuote(None))),
                },
                Event::Start(Tag::Heading { level, .. }) => {
                    let heading = self.headings.get(self.headings_shown);
                    self.headings_shown += 1;
                    self.out.push(Event::Start(Tag::Heading {
                        level: demoted(level),
                        id: heading.map(|h| h.id.clone().into()),
                        classes: Vec::new(),
                        attrs: Vec::new(),
                    }));
                }
                Event::End(TagEnd::Heading(level)) => {
                    self.out.push(Event::End(TagEnd::Heading(demoted(level))));
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    let (text, next) =
                        collect_text(&events, i, |e| matches!(e, Event::End(TagEnd::CodeBlock)));
                    i = next;
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().unwrap_or("").to_owned()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                    let block = self.code_block(&lang, &text);
                    self.out.push(Event::Html(block.into()));
                }
                Event::Start(Tag::HtmlBlock) => self.html("<pre class=\"raw-html\">"),
                Event::End(TagEnd::HtmlBlock) => self.html("</pre>"),
                Event::Html(raw) | Event::InlineHtml(raw) => self.out.push(Event::Text(raw)),
                Event::Start(Tag::Table(alignments)) => {
                    self.html("<div class=\"table-wrap\">");
                    self.out.push(Event::Start(Tag::Table(alignments)));
                }
                Event::End(TagEnd::Table) => {
                    self.out.push(Event::End(TagEnd::Table));
                    self.html("</div>");
                }
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    ..
                }) => self.open_link(link_type, &dest_url, &title),
                Event::End(TagEnd::Link) => {
                    let closing = self.closings.pop().unwrap_or("");
                    if !closing.is_empty() {
                        self.html(closing);
                    }
                }
                Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    ..
                }) => {
                    let (alt, next) =
                        collect_text(&events, i, |e| matches!(e, Event::End(TagEnd::Image)));
                    i = next;
                    let image = self.image(link_type, &dest_url, &alt);
                    self.out.push(Event::Html(image.into()));
                }
                Event::Text(text) => {
                    let parts = self.text(&text);
                    self.out.extend(parts);
                }
                other => self.line_structure(other),
            }
        }
    }

    /// Any other event, keeping count of paragraphs and list items: a soft
    /// line break shows as a line break in a paragraph outside list items
    /// (Q-48).
    fn line_structure(&mut self, event: Event<'a>) {
        let event = match event {
            Event::Start(Tag::FootnoteDefinition(_)) | Event::End(TagEnd::FootnoteDefinition)
                if !self.anchors =>
            {
                return;
            }
            Event::Start(Tag::Paragraph) => {
                self.paragraphs += 1;
                event
            }
            Event::End(TagEnd::Paragraph) => {
                self.paragraphs = self.paragraphs.saturating_sub(1);
                event
            }
            Event::Start(Tag::Item) => {
                self.items += 1;
                event
            }
            Event::End(TagEnd::Item) => {
                self.items = self.items.saturating_sub(1);
                event
            }
            Event::SoftBreak if self.paragraphs > 0 && self.items == 0 => Event::HardBreak,
            other => other,
        };
        self.out.push(event);
    }

    fn html(&mut self, html: &'static str) {
        self.out.push(Event::Html(CowStr::Borrowed(html)));
    }

    fn open_link(&mut self, link_type: LinkType, dest: &str, title: &str) {
        if matches!(link_type, LinkType::WikiLink { .. }) {
            if let Some(href) = self.wiki_href(dest) {
                let open = format!("<a class=\"wikilink\" href=\"{}\">", escape(&href));
                self.out.push(Event::Html(open.into()));
                self.closings.push("</a>");
            } else {
                self.html(
                    "<span class=\"wikilink unresolved\" title=\"No document with this title\">",
                );
                self.closings.push("</span>");
            }
            return;
        }
        match safe_href(dest) {
            Some(external) => {
                let rel = if external {
                    " rel=\"noopener noreferrer\""
                } else {
                    ""
                };
                let title = if title.is_empty() {
                    String::new()
                } else {
                    format!(" title=\"{}\"", escape(title))
                };
                let open = format!("<a href=\"{}\"{rel}{title}>", escape(dest));
                self.out.push(Event::Html(open.into()));
                self.closings.push("</a>");
            }
            None => self.closings.push(""),
        }
    }

    /// The page a wiki link target opens: `[[Title]]`, `[[Title#Heading]]`,
    /// `[[#Heading]]` or a file of the current document.
    fn wiki_href(&self, dest: &str) -> Option<String> {
        let (page, heading) = match dest.split_once('#') {
            Some((page, heading)) => (page.trim(), Some(heading.trim())),
            None => (dest.trim(), None),
        };
        let anchor = heading
            .filter(|h| !h.is_empty())
            .map(|h| format!("#h-{}", slug(h)))
            .unwrap_or_default();
        if page.is_empty() {
            return (!anchor.is_empty()).then_some(anchor);
        }
        let target = self.resolver.wiki(page)?;
        self.links.borrow_mut().push(TextLink {
            target: target.id.clone(),
            wiki: true,
            file: None,
        });
        let mut href = format!("/admin/documents/{}", target.id);
        if let Some(file) = target.file {
            href.push_str("?file=");
            href.extend(form_urlencoded::byte_serialize(file.as_bytes()));
        }
        href.push_str(&anchor);
        Some(href)
    }

    fn image(&self, link_type: LinkType, dest: &str, alt: &str) -> String {
        if matches!(link_type, LinkType::WikiLink { .. }) {
            let label = format!(
                "Embedded: {}",
                escape(if alt.is_empty() { dest } else { alt })
            );
            return match self.wiki_href(dest) {
                Some(href) => format!(
                    "<a class=\"wikilink embed\" href=\"{}\">{label}</a>",
                    escape(&href)
                ),
                None => format!(
                    "<span class=\"wikilink embed unresolved\" title=\"No document with this title\">{label}</span>"
                ),
            };
        }
        let label = format!("Image: {}", escape(if alt.is_empty() { dest } else { alt }));
        match safe_href(dest) {
            Some(external) => {
                let rel = if external {
                    " rel=\"noopener noreferrer\""
                } else {
                    ""
                };
                format!(
                    "<a class=\"image-link\" href=\"{}\"{rel}>{label}</a>",
                    escape(dest)
                )
            }
            None => format!(
                "<span class=\"image-link\">{}</span>",
                escape(&format!("Image: {alt}"))
            ),
        }
    }

    fn code_block(&mut self, lang: &str, text: &str) -> String {
        let source = format!(
            "<pre class=\"diagram-source\"><code>{}</code></pre>",
            escape(text)
        );
        match lang.to_ascii_lowercase().as_str() {
            "mermaid" => {
                self.needs_pele = true;
                format!("<div class=\"diagram mermaid\" data-diagram=\"mermaid\">{source}</div>")
            }
            "plantuml" | "puml" if self.draw_here => {
                let diagram = plantuml::Diagram::of(text);
                let html = format!(
                    "<figure class=\"diagram plantuml\"><img src=\"/admin/diagrams/{}.svg\" alt=\"PlantUML diagram\" loading=\"lazy\"><details><summary>Show source</summary>{source}</details></figure>",
                    diagram.key
                );
                if !self.diagrams.iter().any(|d| d.key == diagram.key) {
                    self.diagrams.push(diagram);
                }
                html
            }
            "plantuml" | "puml" => {
                let encoded = (!self.plantuml_url.is_empty())
                    .then(|| plantuml::encode(text))
                    .flatten();
                match encoded {
                    Some(encoded) => format!(
                        "<figure class=\"diagram plantuml\"><img src=\"{}/svg/{encoded}\" alt=\"PlantUML diagram\" loading=\"lazy\"><details><summary>Show source</summary>{source}</details></figure>",
                        escape(self.plantuml_url)
                    ),
                    None => format!(
                        "<figure class=\"diagram plantuml\"><figcaption>PlantUML diagram (source)</figcaption>{source}</figure>"
                    ),
                }
            }
            _ => {
                let label = if lang.is_empty() {
                    String::new()
                } else {
                    format!("<span class=\"code-lang\">{}</span>", escape(lang))
                };
                // The language as a class for highlight.js, only when it
                // is a plain name (JD-141 amendment 01 D-09).
                let name = lang.to_ascii_lowercase();
                let class = if !name.is_empty()
                    && name.bytes().all(|b| {
                        b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || matches!(b, b'+' | b'#' | b'.' | b'_' | b'-')
                    }) {
                    self.needs_highlight = true;
                    format!(" class=\"language-{name}\"")
                } else {
                    String::new()
                };
                format!(
                    "<figure class=\"code\">{label}<pre><code{class}>{}</code></pre></figure>",
                    escape(text)
                )
            }
        }
    }

    /// Text outside code: highlights everywhere, and tags and document IDs
    /// outside links.
    fn text(&self, text: &str) -> Vec<Event<'a>> {
        let mut parts = Vec::new();
        for (part, marked) in highlight_parts(text) {
            if marked {
                parts.push(Event::Html(CowStr::Borrowed("<mark>")));
                self.words(part, &mut parts);
                parts.push(Event::Html(CowStr::Borrowed("</mark>")));
            } else {
                self.words(part, &mut parts);
            }
        }
        parts
    }

    /// `text` with `#tags` as chips and known document IDs as links.
    fn words(&self, text: &str, parts: &mut Vec<Event<'a>>) {
        if text.is_empty() {
            return;
        }
        if !self.closings.is_empty() {
            parts.push(Event::Text(text.to_owned().into()));
            return;
        }
        let mut plain = String::new();
        let mut chars = text.char_indices().peekable();
        let mut previous: Option<char> = None;
        while let Some((at, c)) = chars.next() {
            if c == '('
                && let Some((parsed, len)) = quick_link_at(&text[at..])
            {
                let written = &text[at..at + len];
                match parsed {
                    QuickParse::Link(link) => {
                        if !plain.is_empty() {
                            parts.push(Event::Text(std::mem::take(&mut plain).into()));
                        }
                        parts.push(Event::Html(self.quick(&link, written).into()));
                    }
                    QuickParse::Text => plain.push_str(written),
                }
                let end = at + len;
                while chars.peek().is_some_and(|(i, _)| *i < end) {
                    chars.next();
                }
                previous = Some(')');
                continue;
            }
            let boundary = previous.is_none_or(|p| !p.is_alphanumeric() && p != '_');
            let token = if c == '#' && previous.is_none_or(char::is_whitespace) {
                tag_at(&text[at..]).map(|tag| (tag, true))
            } else if c.is_ascii_uppercase() && boundary {
                document_id_at(&text[at..])
                    .filter(|id| self.resolver.document(id))
                    .map(|id| (id, false))
            } else {
                None
            };
            if let Some((token, is_tag)) = token {
                if !plain.is_empty() {
                    parts.push(Event::Text(std::mem::take(&mut plain).into()));
                }
                let html = if is_tag {
                    format!("<span class=\"chip tag\">{}</span>", escape(token))
                } else {
                    self.links.borrow_mut().push(TextLink {
                        target: token.to_owned(),
                        wiki: false,
                        file: None,
                    });
                    format!(
                        "<a class=\"docid\" href=\"/admin/documents/{0}\">{0}</a>",
                        escape(token)
                    )
                };
                parts.push(Event::Html(html.into()));
                let end = at + token.len();
                while chars.peek().is_some_and(|(i, _)| *i < end) {
                    chars.next();
                }
                previous = token.chars().last();
                continue;
            }
            plain.push(c);
            previous = Some(c);
        }
        if !plain.is_empty() {
            parts.push(Event::Text(plain.into()));
        }
    }

    /// A quick link as HTML (JD-138 D-02, D-12): a link labelled with what
    /// it names, or the text as written, marked unresolved with the reason.
    /// One to a heading that is not there still opens its document or file,
    /// marked with that (JD-164 D-18).
    fn quick(&self, link: &QuickLink, written: &str) -> String {
        match self.quick_links.show(link, written) {
            Ok(found) => {
                self.links.borrow_mut().push(TextLink {
                    target: link.id.clone(),
                    wiki: false,
                    file: found.file,
                });
                let (class, title) = match found.missing {
                    Some(reason) => (
                        "quicklink no-heading",
                        format!(" title=\"{}\"", escape(&reason)),
                    ),
                    None => ("quicklink", String::new()),
                };
                format!(
                    "<a class=\"{class}\" href=\"{}\"{title}>{}</a>",
                    escape(&found.href),
                    escape(&found.label)
                )
            }
            Err(reason) => format!(
                "<span class=\"quicklink unresolved\" title=\"{}\">{}</span>",
                escape(&reason),
                escape(written)
            ),
        }
    }
}

/// An opening callout: its HTML and whether it folds.
struct CalloutOpen {
    html: String,
    folds: bool,
}

/// If the block quote whose content starts at `events[i]` is a callout
/// (`> [!type]...`), rewrites its first line in place and returns how to
/// open it.
fn callout(events: &mut Vec<Item<'_>>, i: usize) -> Option<CalloutOpen> {
    if !matches!(events.get(i), Some(Item::Md(Event::Start(Tag::Paragraph)))) {
        return None;
    }
    let Some(Item::Md(Event::Text(first))) = events.get(i + 1) else {
        return None;
    };
    let rest = first.strip_prefix("[!")?;
    let (kind, after) = rest.split_once(']')?;
    if kind.is_empty()
        || !kind
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let (fold, title) = match after.chars().next() {
        Some('-') => (Some(false), &after[1..]),
        Some('+') => (Some(true), &after[1..]),
        _ => (None, after),
    };
    let title = title.trim_start().to_owned();
    let class = callout_class(kind);
    // The title runs to the end of the first line.
    let end = events[i + 2..]
        .iter()
        .position(|e| {
            matches!(
                e,
                Item::Md(Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph))
            )
        })
        .map(|p| p + i + 2)?;
    let empty_title = title.is_empty() && end == i + 2;
    let title_event = if empty_title {
        let mut name = kind.to_ascii_lowercase();
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        Event::Text(name.into())
    } else {
        Event::Text(title.into())
    };
    let (open, title_open, title_close) = match fold {
        None => (
            format!("<div class=\"callout callout-{class}\">"),
            "<div class=\"callout-title\">",
            "</div><div class=\"callout-body\">",
        ),
        Some(open) => (
            format!(
                "<details class=\"callout callout-{class}\"{}>",
                if open { " open" } else { "" }
            ),
            "<summary class=\"callout-title\">",
            "</summary><div class=\"callout-body\">",
        ),
    };
    // After the title: the rest of the paragraph, if any, opens a new one.
    let after_title = match events[end] {
        Item::Md(Event::End(TagEnd::Paragraph)) => vec![Item::Own(title_close.to_owned())],
        _ => vec![
            Item::Own(title_close.to_owned()),
            Item::Md(Event::Start(Tag::Paragraph)),
        ],
    };
    events.splice(end..=end, after_title);
    events.splice(
        i..=i + 1,
        [Item::Own(title_open.to_owned()), Item::Md(title_event)],
    );
    Some(CalloutOpen {
        html: open,
        folds: fold.is_some(),
    })
}

/// The class of a callout type: Obsidian's types and aliases, and `note`
/// for any other.
fn callout_class(kind: &str) -> &'static str {
    match kind.to_ascii_lowercase().as_str() {
        "abstract" | "summary" | "tldr" => "abstract",
        "info" => "info",
        "todo" => "todo",
        "tip" | "hint" | "important" => "tip",
        "success" | "check" | "done" => "success",
        "question" | "help" | "faq" => "question",
        "warning" | "caution" | "attention" => "warning",
        "failure" | "fail" | "missing" => "failure",
        "danger" | "error" => "danger",
        "bug" => "bug",
        "example" => "example",
        "quote" | "cite" => "quote",
        _ => "note",
    }
}

/// A document heading one level down, so the page title stays the page's
/// only `<h1>`; `######` stays an `<h6>`.
fn demoted(level: HeadingLevel) -> HeadingLevel {
    match level {
        HeadingLevel::H1 => HeadingLevel::H2,
        HeadingLevel::H2 => HeadingLevel::H3,
        HeadingLevel::H3 => HeadingLevel::H4,
        HeadingLevel::H4 => HeadingLevel::H5,
        HeadingLevel::H5 | HeadingLevel::H6 => HeadingLevel::H6,
    }
}

/// The text inside a container from `events[i]` up to the event `is_end`
/// matches, and the index after it.
fn collect_text(
    events: &[Item<'_>],
    i: usize,
    is_end: impl Fn(&Event<'_>) -> bool,
) -> (String, usize) {
    let mut text = String::new();
    let mut j = i;
    while let Some(item) = events.get(j) {
        j += 1;
        let Item::Md(event) = item else { continue };
        if is_end(event) {
            break;
        }
        if let Event::Text(t) | Event::Code(t) = event {
            text.push_str(t);
        }
    }
    (text, j)
}

/// `Some(external)` for a target a link may use: `http`, `https` and
/// `mailto` (external), and relative or `#` targets; `None` for any other
/// scheme. Whitespace and control characters, which browsers drop from a
/// URL, are ignored when finding the scheme.
fn safe_href(url: &str) -> Option<bool> {
    let compact: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect::<String>()
        .to_ascii_lowercase();
    if compact.starts_with("//") {
        return Some(true);
    }
    match compact.find(':') {
        Some(colon) if !compact[..colon].contains(['/', '?', '#']) => {
            matches!(&compact[..colon], "http" | "https" | "mailto").then_some(true)
        }
        _ => Some(false),
    }
}

/// `text` escaped for HTML text and double-quoted attributes.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod tests;
