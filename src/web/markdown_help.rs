//! The editor's Markdown help (JD-141 amendment 01 D-08): what to type and
//! what it gives, and the editor's keys. `templates/markdown_help.html`
//! lists [`EXAMPLES`] and [`KEYS`], and a renderer test renders every
//! example and checks it gives what the dialog says.

/// One row of the help: Markdown to type, and what it gives.
pub(crate) struct Example {
    /// What the row is about, such as "Headings".
    pub(crate) what: &'static str,
    /// The Markdown, as typed.
    pub(crate) typed: &'static str,
    /// What it gives, in words.
    pub(crate) gives: &'static str,
    /// Pieces of the rendered HTML that show it gives that (read by the
    /// renderer's tests, never shown).
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the renderer's tests check the examples by it")
    )]
    pub(crate) shows: &'static [&'static str],
    /// Text the rendered page must not hold (a hidden comment), or empty.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the renderer's tests check the examples by it")
    )]
    pub(crate) hides: &'static str,
}

/// The help's examples, in the order the dialog shows them.
pub(crate) const EXAMPLES: &[Example] = &[
    Example {
        what: "Headings",
        typed: "## A section\n### A part of it",
        gives: "Headings: two # for a section, up to six for smaller ones.",
        // A page's own title is its only top-level heading: the text's
        // headings sit one level below.
        shows: &[">A section</h3>", ">A part of it</h4>"],
        hides: "",
    },
    Example {
        what: "Emphasis",
        typed: "**bold**, _italic_, ~~struck out~~",
        gives: "Bold, italic and struck-out text.",
        shows: &[
            "<strong>bold</strong>",
            "<em>italic</em>",
            "<del>struck out</del>",
        ],
        hides: "",
    },
    Example {
        what: "Lists",
        typed: "- an item\n- another\n\n1. first\n2. second",
        gives: "A bulleted list and a numbered one. Enter starts the next item.",
        shows: &["<ul>", "<ol>", "<li>first</li>"],
        hides: "",
    },
    Example {
        what: "Task lists",
        typed: "- [ ] to do\n- [x] done",
        gives: "A list of tasks, each with a box.",
        shows: &["type=\"checkbox\"", "checked"],
        hides: "",
    },
    Example {
        what: "Nesting",
        typed: "- an item\n  - inside it",
        gives: "A list inside an item: indent it by the item's marker (Tab does it).",
        shows: &["<ul>\n<li>inside it</li>\n</ul>"],
        hides: "",
    },
    Example {
        what: "Links",
        typed: "[a web page](https://example.com)",
        gives: "A link to a web page.",
        shows: &["<a href=\"https://example.com\""],
        hides: "",
    },
    Example {
        what: "Wiki links",
        typed: "[[Other plan]]",
        gives: "A link to a document by its title, as in Obsidian.",
        shows: &["href=\"/admin/documents/JD-2\""],
        hides: "",
    },
    Example {
        what: "Quick links",
        typed: "((JD-2))",
        gives: "A link to a document by its ID, showing its title. The (( )) button finds one.",
        shows: &["href=\"/admin/documents/JD-2\"", "Other plan"],
        hides: "",
    },
    Example {
        what: "Quick links to comments and approvals",
        typed: "((JD-2-1)) and ((JD-6-A1))",
        gives: "Links to a comment and to an approval, by the IDs their tabs show.",
        shows: &[
            "href=\"/admin/documents/JD-2/comments#c1\"",
            "href=\"/admin/documents/JD-6/approvals#a1\"",
        ],
        hides: "",
    },
    Example {
        what: "Quick links to headings",
        typed: "((JD-5#In scope))",
        gives: "A link to a heading, by its text or the ID it starts with, such as STEP-03.",
        shows: &[
            "href=\"/admin/documents/JD-5#h-in-scope\"",
            "Backlog › In scope",
        ],
        hides: "",
    },
    Example {
        what: "Code",
        typed: "`code` in a line",
        gives: "Code within a line of text.",
        shows: &["<code>code</code>"],
        hides: "",
    },
    Example {
        what: "Code blocks",
        typed: "```rust\nfn main() {}\n```",
        gives: "A block of code. Name its language after the backticks.",
        shows: &["<pre><code", "fn main() {}"],
        hides: "",
    },
    Example {
        what: "Quotes",
        typed: "> Quoted text",
        gives: "A quotation.",
        shows: &["<blockquote>"],
        hides: "",
    },
    Example {
        what: "Callouts",
        typed: "> [!tip] A title\n> The text",
        gives: "A callout: note, tip, warning, danger or abstract.",
        shows: &["callout", "A title", "The text"],
        hides: "",
    },
    Example {
        what: "Tables",
        typed: "| Name | Size |\n|---|---|\n| One | 2 |",
        gives: "A table. The line of dashes ends its heading.",
        shows: &["<table>", "<th>Name</th>", "<td>One</td>"],
        hides: "",
    },
    Example {
        what: "Highlights",
        typed: "==highlighted==",
        gives: "Highlighted text.",
        shows: &["<mark>highlighted</mark>"],
        hides: "",
    },
    Example {
        what: "Tags",
        typed: "#idea",
        gives: "A tag, which search finds.",
        shows: &["class=\"chip tag\">#idea</span>"],
        hides: "",
    },
    Example {
        what: "Comments",
        typed: "Shown %%not shown%%",
        gives: "A comment, kept in the text but not shown on the page.",
        shows: &["Shown"],
        hides: "not shown",
    },
    Example {
        what: "HTML comments",
        typed: "Shown <!-- not shown -->",
        gives: "The same, as HTML writes it. This one may run over several paragraphs.",
        shows: &["Shown"],
        hides: "not shown",
    },
    Example {
        what: "Mermaid diagrams",
        typed: "```mermaid\nflowchart LR\n  A --> B\n```",
        gives: "A diagram drawn from Mermaid text.",
        shows: &["mermaid"],
        hides: "",
    },
    Example {
        what: "PlantUML diagrams",
        typed: "```plantuml\n@startuml\nA -> B\n@enduml\n```",
        gives: "A diagram drawn from PlantUML text, when the server has a PlantUML server.",
        shows: &["<img"],
        hides: "",
    },
];

/// The editor's keys, as the help lists them: the keys, and what they do.
pub(crate) const KEYS: &[(&str, &str)] = &[
    ("Ctrl+B", "Bold"),
    ("Ctrl+I", "Italic"),
    ("Ctrl+K", "Link"),
    ("Enter", "Continues a list; on an empty item, ends it"),
    ("Tab", "Nests a list item, or types a tab"),
    ("Shift+Tab", "Takes a list item back a level"),
    (
        "Escape, then Tab",
        "Leaves the text (Escape, then Shift+Tab: the toolbar)",
    ),
    ("Escape", "Leaves full screen"),
];
