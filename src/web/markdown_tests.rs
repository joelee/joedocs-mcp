//! Tests for the Markdown renderer: one per row of the feature table in
//! JD-32 section 8, and hostile fixtures that must not produce active
//! content.

use super::*;
use crate::web::plantuml::tests::long_diagram;

/// A resolver over a fixed set of documents.
struct Fixed;

impl Resolver for Fixed {
    fn wiki(&self, target: &str) -> Option<Target> {
        match target.to_lowercase().as_str() {
            "other plan" | "the alias" => Some(Target {
                id: "JD-2".into(),
                file: None,
            }),
            "items/one" | "one" => Some(Target {
                id: "JD-5".into(),
                file: Some("items/one".into()),
            }),
            _ => None,
        }
    }

    fn document(&self, id: &str) -> bool {
        matches!(id, "JD-1" | "JD-2" | "JD-5" | "JD-9" | "NT-14")
    }

    fn quick_document(&self, id: &str) -> QuickDocument {
        let live = |title: &str, revision| QuickDocument::Live {
            title: title.into(),
            revision,
            inside: id != "ZZ-1",
        };
        match id {
            "JD-1" => live("First plan", 3),
            "JD-2" => live("Other plan", 5),
            "JD-5" => live("Backlog", 4),
            "JD-6" => live("Plan with amendments", 6),
            "JD-9" => live("<b>Bold</b> & \"co\"", 1),
            "NT-14" => live("A note", 1),
            "ZZ-1" => live("Secret plan", 3),
            "JD-7" => QuickDocument::Archived,
            _ => QuickDocument::Missing,
        }
    }

    fn comment(&self, id: &str, number: u64) -> CommentState {
        match (id, number) {
            // 3 was removed and restored: live again.
            ("JD-2", 1 | 3) | ("ZZ-1", 4) => CommentState::Live,
            ("JD-2", 2) => CommentState::Removed,
            _ => CommentState::Missing,
        }
    }

    fn approval(&self, id: &str, number: u64) -> Option<ApprovalRecord> {
        let approval = |file: Option<&str>, withdrawn| ApprovalRecord::Approval {
            file: file.map(str::to_owned),
            withdrawn,
        };
        match (id, number) {
            ("JD-6", 1) => Some(approval(None, false)),
            ("JD-6", 2) | ("ZZ-1", 5) => Some(approval(Some("amendments/01-x"), false)),
            ("JD-6", 3) => Some(approval(None, true)),
            ("JD-6", 4) => Some(ApprovalRecord::Withdrawal { of: 3 }),
            _ => None,
        }
    }

    fn files(&self, id: &str, revision: Option<u64>) -> LinkFiles {
        let paths = |paths: &[&str]| paths.iter().map(|p| (*p).to_owned()).collect();
        match (id, revision) {
            ("JD-5", None) => LinkFiles {
                main: "Backlog".into(),
                files: paths(&["items/headed", "items/one", "notes/x (draft)"]),
                archived: paths(&["old/gone"]),
                doc_type: "notes".into(),
                headings: jd5_headings(),
            },
            // Revision 2, before `notes/x (draft)` existed, with a file
            // since archived. Headings are always the live files' (D-13).
            ("JD-5", Some(_)) => LinkFiles {
                main: "Backlog".into(),
                files: paths(&["items/headed", "items/one", "old/gone"]),
                archived: Vec::new(),
                doc_type: "notes".into(),
                headings: jd5_headings(),
            },
            ("JD-6", None) => amended(&[
                "AMD03",
                "amendments/01-x",
                "amendments/02-a",
                "amendments/02-b",
                "amendments/03-c",
            ]),
            // Revision 2, before the amendments.
            ("JD-6", Some(_)) => amended(&["AMD03"]),
            ("ZZ-1", _) => LinkFiles {
                main: "Secret plan".into(),
                headings: [("notes/x".to_owned(), "Secret notes".to_owned())]
                    .into_iter()
                    .collect(),
                ..amended(&[
                    "amendments/01-secret",
                    "amendments/02-secret-a",
                    "amendments/02-secret-b",
                    "notes/x",
                ])
            },
            (_, _) => LinkFiles {
                main: "Main".into(),
                ..LinkFiles::default()
            },
        }
    }

    fn key_list(&self, _id: &str) -> Option<Arc<KeyList>> {
        Some(Arc::new(KeyList::built_in().unwrap()))
    }

    fn headings(&self, id: &str, file: Option<&str>) -> Rc<Headings> {
        Rc::new(Headings::of(match (id, file) {
            ("JD-5", None) => BACKLOG,
            ("JD-5", Some("items/one")) => "# One\n\n## In scope\n",
            ("JD-6", Some("amendments/01-x")) => "## AMD01-03 - Later\n",
            ("ZZ-1", _) => "# Scope\n\n## STEP-03 - Secret step\n",
            _ => "",
        }))
    }
}

/// JD-5's main file.
const BACKLOG: &str = "---\ntitle: Backlog\n---\n\n# Backlog\n\n## In scope\n\n\
                       ### STEP-03 - \\<b> & `co`\n\n## In scope\n\n## Scope (draft)\n";

/// JD-5's live files' first headings, by lower-case path.
fn jd5_headings() -> std::collections::BTreeMap<String, String> {
    [("items/headed".to_owned(), "Item <b> & co".to_owned())]
        .into_iter()
        .collect()
}

/// A plan's files: the built-in short form `AMD{n}` names its
/// `amendments/*` ones.
fn amended(files: &[&str]) -> LinkFiles {
    LinkFiles {
        main: "Plan with amendments".into(),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        doc_type: "plans".into(),
        ..LinkFiles::default()
    }
}

/// [`Fixed`], counting the reads of each document's files and of the
/// key lists.
#[derive(Default)]
struct Counting {
    reads: RefCell<Vec<(String, Option<u64>)>>,
    key_lists: RefCell<Vec<String>>,
    headings: RefCell<Vec<(String, Option<String>)>>,
}

impl Resolver for Counting {
    fn wiki(&self, target: &str) -> Option<Target> {
        Fixed.wiki(target)
    }

    fn document(&self, id: &str) -> bool {
        Fixed.document(id)
    }

    fn quick_document(&self, id: &str) -> QuickDocument {
        Fixed.quick_document(id)
    }

    fn comment(&self, id: &str, number: u64) -> CommentState {
        Fixed.comment(id, number)
    }

    fn approval(&self, id: &str, number: u64) -> Option<ApprovalRecord> {
        Fixed.approval(id, number)
    }

    fn files(&self, id: &str, revision: Option<u64>) -> LinkFiles {
        self.reads.borrow_mut().push((id.to_owned(), revision));
        Fixed.files(id, revision)
    }

    fn key_list(&self, id: &str) -> Option<Arc<KeyList>> {
        self.key_lists.borrow_mut().push(id.to_owned());
        Fixed.key_list(id)
    }

    fn headings(&self, id: &str, file: Option<&str>) -> Rc<Headings> {
        self.headings
            .borrow_mut()
            .push((id.to_owned(), file.map(str::to_owned)));
        Fixed.headings(id, file)
    }
}

fn html(markdown: &str) -> String {
    render(markdown, &Fixed, "").html
}

/// Every real tag in `html` (escaped text has no `<`).
fn tags(html: &str) -> Vec<&str> {
    html.split('<')
        .skip(1)
        .filter_map(|rest| rest.split_once('>').map(|(tag, _)| tag))
        .collect()
}

/// The attributes of a tag, as `(name, value)`, honouring double quotes.
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = tag.split_once(char::is_whitespace).map_or("", |(_, r)| r);
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return out;
        }
        let name_len = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let name = rest[..name_len].to_ascii_lowercase();
        rest = &rest[name_len..];
        let mut value = String::new();
        if let Some(after) = rest.strip_prefix('=') {
            if let Some(quoted) = after.strip_prefix('"') {
                let end = quoted.find('"').expect("closed quote");
                value = quoted[..end].to_owned();
                rest = &quoted[end + 1..];
            } else {
                let end = after.find(char::is_whitespace).unwrap_or(after.len());
                value = after[..end].to_owned();
                rest = &after[end..];
            }
        }
        out.push((name, value));
    }
}

/// Whether `html` holds no active content.
fn assert_inert(html: &str) {
    for tag in tags(html) {
        let lower = tag.to_ascii_lowercase();
        let name = lower.split_whitespace().next().unwrap_or("");
        for banned in [
            "script", "iframe", "style", "object", "embed", "form", "base", "meta", "link", "svg",
        ] {
            assert_ne!(name.trim_start_matches('/'), banned, "<{tag}> in {html}");
        }
        assert_ne!(name, "img", "<{tag}> in {html}");
        for (attribute, value) in attributes(tag) {
            assert!(
                !attribute.starts_with("on"),
                "event attribute in <{tag}>: {html}"
            );
            assert_ne!(attribute, "style", "style in <{tag}>");
            assert!(
                !attribute.contains(['"', '<', '\'']),
                "a broken attribute in <{tag}>: {html}"
            );
            if matches!(attribute.as_str(), "href" | "src") {
                let value = value.to_ascii_lowercase();
                for scheme in ["javascript:", "data:", "vbscript:"] {
                    assert!(!value.contains(scheme), "{scheme} in <{tag}>: {html}");
                }
            }
        }
    }
}

#[test]
fn front_matter_is_not_rendered_as_text() {
    let rendered = render(
        "---\ntitle: Secret title\nstatus: draft\n---\n# Hello\n",
        &Fixed,
        "",
    );
    assert!(!rendered.html.contains("Secret title"), "{}", rendered.html);
    assert!(rendered.html.contains("Hello"));
    // A file without front matter renders whole.
    assert!(html("Plain *text*").contains("<em>text</em>"));
}

#[test]
fn wiki_links_resolve_by_title_alias_and_file() {
    let out = html("See [[Other plan]], [[the alias|that one]] and [[Other plan#Next steps]].");
    assert!(
        out.contains("<a class=\"wikilink\" href=\"/admin/documents/JD-2\">Other plan</a>"),
        "{out}"
    );
    assert!(
        out.contains("href=\"/admin/documents/JD-2\">that one</a>"),
        "{out}"
    );
    assert!(
        out.contains("href=\"/admin/documents/JD-2#h-next-steps\""),
        "{out}"
    );
    let file = html("[[items/one]]");
    assert!(
        file.contains("href=\"/admin/documents/JD-5?file=items%2Fone\""),
        "{file}"
    );
    let same = html("[[#Scope]]");
    assert!(same.contains("href=\"#h-scope\""), "{same}");
    let missing = html("[[No such page]]");
    assert!(
        missing.contains("class=\"wikilink unresolved\""),
        "{missing}"
    );
    assert!(missing.contains("No document with this title"), "{missing}");
    assert!(!missing.contains("<a"), "{missing}");
}

#[test]
fn embeds_are_links_not_transclusions() {
    let out = html("![[Other plan]]");
    assert!(out.contains("class=\"wikilink embed\""), "{out}");
    assert!(out.contains("href=\"/admin/documents/JD-2\""), "{out}");
    assert!(out.contains("Embedded"), "{out}");
}

#[test]
fn document_ids_link_when_they_exist() {
    let out = html("Follows JD-1 and NT-14, not XX-9 or JD-1x or aJD-1.");
    assert!(
        out.contains("<a class=\"docid\" href=\"/admin/documents/JD-1\">JD-1</a>"),
        "{out}"
    );
    assert!(out.contains("href=\"/admin/documents/NT-14\""), "{out}");
    assert!(!out.contains("XX-9</a>"), "{out}");
    assert!(!out.contains("JD-1x</a>"), "{out}");
    assert_eq!(out.matches("class=\"docid\"").count(), 2, "{out}");
    let code = html("`JD-1` and\n\n    JD-2\n");
    assert!(!code.contains("docid"), "{code}");
}

#[test]
fn callouts_get_their_type_title_and_folding() {
    let out = html("> [!warning] Mind the gap\n> Body text.\n");
    assert!(out.contains("class=\"callout callout-warning\""), "{out}");
    assert!(
        out.contains("<div class=\"callout-title\">Mind the gap</div>"),
        "{out}"
    );
    assert!(out.contains("Body text."), "{out}");
    assert!(!out.contains("[!warning]"), "{out}");
    let folded = html("> [!tip]- Closed\n> Hidden.\n");
    assert!(
        folded.contains("<details class=\"callout callout-tip\">"),
        "{folded}"
    );
    assert!(
        folded.contains("<summary class=\"callout-title\">Closed</summary>"),
        "{folded}"
    );
    let open = html("> [!info]+ Open\n> Shown.\n");
    assert!(
        open.contains("<details class=\"callout callout-info\" open>"),
        "{open}"
    );
    let alias = html("> [!TLDR]\n> Short.\n");
    assert!(alias.contains("callout-abstract"), "{alias}");
    assert!(
        alias.contains(">Tldr<"),
        "default title from the type: {alias}"
    );
    let unknown = html("> [!banana] Odd\n> Text\n");
    assert!(unknown.contains("callout-note"), "{unknown}");
    let quote = html("> Just a quote.\n");
    assert!(quote.contains("<blockquote>"), "{quote}");
    let nested = html("> [!note] Outer\n> > [!bug] Inner\n> > text\n");
    assert!(
        nested.contains("callout-note") && nested.contains("callout-bug"),
        "{nested}"
    );
    assert_eq!(
        nested.matches("<div class=\"callout callout-").count(),
        2,
        "{nested}"
    );
    assert_eq!(nested.matches("</div></div>").count(), 2, "{nested}");
}

#[test]
fn a_line_break_in_a_paragraph_shows_as_one() {
    // Q-48: a paragraph, a quote and a callout's body keep their lines.
    let out = html("first line\nsecond line\n");
    assert!(out.contains("first line<br />\nsecond line"), "{out}");
    let quote = html("> one\n> two\n");
    assert!(quote.contains("one<br />\ntwo"), "{quote}");
    let callout = html("> [!note] Title\n> body one\n> body two\n");
    assert!(
        callout.contains("<div class=\"callout-title\">Title</div>"),
        "{callout}"
    );
    assert!(callout.contains("body one<br />\nbody two"), "{callout}");
    assert!(!callout.contains("Title<br"), "{callout}");
    // Links on either side of the break still render.
    let links = html("See [[Other plan]]\nand ((JD-1)).\n");
    assert!(links.contains("<br />"), "{links}");
    assert!(links.contains("href=\"/admin/documents/JD-2\""), "{links}");
    assert!(links.contains("href=\"/admin/documents/JD-1\""), "{links}");
}

#[test]
fn line_breaks_stay_soft_in_lists_headings_tables_and_code() {
    let tight = html("- one\n  more\n- two\n");
    assert!(!tight.contains("<br"), "{tight}");
    let loose = html("- one\n  more\n\n- two\n");
    assert!(!loose.contains("<br"), "{loose}");
    let numbered = html("1. one\n   more\n");
    assert!(!numbered.contains("<br"), "{numbered}");
    let quoted_list = html("> - one\n>   more\n");
    assert!(!quoted_list.contains("<br"), "{quoted_list}");
    let setext = html("a heading\non two lines\n===\n");
    assert!(!setext.contains("<br"), "{setext}");
    let table = html("| a | b |\n|---|---|\n| 1 | 2 |\n");
    assert!(!table.contains("<br"), "{table}");
    let code = html("```\nx\ny\n```\n");
    assert!(!code.contains("<br"), "{code}");
    // A paragraph after a list breaks again.
    let after = html("- item\n\nnext\nline\n");
    assert!(after.contains("next<br />\nline"), "{after}");
}

#[test]
fn tables_task_lists_strikethrough_and_footnotes() {
    let out = html(
        "| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done\n- [ ] todo\n\n~~old~~ and a note[^1].\n\n[^1]: The note.\n",
    );
    assert!(out.contains("<div class=\"table-wrap\"><table>"), "{out}");
    assert!(out.contains("</table>\n</div>"), "{out}");
    assert!(out.contains("type=\"checkbox\""), "{out}");
    assert!(out.contains("disabled"), "{out}");
    assert!(out.contains("<del>old</del>"), "{out}");
    assert!(out.contains("footnote"), "{out}");
}

#[test]
fn highlights_tags_and_comments() {
    let out = html("Some ==important== words with #release/next and #todo, not #123 or a#b.");
    assert!(out.contains("<mark>important</mark>"), "{out}");
    assert!(
        out.contains("<span class=\"chip tag\">#release/next</span>"),
        "{out}"
    );
    assert!(
        out.contains("<span class=\"chip tag\">#todo</span>"),
        "{out}"
    );
    assert!(!out.contains(">#123<"), "{out}");
    assert!(!out.contains(">#b<"), "{out}");
    let comments = html("Before %%hidden **note**%% after.\n\n`%%kept%%`\n");
    assert!(!comments.contains("hidden"), "{comments}");
    assert!(comments.contains("Before  after."), "{comments}");
    assert!(comments.contains("%%kept%%"), "{comments}");
    // A comment that does not close in its paragraph stays visible.
    let open = html("An %%open comment\n\nnext paragraph %% here");
    assert!(open.contains("open comment"), "{open}");
}

#[test]
fn html_comments_are_hidden() {
    // On lines of its own, one line or many, blank lines among them.
    for body in [
        "One.\n\n<!-- hidden -->\n\nTwo.",
        "One.\n<!-- hidden -->\nTwo.",
        "One.\n\n<!--\nhidden **bold**\n\n# hidden\n\n- hidden\n-->\n\nTwo.",
        "One.\n\n  <!-- hidden --> <!-- hidden -->  \n\nTwo.",
        "One.\n\n<!-- hidden -- -> hidden -->\nTwo.",
    ] {
        assert_eq!(html(body), "<p>One.</p>\n<p>Two.</p>\n", "{body}");
    }
    // Within a line, across lines, and next to formatting.
    for (body, shown) in [
        ("One <!-- hidden -->two.", "<p>One two.</p>\n"),
        ("One <!-- hidden\nhidden -->two.", "<p>One two.</p>\n"),
        (
            "**One<!-- hidden -->** two.",
            "<p><strong>One</strong> two.</p>\n",
        ),
        ("One <!--> two <!---> three.", "<p>One  two  three.</p>\n"),
        ("One <!-- %% -->two %% three.", "<p>One two %% three.</p>\n"),
        ("One %%a <!-- b --> c%%two.", "<p>One two.</p>\n"),
    ] {
        assert_eq!(html(body), shown, "{body}");
    }
    // In a list, a quote, a callout, a table and a heading.
    for body in [
        "- One <!-- hidden -->\n- <!-- hidden -->\n- Two",
        "> <!-- hidden\n> hidden -->\n> One",
        "> [!note] One <!-- hidden -->\n> <!-- hidden -->\n> Two",
        "| One <!-- hidden --> | b |\n|---|---|\n| <!-- hidden --> | c |",
        "# One <!-- hidden -->",
    ] {
        let out = html(body);
        assert!(out.contains("One"), "{body}: {out}");
        assert!(!out.contains("hidden"), "{body}: {out}");
        assert!(!out.contains("raw-html"), "{body}: {out}");
        assert!(!out.contains("--"), "{body}: {out}");
    }
}

#[test]
fn only_whole_html_comments_outside_code_are_hidden() {
    // Code keeps them.
    for body in [
        "`<!-- kept -->`",
        "```html\n<!-- kept -->\n```",
        "```\n<!-- kept -->\n```",
        "~~~\n<!-- kept -->\n~~~",
        "- One\n\n  ```html\n  <!-- kept -->\n  ```",
        "> ```html\n> <!-- kept -->\n> ```",
        "> [!note] One\n> ```html\n> <!-- kept -->\n> ```",
        "<!-- a -->\n```html\n<!-- kept -->\n```\n<!-- b -->",
        "    <!-- kept -->",
    ] {
        let out = html(body);
        assert!(out.contains("&lt;!-- kept --&gt;"), "{body}: {out}");
    }
    // Over several lines too, blank ones among them.
    let out = html("```html\n<!--\nkept one\n\nkept two\n-->\n```\n\nThree.");
    for line in ["&lt;!--", "kept one", "kept two", "--&gt;"] {
        assert!(out.contains(line), "{line}: {out}");
    }
    // One that never closes stays, so the rest of the file is not lost.
    for body in [
        "One.\n\n<!-- kept\n\nTwo.",
        "One <!-- kept\n\nTwo.",
        "\\<!-- kept -->",
    ] {
        let out = html(body);
        assert!(out.contains("&lt;!-- kept"), "{body}: {out}");
    }
    // Other raw HTML still shows as text, without the comments in it.
    let out = html("<div>\n<!-- hidden -->\n<b>kept</b>\n</div>\n\nOne <b>two</b>.");
    assert!(out.contains("<pre class=\"raw-html\">&lt;div&gt;"), "{out}");
    assert!(out.contains("&lt;b&gt;kept&lt;/b&gt;"), "{out}");
    assert!(out.contains("One &lt;b&gt;two&lt;/b&gt;."), "{out}");
    assert!(!out.contains("hidden"), "{out}");
    // So does text after a comment on its last line.
    let out = html("<!-- hidden --> kept");
    assert!(out.contains("<pre class=\"raw-html\"> kept"), "{out}");
    assert!(!out.contains("hidden"), "{out}");
}

/// A comment that runs on past its own paragraph, list item, quote or
/// heading is hidden as Chrome and Firefox hide it, and what stands around
/// it closes up (JD-168 AMD01-D-06).
#[test]
fn html_comments_over_several_blocks_are_hidden() {
    for (body, shown) in [
        // The maintainer's example.
        (
            "Mid-sentence <!-- xxxxxx\n\nxxxx\n\nxxxxx --> comments",
            "<p>Mid-sentence  comments</p>\n",
        ),
        ("One <!-- x\n\ny --> two.", "<p>One  two.</p>\n"),
        ("é <!-- é\n\né --> é", "<p>é  é</p>\n"),
        (
            "One\r\n<!-- x\r\n\r\ny -->\r\n\r\nTwo",
            "<p>One</p>\n<p>Two</p>\n",
        ),
        // The first `-->` ends it, even in what would be code.
        ("a <!-- x <!-- y\n\nz --> b --> c", "<p>a  b --&gt; c</p>\n"),
        ("a <!-- `x\n\n--> b` c", "<p>a  b` c</p>\n"),
        // Whole blocks go with it.
        (
            "- One <!-- x\n- y\n\nz --> two\n- three",
            "<ul>\n<li>One  two</li>\n<li>three</li>\n</ul>\n",
        ),
        (
            "> One <!-- x\n\ny --> two",
            "<blockquote>\n<p>One  two</p>\n</blockquote>\n",
        ),
        (
            "> <!-- x\n\ny --> two",
            "<blockquote>\n<p>two</p>\n</blockquote>\n",
        ),
        (
            "One <!-- x\n\n# hidden\n\n```\nhidden\n--> two\n\nthree",
            "<p>One  two</p>\n<p>three</p>\n",
        ),
        // Several in one text, and beside one within a line.
        (
            "a <!-- x --> b\n\nc <!-- y\n\nz --> d <!-- y\n\nz --> e",
            "<p>a  b</p>\n<p>c  d  e</p>\n",
        ),
        // An escaped backslash escapes nothing.
        ("One \\\\<!-- x\n\ny --> two", "<p>One \\ two</p>\n"),
        // `%%` comments keep their own text, a `<!--` in it too.
        (
            "One %%a <!-- b%% two\n\nthree --> four",
            "<p>One  two</p>\n<p>three --&gt; four</p>\n",
        ),
        ("One %%a <!-- x\n\ny --> b%% two", "<p>One  two</p>\n"),
    ] {
        assert_eq!(html(body), shown, "{body}");
    }
    // A heading, and raw HTML, which itself still shows as text.
    let rendered = render("# One <!-- x\n\n# hidden --> two", &Fixed, "");
    let headings: Vec<&str> = rendered.headings.iter().map(|h| h.text.as_str()).collect();
    assert_eq!(headings, ["One  two"]);
    let out = html("<p>\nMid <!-- x\n\ny --> two\n</p>");
    assert!(out.contains("Mid  two"), "{out}");
    assert!(!out.contains("--"), "{out}");
}

/// What starts no comment, or none that ends, is shown as written, and code
/// after a hidden comment is still code (JD-168 AMD01-D-06).
#[test]
fn what_is_no_comment_over_several_blocks_is_shown() {
    for body in [
        "One `<!-- kept`\n\nTwo --> three.",
        "One\n\n```\n<!-- kept\n```\n\nTwo --> three.",
        "One\n\n    <!-- kept\n\nTwo --> three.",
        "One \\<!-- kept\n\nTwo --> three.",
        "One &lt;!-- kept\n\nTwo --> three.",
        // `--!>` ends none in Markdown.
        "One <!-- kept --!>\n\nTwo.",
    ] {
        let out = html(body);
        assert!(out.contains("&lt;!-- kept"), "{body}: {out}");
        assert!(out.contains("Two"), "{body}: {out}");
    }
    // A fence opened in the comment swallows nothing after it, and one
    // after it still keeps its own comment.
    let out = html(
        "One <!-- x\n\n```\nhidden\n--> two\n\n```\n<!-- kept\n\nkept -->\n```\n\nthree <!-- x\n\nhidden --> four",
    );
    assert!(!out.contains("hidden"), "{out}");
    assert!(out.contains("<p>One  two</p>"), "{out}");
    assert!(
        out.contains("&lt;!-- kept\n\nkept --&gt;\n</code>"),
        "{out}"
    );
    assert!(out.contains("<p>three  four</p>"), "{out}");
}

/// Each such comment has the text read once more, so there is an end to it:
/// what is beyond is shown, and nothing is lost (JD-168 AMD01-D-06).
#[test]
fn a_text_of_nothing_but_long_comments_is_read_within_a_limit() {
    let many = "a <!-- x\n\ny --> b\n\n";
    let body = many.repeat(1024 * 1024 / many.len());
    let out = html(&body);
    assert!(out.starts_with("<p>a  b</p>\n<p>a  b</p>\n"), "the first");
    assert!(out.ends_with("<p>y --&gt; b</p>\n"), "the last");
    // A short text has room for far more than anybody writes.
    let out = html(&many.repeat(300));
    assert_eq!(out, "<p>a  b</p>\n".repeat(300));
}

#[test]
fn the_page_and_the_index_read_the_same_links() {
    // JD-138 AMD01-REQ-03 (JD-140 MED-03): one comment filter, one tag
    // rule and one highlight split for the page and the links table.
    for body in [
        "%%((JD-2))%%",
        "a %%JD-2%% b",
        "%%a *JD-2* b%%",
        "#JD-2",
        "x #JD-2",
        "x ==#JD-2==",
        "JD-2",
        "(JD-2)",
        "a#JD-2",
        "((JD-2))",
        "an %%open JD-2",
        "x ==JD-2== and #tag JD-1",
        "# Title %%draft%% JD-2\n\n`JD-1` [JD-2](https://x.test)",
        "a <!-- ((JD-1)) JD-1 --> JD-2",
        "<!--\nJD-1\n\n((JD-1))\n-->\n\nJD-2",
        "a <!-- ((JD-1))\n\n[[Alpha]] JD-1 --> JD-2",
    ] {
        let rendered = render(body, &Fixed, "");
        let page: Vec<&str> = rendered.links.iter().map(|l| l.target.as_str()).collect();
        let index: Vec<String> = crate::document::links::body_links(body)
            .into_iter()
            .map(|l| l.target)
            .collect();
        assert_eq!(page, index, "{body}");
    }
    let out = html("x #JD-2 and %%JD-1%% ==JD-2==");
    assert!(
        out.contains("<span class=\"chip tag\">#JD-2</span>"),
        "{out}"
    );
    assert!(!out.contains("JD-1"), "{out}");
    assert!(
        out.contains("<mark><a class=\"docid\" href=\"/admin/documents/JD-2\">JD-2</a></mark>"),
        "{out}"
    );
}

#[test]
fn headings_get_prefixed_unique_ids_and_a_contents_list() {
    let rendered = render(
        "# Intro\n## Next steps\n## Next steps\n### Code `x`\n",
        &Fixed,
        "",
    );
    // One level down: the page title is the page's only <h1>.
    assert!(
        rendered.html.contains("<h2 id=\"h-intro\">Intro</h2>"),
        "{}",
        rendered.html
    );
    assert!(rendered.html.contains("<h3 id=\"h-next-steps\">"));
    assert!(rendered.html.contains("<h3 id=\"h-next-steps-2\">"));
    assert!(!rendered.html.contains("<h1"), "{}", rendered.html);
    let deep = render(
        "###### Six
",
        &Fixed,
        "",
    );
    assert!(
        deep.html.contains("<h6 id=\"h-six\">Six</h6>"),
        "{}",
        deep.html
    );
    let ids: Vec<_> = rendered.headings.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(
        ids,
        ["h-intro", "h-next-steps", "h-next-steps-2", "h-code-x"]
    );
    assert_eq!(rendered.headings[3].level, 3);
    assert_eq!(rendered.headings[3].text, "Code x");
}

#[test]
fn raw_html_is_escaped_and_shown() {
    let out =
        html("<div onclick=\"x()\">block</div>\n\ninline <b>bold</b> <script>alert(1)</script>\n");
    assert!(out.contains("&lt;div onclick="), "{out}");
    assert!(out.contains("&lt;b&gt;bold&lt;/b&gt;"), "{out}");
    assert!(out.contains("&lt;script&gt;"), "{out}");
    assert_inert(&out);
}

#[test]
fn only_safe_link_schemes_are_links() {
    let out = html(
        "[web](https://example.net/a?b=1) [mail](mailto:a@example.net) [rel](other.md) [anchor](#top) [bad](javascript:alert(1)) [ftp](ftp://x)",
    );
    assert!(
        out.contains("<a href=\"https://example.net/a?b=1\" rel=\"noopener noreferrer\">web</a>"),
        "{out}"
    );
    assert!(out.contains("href=\"mailto:a@example.net\""), "{out}");
    assert!(out.contains("<a href=\"other.md\">rel</a>"), "{out}");
    assert!(out.contains("<a href=\"#top\">anchor</a>"), "{out}");
    assert!(out.contains("bad"), "{out}");
    assert!(!out.contains("javascript:"), "{out}");
    assert!(!out.contains("ftp://"), "{out}");
}

#[test]
fn images_are_links_and_never_loaded() {
    let out =
        html("![a chart](https://example.net/chart.png) ![tracker](data:image/png;base64,AAAA)");
    assert!(!out.contains("<img"), "{out}");
    assert!(
        out.contains("href=\"https://example.net/chart.png\""),
        "{out}"
    );
    assert!(out.contains("Image: a chart"), "{out}");
    assert!(out.contains("tracker"), "{out}");
    assert!(!out.contains("data:"), "{out}");
}

#[test]
fn code_blocks_are_escaped_with_their_language() {
    let out = html("```rust ignore\nfn x() { \"<b>\" }\n```\n");
    assert!(
        out.contains("<span class=\"code-lang\">rust</span>"),
        "{out}"
    );
    assert!(out.contains("&lt;b&gt;"), "{out}");
    let plain = html("```\nno language\n```\n");
    assert!(!plain.contains("code-lang"), "{plain}");
}

/// JD-141 amendment 01 D-09: a fenced block's language becomes its
/// `<code>`'s class, lower-cased, when it is a plain name; otherwise no
/// class. Only such a block asks for highlighting.
#[test]
fn a_fenced_blocks_language_is_its_code_class() {
    let bash = render("```Bash\necho \"<hi>\"\n```\n", &Fixed, "");
    assert!(
        bash.html.contains(
            "<pre><code class=\"language-bash\">echo &quot;&lt;hi&gt;&quot;\n</code></pre>"
        ),
        "{}",
        bash.html
    );
    assert!(bash.needs_highlight);
    for lang in ["c++", "c#", "objective-c", "x_y.z"] {
        let out = html(&format!("```{lang}\nx\n```\n"));
        assert!(
            out.contains(&format!("<code class=\"language-{lang}\">")),
            "{lang}: {out}"
        );
    }
    for info in ["a<b", "a\"b", "é", "a&b"] {
        let rendered = render(&format!("```{info}\nx\n```\n"), &Fixed, "");
        assert!(
            rendered.html.contains("<pre><code>x\n</code></pre>"),
            "{info}: {}",
            rendered.html
        );
        assert!(
            !rendered.html.contains("language-"),
            "{info}: {}",
            rendered.html
        );
        assert!(!rendered.needs_highlight, "{info}");
    }
    // A space ends the language, as the label shows.
    let spaced = html("```rust ignore\nx\n```\n");
    assert!(
        spaced.contains("<code class=\"language-rust\">"),
        "{spaced}"
    );
    let plain = render("```\nno language\n```\n\n    indented\n", &Fixed, "");
    assert!(!plain.html.contains("class=\"language-"), "{}", plain.html);
    assert!(!plain.needs_highlight);
    for diagram in [
        "```mermaid\nflowchart LR\n  A --> B\n```\n",
        "```plantuml\n@startuml\nA -> B\n@enduml\n```\n",
    ] {
        let rendered = render(diagram, &Fixed, "https://plantuml.example");
        assert!(!rendered.html.contains("language-"), "{}", rendered.html);
        assert!(!rendered.needs_highlight, "{diagram}");
    }
}

#[test]
fn mermaid_blocks_become_diagram_placeholders() {
    let rendered = render("```mermaid\nflowchart LR\n  A --> B\n```\n", &Fixed, "");
    assert!(rendered.needs_pele);
    assert!(
        rendered.html.contains("class=\"diagram mermaid\""),
        "{}",
        rendered.html
    );
    assert!(rendered.html.contains("A --&gt; B"), "{}", rendered.html);
    assert!(!render("plain", &Fixed, "").needs_pele);
}

#[test]
fn drawn_on_the_server_each_block_is_a_cached_image_by_its_key() {
    let cli = plantuml::Diagrams::Cli("/usr/bin/plantuml".into());
    let source = "```plantuml\n@startuml\nBob -> Alice : hello\n@enduml\n```\n\n```puml\nA -> B\n```\n\n```plantuml\n@startuml\nBob -> Alice : hello\n@enduml\n```\n";
    let rendered = render_with(source, &Fixed, &cli);
    let first = plantuml::Diagram::of("@startuml\nBob -> Alice : hello\n@enduml\n");
    let second = plantuml::Diagram::of("A -> B\n");
    assert_eq!(second.source, "@startuml\nA -> B\n@enduml\n", "wrapped");
    assert_eq!(
        rendered.diagrams,
        [first.clone(), second.clone()],
        "each once"
    );
    let images: Vec<&str> = tags(&rendered.html)
        .into_iter()
        .filter(|t| t.starts_with("img "))
        .collect();
    assert_eq!(images.len(), 3, "{}", rendered.html);
    assert!(
        images[0].contains(&format!("src=\"/admin/diagrams/{}.svg\"", first.key)),
        "{}",
        images[0]
    );
    assert!(images[1].contains(&second.key), "{}", images[1]);
    assert!(images[0].contains("alt=\"PlantUML diagram\""));
    assert!(rendered.html.contains("Show source"));
    assert!(rendered.html.contains("Bob -&gt; Alice"));
    // The server and source modes list nothing.
    let none: Vec<plantuml::Diagram> = Vec::new();
    assert_eq!(render(source, &Fixed, "https://p.example").diagrams, none);
    assert_eq!(render(source, &Fixed, "").diagrams, none);
}

#[test]
fn plantuml_blocks_are_images_only_with_a_server() {
    let source = "```plantuml\n@startuml\nBob -> Alice : hello\n@enduml\n```\n";
    let without = render(source, &Fixed, "");
    assert!(!without.html.contains("<img"), "{}", without.html);
    assert!(without.html.contains("PlantUML"), "{}", without.html);
    assert!(without.html.contains("Bob -&gt; Alice"), "{}", without.html);
    let with = render(source, &Fixed, "https://plantuml.example.net/plantuml");
    let img = tags(&with.html)
        .into_iter()
        .find(|t| t.starts_with("img "))
        .unwrap_or_else(|| panic!("no image: {}", with.html));
    assert!(
        img.contains("src=\"https://plantuml.example.net/plantuml/svg/"),
        "{img}"
    );
    assert!(img.contains("alt="), "{img}");
    assert!(
        with.html.contains("Bob -&gt; Alice"),
        "the source stays: {}",
        with.html
    );
    let puml = render("```puml\nA -> B\n```\n", &Fixed, "https://p.example");
    assert!(
        puml.html.contains("src=\"https://p.example/svg/"),
        "{}",
        puml.html
    );
    // A diagram too long for a URL is shown as source.
    let lines = long_diagram();
    let long = format!("```plantuml\n{lines}```\n");
    assert!(
        !render(&long, &Fixed, "https://p.example")
            .html
            .contains("<img")
    );
}

#[test]
fn maths_and_block_ids_are_shown_as_written() {
    let out = html("Euler: $e^{i\\pi} + 1 = 0$ ^block-1\n");
    assert!(out.contains("$e^{i\\pi} + 1 = 0$"), "{out}");
    assert!(out.contains("^block-1"), "{out}");
}

#[test]
fn hostile_fixtures_render_inert() {
    let fixtures = [
        "<script>alert(1)</script>",
        "<img src=x onerror=alert(1)>",
        "<iframe src=\"https://evil.example\"></iframe>",
        "<style>body{display:none}</style>",
        "<svg onload=alert(1)>",
        "[x](javascript:alert(1))",
        "[x](JaVaScRiPt:alert(1))",
        "[x](java\tscript:alert(1))",
        "[x](javascript&#58;alert(1))",
        "[x](&#106;avascript:alert(1))",
        "[x](vbscript:msgbox(1))",
        "[x](data:text/html,<script>alert(1)</script>)",
        "[x](https://ok.example \"title\\\" onmouseover=\\\"alert(1)\")",
        "![x](javascript:alert(1))",
        "<https://ok.example/\"onmouseover=\"alert(1)>",
        "[[Title<script>alert(1)</script>|label <img src=x onerror=1>]]",
        "> [!note] <img src=x onerror=alert(1)>\n> body",
        "> [!\"><script>]\n> body",
        "# <script>alert(1)</script>",
        "```\"><script>alert(1)</script>\ncode\n```",
        "| <script>x</script> | b |\n|---|---|\n| <img src=x onerror=1> | 2 |",
        "```mermaid\n</pre><script>alert(1)</script>\n```",
        "```mermaid\n%%{init: {\"securityLevel\": \"loose\"}}%%\nflowchart LR\nA[\"<img src=x onerror=alert(1)>\"]\n```",
        "==<script>x</script>==",
        "#<script>",
        "Text with <!-- comment --> and <? pi ?>",
        "<!-- a --><script>alert(1)</script>",
        "<div>\n<scr<!-- a -->ipt>alert(1)</scr<!-- a -->ipt>\n</div>",
        "One <!-- a --><script>alert(1)</script> <scr<!-- a -->ipt>",
        "[ref]: javascript:alert(1)\n\n[click][ref]",
        "<a href=\"javascript:alert(1)\">x</a>",
        "[x](<javascript:alert(1)>)",
        "Footnote[^<script>]\n\n[^<script>]: note",
    ];
    for fixture in fixtures {
        let out = render(fixture, &Fixed, "").html;
        assert_inert(&out);
        assert!(
            !out.to_ascii_lowercase().contains("<script"),
            "{fixture}: {out}"
        );
    }
    // With a PlantUML server, the only image is the diagram.
    let out = render(
        "```plantuml\nA -> B\n```\n<img src=x onerror=1>",
        &Fixed,
        "https://p.example",
    )
    .html;
    let images: Vec<_> = tags(&out)
        .into_iter()
        .filter(|t| t.starts_with("img "))
        .collect();
    assert_eq!(images.len(), 1, "{out}");
    assert!(images[0].contains("src=\"https://p.example/svg/"), "{out}");
}

#[test]
fn quick_links_name_a_document_a_revision_or_a_comment() {
    let out = html("See ((JD-2)), ((JD-2r2)) and ((JD-2-1)).");
    assert!(
        out.contains("<a class=\"quicklink\" href=\"/admin/documents/JD-2\">JD-2: Other plan</a>"),
        "{out}"
    );
    assert!(
        out.contains(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-2?version=2\">JD-2 r2: Other plan</a>"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-2/comments#c1\">JD-2-1: comment on Other plan</a>"
        ),
        "{out}"
    );
    // The latest revision itself is a revision too.
    assert!(
        html("((JD-2r5))").contains("href=\"/admin/documents/JD-2?version=5\""),
        "the latest"
    );
    // No ID inside a quick link is linked a second time.
    assert!(!out.contains("docid"), "{out}");
    assert_eq!(out.matches("<a ").count(), 3, "{out}");
}

#[test]
fn a_removed_comment_still_links_and_says_so() {
    let removed = html("((JD-2-2))");
    assert!(
        removed.contains(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-2/comments#c2\">JD-2-2: removed comment on Other plan</a>"
        ),
        "{removed}"
    );
    let restored = html("((JD-2-3))");
    assert!(
        restored.contains(">JD-2-3: comment on Other plan</a>"),
        "{restored}"
    );
}

/// JD-173 AMD01-REQ-12: the label says what the record is.
#[test]
fn quick_links_name_approvals_and_withdrawals() {
    for (written, n, label) in [
        (
            "((JD-6-A1))",
            1,
            "JD-6-A1: approval of Plan with amendments",
        ),
        (
            "((JD-6-A2))",
            2,
            "JD-6-A2: approval of Plan with amendments › amendments/01-x",
        ),
        (
            "((JD-6-A3))",
            3,
            "JD-6-A3: withdrawn approval of Plan with amendments",
        ),
        (
            "((JD-6-A4))",
            4,
            "JD-6-A4: withdrawal of JD-6-A3, Plan with amendments",
        ),
    ] {
        let out = html(&format!("See {written}."));
        let link = format!(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-6/approvals#a{n}\">{label}</a>"
        );
        assert!(out.contains(&link), "{written}: {out}");
        assert_eq!(out.matches("<a ").count(), 1, "{written}: {out}");
    }
    for written in [
        "JD-6-A1",
        "((JD-6-A))",
        "((JD-6-a1))",
        "((JD-6-A1/x))",
        "((JD-6-A1#x))",
    ] {
        let out = html(&format!("See {written} and `((JD-6-A1))`."));
        assert!(out.contains(&format!("See {written} and")), "{out}");
        assert!(!out.contains("<a "), "{written}: {out}");
        assert!(!out.contains("quicklink"), "{written}: {out}");
    }
}

#[test]
fn unresolved_quick_links_stay_as_written_with_the_reason() {
    for (written, reason) in [
        ("((JD-404))", "No document JD-404"),
        ("((JD-7))", "JD-7 is archived"),
        ("((JD-7r1))", "JD-7 is archived"),
        ("((JD-2r6))", "JD-2 has no revision 6"),
        ("((JD-2r0))", "JD-2 has no revision 0"),
        ("((JD-2-4))", "JD-2 has no comment 4"),
        ("((JD-404-1))", "No document JD-404"),
        ("((JD-6-A9))", "JD-6 has no approval A9"),
        ("((JD-6-A0))", "JD-6 has no approval A0"),
        ("((JD-7-A1))", "JD-7 is archived"),
        ("((JD-404-A1))", "No document JD-404"),
    ] {
        let out = html(&format!("A {written} here"));
        assert!(
            out.contains(&format!(
                "<span class=\"quicklink unresolved\" title=\"{reason}\">{written}</span>"
            )),
            "{written}: {out}"
        );
        assert!(!out.contains("<a "), "{written}: {out}");
    }
}

#[test]
fn quick_links_in_code_and_link_text_and_other_cases_stay_text() {
    let out = html("`((JD-2))` and [see ((JD-2))](https://x.test)\n\n```\n((JD-2))\n```\n");
    assert!(!out.contains("quicklink"), "{out}");
    assert!(out.contains("<code>((JD-2))</code>"), "{out}");
    assert!(out.contains(">see ((JD-2))</a>"), "{out}");
    for written in ["((jd-2))", "((JD-2R2))"] {
        let out = html(written);
        assert!(!out.contains("quicklink"), "{written}: {out}");
        assert!(!out.contains("docid"), "{written}: {out}");
        assert!(out.contains(written), "{written}: {out}");
    }
}

#[test]
fn a_quick_links_label_is_escaped() {
    let out = html("((JD-9))");
    assert!(
        out.contains(">JD-9: &lt;b&gt;Bold&lt;/b&gt; &amp; &quot;co&quot;</a>"),
        "{out}"
    );
    assert_inert(&out);
}

#[test]
fn a_sub_file_is_labelled_by_its_current_first_heading_or_its_path() {
    let out = html("((JD-5/items/headed)), ((JD-5/ITEMS/HEADED)) and ((JD-5r2/items/headed))");
    assert!(
        out.contains(
            "href=\"/admin/documents/JD-5?file=items%2Fheaded\">JD-5 › Item &lt;b&gt; &amp; co</a>, "
        ),
        "{out}"
    );
    // Another case finds the same file and its heading.
    assert_eq!(
        out.matches(">JD-5 › Item &lt;b&gt; &amp; co</a>").count(),
        2,
        "{out}"
    );
    // At a revision, the heading the file has now.
    assert!(
        out.contains("version=2\">JD-5 r2 › Item &lt;b&gt; &amp; co</a>"),
        "{out}"
    );
    // No heading, or no live file with that path now: the path.
    let plain = html("((JD-5/items/one)) and ((JD-5r2/old/gone))");
    assert!(plain.contains(">JD-5 › items/one</a>"), "{plain}");
    assert!(plain.contains(">JD-5 r2 › old/gone</a>"), "{plain}");
}

#[test]
fn sub_file_quick_links_link_the_file_at_the_latest_revision_or_one() {
    let out = html("((JD-5/items/one)) and ((JD-5r2/items/one.md))");
    assert!(
        out.contains(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-5?file=items%2Fone\">JD-5 › items/one</a>"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-5?file=items%2Fone&amp;version=2\">JD-5 r2 › items/one</a>"
        ),
        "{out}"
    );
    let spaced = html("((JD-5/notes/x (draft))) after");
    assert!(
        spaced.contains(
            "href=\"/admin/documents/JD-5?file=notes%2Fx+%28draft%29\">JD-5 › notes/x (draft)</a> after"
        ),
        "{spaced}"
    );
    // Without the exact path, the same path in another case.
    let case = html("((JD-5/ITEMS/One))");
    assert!(
        case.contains("href=\"/admin/documents/JD-5?file=items%2Fone\">JD-5 › items/one</a>"),
        "{case}"
    );
    // The main file's own stem links the document.
    let main = html("((JD-5/Backlog)) and ((JD-5r2/backlog.md))");
    assert!(
        main.contains("href=\"/admin/documents/JD-5\">JD-5: Backlog</a>"),
        "{main}"
    );
    assert!(
        main.contains("href=\"/admin/documents/JD-5?version=2\">JD-5 r2: Backlog</a>"),
        "{main}"
    );
}

#[test]
fn unresolved_sub_file_quick_links_give_the_reason() {
    for (written, reason) in [
        ("((JD-5/items/two))", "JD-5 has no file items/two"),
        ("((JD-5/old/gone))", "old/gone of JD-5 is archived"),
        (
            "((JD-5r2/notes/x (draft)))",
            "JD-5 had no file notes/x (draft) at revision 2",
        ),
        ("((JD-5r9/items/one))", "JD-5 has no revision 9"),
        ("((JD-404/items/one))", "No document JD-404"),
    ] {
        let out = html(written);
        assert!(
            out.contains(&format!(
                "<span class=\"quicklink unresolved\" title=\"{reason}\">{written}</span>"
            )),
            "{written}: {out}"
        );
    }
}

#[test]
fn a_sub_file_quick_link_that_can_never_be_one_stays_text() {
    for written in [
        "((JD-5/items/one#))",
        "((JD-2-1#Scope))",
        "((JD-5/~comments/1))",
        "((JD-5/../x))",
        "((JD-5/a|b))",
        "((JD-2-1/items/one))",
    ] {
        let out = html(&format!("A {written} here"));
        assert!(!out.contains("quicklink"), "{written}: {out}");
        assert!(!out.contains("docid"), "{written}: {out}");
        assert!(!out.contains("<a "), "{written}: {out}");
    }
    // Formatting splits the text run: the path stays text, its ID
    // included (JD-138 AMD01-REQ-06), and no link is recorded.
    for written in [
        "((JD-5/notes/_x_))",
        "((JD-5r2/notes/_x_))",
        "((JD-5/notes/`x`))",
        "((JD-5/notes/ and JD-2 later",
    ] {
        let rendered = render(written, &Fixed, "");
        assert!(
            !rendered.html.contains("quicklink"),
            "{written}: {}",
            rendered.html
        );
        assert!(
            !rendered.html.contains("docid"),
            "{written}: {}",
            rendered.html
        );
        assert!(rendered.links.is_empty(), "{written}");
        assert!(
            crate::document::links::body_links(written).is_empty(),
            "{written}"
        );
    }
    // Without `((`, `JD-5/x` is still a bare ID.
    let out = html("JD-5/x");
    assert!(
        out.contains("<a class=\"docid\" href=\"/admin/documents/JD-5\">JD-5</a>/x"),
        "{out}"
    );
}

#[test]
fn a_quick_link_opens_a_heading_and_shows_it_as_it_is_now() {
    // JD-164 D-18.
    for (written, link) in [
        (
            "((JD-5#in SCOPE))",
            "/admin/documents/JD-5#h-in-scope\">JD-5: Backlog › In scope</a>",
        ),
        (
            "((JD-5#in-scope-2))",
            "/admin/documents/JD-5#h-in-scope-2\">JD-5: Backlog › In scope</a>",
        ),
        (
            "((JD-5#step-03))",
            "/admin/documents/JD-5#h-step-03-b-co\">JD-5: Backlog › STEP-03 - &lt;b&gt; &amp; co</a>",
        ),
        (
            "((JD-5#Scope (draft)))",
            "/admin/documents/JD-5#h-scope-draft\">JD-5: Backlog › Scope (draft)</a>",
        ),
        // The main file by its own name, a sub-file, and a short form.
        (
            "((JD-5/backlog#In scope))",
            "/admin/documents/JD-5#h-in-scope\">JD-5: Backlog › In scope</a>",
        ),
        (
            "((JD-5/items/one#In scope))",
            "/admin/documents/JD-5?file=items%2Fone#h-in-scope\">JD-5 › items/one › In scope</a>",
        ),
        (
            "((JD-6/AMD01#AMD01-03))",
            "/admin/documents/JD-6?file=amendments%2F01-x#h-amd01-03-later\">JD-6 › amendments/01-x › AMD01-03 - Later</a>",
        ),
    ] {
        let rendered = render(&format!("See {written}."), &Fixed, "");
        assert!(
            rendered
                .html
                .contains(&format!("See <a class=\"quicklink\" href=\"{link}.")),
            "{written}: {}",
            rendered.html
        );
        // The link map has the document and the file, as without one.
        assert_eq!(rendered.links.len(), 1, "{written}");
        assert_inert(&rendered.html);
    }
}

#[test]
fn a_heading_at_an_older_revision_is_not_looked_up() {
    let counting = Counting::default();
    let out = render(
        "((JD-5r2#STEP-03)), ((JD-5r2#In scope)), ((JD-5r2/Backlog#x-2)) and \
         ((JD-5r2/items/one#<Gone>))",
        &counting,
        "",
    )
    .html;
    for link in [
        "/admin/documents/JD-5?version=2#h-step-03\">JD-5 r2: Backlog › STEP-03</a>",
        "/admin/documents/JD-5?version=2#h-in-scope\">JD-5 r2: Backlog › In scope</a>",
        "/admin/documents/JD-5?version=2#h-x-2\">JD-5 r2: Backlog › x-2</a>",
    ] {
        assert!(
            out.contains(&format!("<a class=\"quicklink\" href=\"{link}")),
            "{link}: {out}"
        );
    }
    assert!(counting.headings.borrow().is_empty());
    assert_inert(&out);
}

#[test]
fn an_unknown_heading_still_opens_the_document_and_says_so() {
    for (written, link) in [
        (
            "((JD-5#Nowhere))",
            "/admin/documents/JD-5\" title=\"JD-5 has no heading Nowhere\">JD-5: Backlog › Nowhere</a>",
        ),
        (
            "((JD-5#STEP))",
            "/admin/documents/JD-5\" title=\"JD-5 has no heading STEP\">JD-5: Backlog › STEP</a>",
        ),
        (
            "((JD-5/items/one#a & \"b\"))",
            "/admin/documents/JD-5?file=items%2Fone\" title=\"items/one of JD-5 has no heading a &amp; &quot;b&quot;\">JD-5 › items/one › a &amp; &quot;b&quot;</a>",
        ),
    ] {
        let rendered = render(written, &Fixed, "");
        assert!(
            rendered
                .html
                .contains(&format!("<a class=\"quicklink no-heading\" href=\"{link}")),
            "{written}: {}",
            rendered.html
        );
        assert_eq!(rendered.links.len(), 1, "{written}");
        assert_inert(&rendered.html);
    }
    // A document or file that names nothing stays as written.
    for (written, reason) in [
        ("((JD-404#Scope))", "No document JD-404"),
        ("((JD-7#Scope))", "JD-7 is archived"),
        ("((JD-5r9#Scope))", "JD-5 has no revision 9"),
        ("((JD-5/items/two#Scope))", "JD-5 has no file items/two"),
    ] {
        let out = html(written);
        assert!(
            out.contains(&format!(
                "<span class=\"quicklink unresolved\" title=\"{reason}\">{written}</span>"
            )),
            "{written}: {out}"
        );
    }
}

#[test]
fn a_quick_link_outside_the_project_set_shows_only_what_was_written() {
    // JD-164 D-21: neither the page nor an address on it has a title, a
    // heading or a file's name that the author did not write.
    for (written, link) in [
        ("((ZZ-1))", "/admin/documents/ZZ-1\">ZZ-1</a>"),
        (
            "((ZZ-1r2))",
            "/admin/documents/ZZ-1?version=2\">ZZ-1 r2</a>",
        ),
        (
            "((ZZ-1-4))",
            "/admin/documents/ZZ-1/comments#c4\">ZZ-1-4</a>",
        ),
        (
            "((ZZ-1-A5))",
            "/admin/documents/ZZ-1/approvals#a5\">ZZ-1-A5</a>",
        ),
        (
            "((ZZ-1/notes/X))",
            "/admin/documents/ZZ-1?file=notes%2Fx\">ZZ-1 › notes/X</a>",
        ),
        (
            "((ZZ-1/AMD01))",
            "/admin/documents/ZZ-1?open=%2FAMD01\">ZZ-1 › AMD01</a>",
        ),
        (
            "((ZZ-1r2/AMD01))",
            "/admin/documents/ZZ-1?open=r2%2FAMD01\">ZZ-1 r2 › AMD01</a>",
        ),
        (
            "((ZZ-1#scope))",
            "/admin/documents/ZZ-1#h-scope\">ZZ-1 › scope</a>",
        ),
        (
            "((ZZ-1#STEP-03))",
            "/admin/documents/ZZ-1?open=%23STEP-03\">ZZ-1 › STEP-03</a>",
        ),
        (
            "((ZZ-1r2#STEP-03))",
            "/admin/documents/ZZ-1?version=2#h-step-03\">ZZ-1 r2 › STEP-03</a>",
        ),
        (
            "((ZZ-1/AMD01#STEP-03))",
            "/admin/documents/ZZ-1?open=%2FAMD01%23STEP-03\">ZZ-1 › AMD01 › STEP-03</a>",
        ),
    ] {
        let rendered = render(written, &Fixed, "");
        let out = &rendered.html;
        assert!(
            out.contains(&format!("<a class=\"quicklink\" href=\"{link}")),
            "{written}: {out}"
        );
        assert!(!out.to_lowercase().contains("secret"), "{written}: {out}");
        assert_eq!(rendered.links.len(), 1, "{written}");
    }
    for (written, reason) in [
        ("((ZZ-1/AMD02))", "AMD02 matches 2 files of ZZ-1"),
        ("((ZZ-1/AMD03))", "ZZ-1 has no file AMD03"),
        ("((ZZ-1r9))", "ZZ-1 has no revision 9"),
    ] {
        let out = html(written);
        assert!(
            out.contains(&format!(
                "<span class=\"quicklink unresolved\" title=\"{reason}\">{written}</span>"
            )),
            "{written}: {out}"
        );
    }
    let out = html("((ZZ-1/AMD01#Gone))");
    assert!(
        out.contains(
            "<a class=\"quicklink no-heading\" href=\"/admin/documents/ZZ-1?open=%2FAMD01%23Gone\" title=\"AMD01 of ZZ-1 has no heading Gone\">ZZ-1 › AMD01 › Gone</a>"
        ),
        "{out}"
    );
}

#[test]
fn a_pages_heading_addresses_are_the_ones_links_use() {
    let body = "# Scope\n\n## Scope\n\n## Scope 2\n\n> [!note] A title\n> ### In a *callout*\n\n\
                Setext `x`\n---\n\n# %%hidden%% Shown\n\n- # In a list\n\n# ?\n";
    let page = render(body, &Fixed, "");
    let headings = Headings::of(body);
    assert_eq!(page.headings.len(), 8);
    for heading in &page.headings {
        assert_eq!(headings.find(&heading.id), Some(heading));
        assert_eq!(
            page.html
                .matches(&format!(" id=\"{}\">", heading.id))
                .count(),
            1,
            "{}: {}",
            heading.id,
            page.html
        );
    }
}

#[test]
fn a_short_form_names_a_file_after_an_exact_path_and_before_another_case() {
    let out = html("((JD-6/AMD01)) and ((JD-6/AMD03))");
    assert!(
        out.contains(
            "<a class=\"quicklink\" href=\"/admin/documents/JD-6?file=amendments%2F01-x\">JD-6 › amendments/01-x</a>"
        ),
        "{out}"
    );
    // A file named exactly AMD03 wins over amendments/03-c.
    assert!(
        out.contains("href=\"/admin/documents/JD-6?file=AMD03\">JD-6 › AMD03</a>"),
        "{out}"
    );
    for (written, reason) in [
        (
            "((JD-6/AMD02))",
            "AMD02 matches 2 files of JD-6: amendments/02-a, amendments/02-b",
        ),
        ("((JD-6r2/AMD01))", "JD-6 had no file AMD01 at revision 2"),
        ("((JD-6/amd01))", "JD-6 has no file amd01"),
        ("((JD-6/AMD09))", "JD-6 has no file AMD09"),
        ("((JD-6/AMD1))", "JD-6 has no file AMD1"),
    ] {
        let out = html(written);
        assert!(
            out.contains(&format!(
                "<span class=\"quicklink unresolved\" title=\"{reason}\">{written}</span>"
            )),
            "{written}: {out}"
        );
    }
    // A short form at a revision, of a file that existed then.
    let then = html("((JD-6r2/amd03))");
    assert!(
        then.contains(
            "href=\"/admin/documents/JD-6?file=AMD03&amp;version=2\">JD-6 r2 › AMD03</a>"
        ),
        "{then}"
    );
}

#[test]
fn each_documents_files_are_read_once_per_render() {
    let counting = Counting::default();
    let rendered = render(
        "((JD-5/items/one)), ((JD-5/ITEMS/ONE)), ((JD-5/items/two)), \
         ((JD-5r2/items/one)) and ((JD-5r2/notes/x (draft)))",
        &counting,
        "",
    );
    assert_eq!(rendered.html.matches("class=\"quicklink\"").count(), 3);
    assert_eq!(
        *counting.reads.borrow(),
        [("JD-5".to_owned(), None), ("JD-5".to_owned(), Some(2))]
    );
    // Exact and other-case paths, and a missing path with `/`, need no
    // key list (JD-138 AMD01-REQ-02).
    assert!(counting.key_lists.borrow().is_empty());
}

#[test]
fn a_projects_key_list_is_read_once_per_render_and_only_for_short_forms() {
    // JD-138 AMD01-REQ-02 (JD-140 MED-02).
    let counting = Counting::default();
    let rendered = render(
        "((JD-6/AMD01)), ((JD-6/amendments/03-c)), ((JD-6/AMD02)), ((JD-6r2/AMD03)), \
         ((JD-1/AMD01)), ((JD-5/items/one)), ((NT-14/AMD01)) and ((NT-14/S-1))",
        &counting,
        "",
    );
    assert!(
        rendered.html.contains("JD-6 › amendments/01-x</a>"),
        "{}",
        rendered.html
    );
    // An exact path first: `AMD03` is a file of JD-6 at revision 2.
    assert!(
        rendered.html.contains("JD-6 r2 › AMD03</a>"),
        "{}",
        rendered.html
    );
    // One load per project, by the first document that needed it.
    assert_eq!(*counting.key_lists.borrow(), ["JD-6", "NT-14"]);
}

#[test]
fn quick_links_are_listed_for_the_link_map_as_mentions() {
    let rendered = render(
        "((JD-2)), ((JD-1r1)), ((JD-2-1)), ((JD-5/ITEMS/ONE)), ((JD-404)) and `((NT-14))`",
        &Fixed,
        "",
    );
    // A sub-file's link names the file it resolved to (JD-138 D-15).
    let links: Vec<(&str, bool, Option<&str>)> = rendered
        .links
        .iter()
        .map(|l| (l.target.as_str(), l.wiki, l.file.as_deref()))
        .collect();
    assert_eq!(
        links,
        [
            ("JD-2", false, None),
            ("JD-1", false, None),
            ("JD-2", false, None),
            ("JD-5", false, Some("items/one"))
        ]
    );
}

#[test]
fn resolved_links_are_listed_for_the_link_map() {
    let rendered = render(
        "See [[Other plan]], [[Other plan#Scope]], [[Missing]], [[One]] and \
         JD-1, then NT-14 and XX-9, `JD-2` in code, and [JD-1](https://x.test).\n\n\
         ```\nJD-2\n```\n",
        &Fixed,
        "",
    );
    let links: Vec<(&str, bool)> = rendered
        .links
        .iter()
        .map(|l| (l.target.as_str(), l.wiki))
        .collect();
    assert_eq!(
        links,
        [
            ("JD-2", true),
            ("JD-2", true),
            ("JD-5", true),
            ("JD-1", false),
            ("NT-14", false),
        ]
    );
}

/// JD-141 amendment 01 D-08: every example in the editor's Markdown help
/// renders as the help says it does.
#[test]
fn every_markdown_help_example_renders_as_it_says() {
    let mut wrong = Vec::new();
    for example in crate::web::markdown_help::EXAMPLES {
        let got = render(example.typed, &Fixed, "https://plantuml.example").html;
        let missing: Vec<&str> = example
            .shows
            .iter()
            .copied()
            .filter(|piece| !got.contains(piece))
            .collect();
        let leaked = !example.hides.is_empty() && got.contains(example.hides);
        if !missing.is_empty() || leaked {
            wrong.push(format!(
                "{}: missing {missing:?}{}\n{got}",
                example.what,
                if leaked { ", hidden text shown" } else { "" }
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n---\n"));
}

/// `body` on the page where its questions are answered, each control as
/// `[ID]`, with the question's address on it when it has one.
fn asking(body: &str) -> String {
    let diagrams = plantuml::Diagrams::default();
    let control = |id: &str, anchor: Option<&str>| {
        Some(match anchor {
            Some(anchor) => format!("<b id=\"{anchor}\">[{id}]</b>"),
            None => format!("<b>[{id}]</b>"),
        })
    };
    render_asking(body, &Fixed, &diagrams, &control).html
}

#[test]
fn a_control_stands_where_its_question_ends() {
    for (body, html) in [
        (
            "Which? <!-- ua:D-1 yesno -->",
            "<p>Which? <b id=\"q-D-1\">[D-1]</b></p>\n",
        ),
        (
            "- One? <!-- ua:D-1 --> Two? <!-- ua:D-2 -->\n- Three",
            "<ul>\n<li>One? <b id=\"q-D-1\">[D-1]</b> Two? <b id=\"q-D-2\">[D-2]</b></li>\n<li>Three</li>\n</ul>\n",
        ),
        // A marker alone in its paragraph leaves only the address.
        (
            "<!-- ua:D-1 -->\n\nLong.\n\nMore? <!-- /ua:D-1 -->",
            "<span class=\"ua-at\" id=\"q-D-1\"></span>\n<p>Long.</p>\n<p>More? <b>[D-1]</b></p>\n",
        ),
        // Not in a comment that is none, nor in code.
        (
            "A <!-- note --> `<!-- ua:D-1 -->` b",
            "<p>A  <code>&lt;!-- ua:D-1 --&gt;</code> b</p>\n",
        ),
    ] {
        assert_eq!(asking(body), html, "{body}");
    }
    let heading = asking("## Keep it? <!-- ua:D-1 yesno -->\n\nText.");
    assert!(heading.contains("id=\"h-keep-it\""), "{heading}");
    assert!(heading.contains("Keep it? <b id=\"q-D-1\">"), "{heading}");
    let callout = asking("> [!question] Keep it? <!-- ua:D-1 yesno -->\n> Text.");
    assert!(callout.contains("[D-1]</b>"), "{callout}");
}

#[test]
fn a_question_beside_the_page_repeats_no_id() {
    let diagrams = plantuml::Diagrams::default();
    let html = render_question(
        "## Keep it?\n\nSee [^1].\n\n[^1]: A **note**.",
        &Fixed,
        &diagrams,
    )
    .html;
    assert!(!html.contains("id="), "{html}");
    assert!(html.contains("<strong>note</strong>"), "{html}");
}

#[test]
fn the_words_of_a_question_stand_on_one_line() {
    assert_eq!(
        plain("Which **one** of `a` and\n[b](https://example.org)?\n\n- x\n- y"),
        "Which one of a and b? x y"
    );
}
