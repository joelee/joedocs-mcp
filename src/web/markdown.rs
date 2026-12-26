//! Obsidian-style Markdown to safe HTML, on the server.
//!
//! `pulldown-cmark` parses the body (front matter is split off first) with
//! tables, footnotes, strikethrough, task lists and wiki links. The events
//! are then filtered before `pulldown-cmark` writes them out:
//!
//! - raw HTML, block or inline, becomes text, so it is escaped and shown;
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
use crate::document::front_matter;
pub use crate::document::headings::Heading;
use crate::document::headings::{self, Headings, slug};
use crate::document::keys::KeyList;
use crate::document::links::{
    QuickLink, QuickParse, QuickTarget, document_id_at, highlight_parts, quick_link_at, tag_at,
};
use crate::store::{FileMatch, LinkFiles, TextLink};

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

/// A resolved quick link.
struct QuickResolved {
    /// Its address.
    href: String,
    /// Its label.
    label: String,
    /// The sub-file it names.
    file: Option<String>,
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
    let events = crate::document::links::visible_events(body);
    let mut renderer = Renderer {
        resolver,
        plantuml_url: diagrams.server_url().trim_end_matches('/'),
        draw_here: matches!(diagrams, plantuml::Diagrams::Cli(_)),
        diagrams: Vec::new(),
        out: Vec::with_capacity(events.len()),
        headings: headings::headings(&events),
        headings_shown: 0,
        needs_pele: false,
        needs_highlight: false,
        closings: Vec::new(),
        quotes: Vec::new(),
        links: RefCell::new(Vec::new()),
        quick_documents: RefCell::new(HashMap::new()),
        quick_files: RefCell::new(HashMap::new()),
        key_lists: RefCell::new(HashMap::new()),
        paragraphs: 0,
        items: 0,
    };
    renderer.run(events.into_iter().map(Item::Md).collect());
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

/// A document's ID and a revision (`None`: the latest).
type FilesAt = (String, Option<u64>);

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
    needs_pele: bool,
    needs_highlight: bool,
    /// How to close each open link: `</a>`, `</span>` or nothing.
    closings: Vec<&'static str>,
    quotes: Vec<Quote>,
    /// The links to documents resolved so far, for [`Rendered::links`].
    links: RefCell<Vec<TextLink>>,
    /// The documents quick links named, each looked up once.
    quick_documents: RefCell<HashMap<String, QuickDocument>>,
    /// Each document's files at a revision (`None`: the latest), read
    /// once per render (JD-138 D-12).
    quick_files: RefCell<HashMap<FilesAt, Rc<LinkFiles>>>,
    /// Each project's key list, by project key, read once per render and
    /// only for a short form (AMD01-REQ-02).
    key_lists: RefCell<HashMap<String, Option<Arc<KeyList>>>>,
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
        match self.resolve_quick(link) {
            Ok(mut found) => {
                let missing = link
                    .heading
                    .as_deref()
                    .and_then(|heading| self.open_heading(link, heading, &mut found));
                self.links.borrow_mut().push(TextLink {
                    target: link.id.clone(),
                    wiki: false,
                    file: found.file,
                });
                let (class, title) = match missing {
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

    /// Makes `found`, what `link` names, open the heading `written` of it
    /// and show it, or returns why it has none. The latest revision's
    /// heading is looked up; an older one's is not, since that means
    /// reading the history, so its address is made from the text (JD-164
    /// D-18).
    fn open_heading(
        &self,
        link: &QuickLink,
        written: &str,
        found: &mut QuickResolved,
    ) -> Option<String> {
        let older = matches!(
            link.target,
            QuickTarget::Revision(_)
                | QuickTarget::File {
                    revision: Some(_),
                    ..
                }
        );
        let mut missing = None;
        let (anchor, shown) = if older {
            (format!("#h-{}", slug(written)), written.to_owned())
        } else {
            let file = found.file.as_deref();
            let headings = self.resolver.headings(&link.id, file);
            if let Some(heading) = headings.find(written) {
                (format!("#{}", heading.id), heading.label())
            } else {
                let of = file.map_or_else(String::new, |file| format!("{file} of "));
                missing = Some(format!("{of}{} has no heading {written}", link.id));
                (String::new(), written.to_owned())
            }
        };
        found.href.push_str(&anchor);
        found.label.push_str(" › ");
        found.label.push_str(&shown);
        missing
    }

    /// Where a quick link points, its label and the sub-file it names, or
    /// why it cannot point; its heading left aside.
    fn resolve_quick(&self, link: &QuickLink) -> Result<QuickResolved, String> {
        let id = &link.id;
        let (title, latest) = match self.quick_document(id) {
            QuickDocument::Live { title, revision } => (title, revision),
            QuickDocument::Archived => return Err(format!("{id} is archived")),
            QuickDocument::Missing => return Err(format!("No document {id}")),
        };
        let page = format!("/admin/documents/{id}");
        let main = |href, label| QuickResolved {
            href,
            label,
            file: None,
        };
        let at_revision = |n: u64| -> Result<QuickResolved, String> {
            if n == 0 || n > latest {
                return Err(format!("{id} has no revision {n}"));
            }
            Ok(main(
                format!("{page}?version={n}"),
                format!("{id} r{n}: {title}"),
            ))
        };
        match &link.target {
            QuickTarget::Document => Ok(main(page.clone(), format!("{id}: {title}"))),
            QuickTarget::Revision(n) => at_revision(*n),
            QuickTarget::Comment(n) => {
                let what = match self.resolver.comment(id, *n) {
                    CommentState::Live => "comment",
                    CommentState::Removed => "removed comment",
                    CommentState::Missing => return Err(format!("{id} has no comment {n}")),
                };
                Ok(main(
                    format!("{page}/comments#c{n}"),
                    format!("{id}-{n}: {what} on {title}"),
                ))
            }
            QuickTarget::File { revision, path } => {
                if let Some(n) = revision {
                    at_revision(*n)?;
                }
                let files = self.quick_files(id, *revision);
                if path.eq_ignore_ascii_case(&files.main) {
                    return match revision {
                        Some(n) => at_revision(*n),
                        None => Ok(main(page.clone(), format!("{id}: {title}"))),
                    };
                }
                // The exact path, then a short form, then another case
                // (D-12).
                let file = match files.find(path, || self.quick_key_list(id)) {
                    FileMatch::Found(file) => file,
                    FileMatch::Ambiguous(named) => {
                        return Err(format!(
                            "{path} matches {} files of {id}: {}",
                            named.len(),
                            named.join(", ")
                        ));
                    }
                    FileMatch::Missing => {
                        return Err(match revision {
                            Some(n) => format!("{id} had no file {path} at revision {n}"),
                            None if files.archived.iter().any(|a| a.eq_ignore_ascii_case(path)) => {
                                format!("{path} of {id} is archived")
                            }
                            None => format!("{id} has no file {path}"),
                        });
                    }
                };
                let mut href = format!("{page}?file=");
                href.extend(form_urlencoded::byte_serialize(file.as_bytes()));
                let shown = match revision {
                    Some(n) => {
                        href.push_str("&version=");
                        href.push_str(&n.to_string());
                        format!("{id} r{n}")
                    }
                    None => id.clone(),
                };
                // The file's first heading as it is now, else its path
                // (D-13).
                let label = files
                    .headings
                    .get(&file.to_lowercase())
                    .map_or(file, String::as_str);
                Ok(QuickResolved {
                    href,
                    label: format!("{shown} › {label}"),
                    file: Some(file.to_owned()),
                })
            }
        }
    }

    /// The document `id`, looked up once per render.
    fn quick_document(&self, id: &str) -> QuickDocument {
        if let Some(known) = self.quick_documents.borrow().get(id) {
            return known.clone();
        }
        let found = self.resolver.quick_document(id);
        self.quick_documents
            .borrow_mut()
            .insert(id.to_owned(), found.clone());
        found
    }

    /// The key list of `id`'s project, read once per project in a render.
    fn quick_key_list(&self, id: &str) -> Option<Arc<KeyList>> {
        let project = id.split_once('-').map_or(id, |(key, _)| key);
        if let Some(known) = self.key_lists.borrow().get(project) {
            return known.clone();
        }
        let list = self.resolver.key_list(id);
        self.key_lists
            .borrow_mut()
            .insert(project.to_owned(), list.clone());
        list
    }

    /// The files of `id` at `revision`, read once per render.
    fn quick_files(&self, id: &str, revision: Option<u64>) -> Rc<LinkFiles> {
        let key = (id.to_owned(), revision);
        if let Some(known) = self.quick_files.borrow().get(&key) {
            return Rc::clone(known);
        }
        let files = Rc::new(self.resolver.files(id, revision));
        self.quick_files.borrow_mut().insert(key, Rc::clone(&files));
        files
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
fn escape(text: &str) -> String {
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
