//! A document's links for the link map (JD-122 REQ-02): the front matter
//! links from every file of the document, the front matter links to it
//! from other documents, the text links of the file on screen, and the
//! links to it in other documents' text and comments (JD-138 D-04), as
//! edges; then the graph of the documents they name, one node each. The
//! graph is data only: `web::link_map` draws it. Shaped so that an index
//! of links for agents (JD-30) can reuse it.

use std::collections::HashMap;
use std::sync::Arc;

use super::documents::{live_row, parse_id};
use super::{Error, FileMatch, LinkFiles, Store};
use crate::db;
use crate::document::is_project_key;
use crate::document::keys::KeyList;

/// How one document names another.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LinkKind {
    /// A front matter value that is exactly the other document's ID.
    Field(String),
    /// A wiki link (`[[Title]]`) in the text.
    Wiki,
    /// A bare document ID in the text.
    Mention,
}

impl LinkKind {
    /// The arrow style this kind of link gives: succession for the keys of
    /// [`succession`], then front matter, then text.
    #[must_use]
    pub fn style(&self) -> Style {
        match self {
            Self::Field(key) if succession(key).is_some() => Style::Succession,
            Self::Field(_) => Style::Field,
            Self::Wiki | Self::Mention => Style::Text,
        }
    }
}

/// Which way an edge points from the document shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// The document shown names the other.
    Outgoing,
    /// The other document names the document shown.
    Incoming,
}

/// A link the renderer resolved in the text of the file on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextLink {
    /// The document it names.
    pub target: String,
    /// A wiki link (`true`) or a bare ID or quick link (`false`).
    pub wiki: bool,
    /// The file of `target` a quick link names (JD-138 D-15).
    pub file: Option<String>,
}

/// One link between the document shown and another live document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    /// The document that holds the link.
    pub source: String,
    /// The file of `source` that holds it, `None` for the main file.
    pub source_file: Option<String>,
    /// The comment of `source` that holds it, by number (JD-138 D-04).
    pub source_comment: Option<u64>,
    /// The document it names.
    pub target: String,
    /// The file of `target` it names, a sub-file quick link's (D-15).
    pub target_file: Option<String>,
    /// How it names it.
    pub kind: LinkKind,
    /// Which way it points from the document shown.
    pub direction: Direction,
}

impl Edge {
    /// The document at the other end from the document shown.
    #[must_use]
    pub fn other(&self) -> &str {
        match self.direction {
            Direction::Outgoing => &self.target,
            Direction::Incoming => &self.source,
        }
    }
}

/// Which of the two documents a succession key makes the older one
/// (JD-122 D-15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Succession {
    /// The document holding the key is the predecessor (`superseded_by`).
    HolderIsOlder,
    /// The document named is the predecessor (`previous_plan`,
    /// `previous_review`).
    TargetIsOlder,
}

/// The built-in succession keys (JD-122 D-15); other keys are plain front
/// matter links.
#[must_use]
pub fn succession(key: &str) -> Option<Succession> {
    match key {
        "superseded_by" => Some(Succession::HolderIsOlder),
        "previous_plan" | "previous_review" => Some(Succession::TargetIsOlder),
        _ => None,
    }
}

/// Whether `text` has the shape of a document ID (`KEY-123`): the same
/// test as the properties panel's links.
#[must_use]
pub fn is_document_id(text: &str) -> bool {
    text.split_once('-').is_some_and(|(key, n)| {
        is_project_key(key) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}

impl Store {
    /// The links between the live document `id` and other live documents:
    /// front matter links from every live file of `id`, front matter links
    /// to it from other documents' live files, and `text`, the links the
    /// renderer resolved in `file` (`None` for the main file). A value
    /// counts only when it is exactly a live document's ID; the document's
    /// own rows (its `id`, a sub-file's `document`) and links to itself
    /// never count. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`], an invalid ID, and
    /// database errors.
    pub fn document_links(
        &self,
        id: &str,
        file: Option<&str>,
        text: &[TextLink],
    ) -> Result<Vec<Edge>, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        let id = row.id;
        let mut live: HashMap<String, bool> = HashMap::new();
        let mut is_live = |other: &str| -> Result<bool, Error> {
            if let Some(known) = live.get(other) {
                return Ok(*known);
            }
            let found =
                db::get_document(&self.conn, other)?.is_some_and(|row| row.archived_at.is_none());
            live.insert(other.to_owned(), found);
            Ok(found)
        };
        let mut edges = Vec::new();
        for field in db::outgoing_fields(&self.conn, &id)? {
            if field.value != id && is_document_id(&field.value) && is_live(&field.value)? {
                edges.push(Edge {
                    source: id.clone(),
                    source_file: field.file,
                    source_comment: None,
                    target: field.value,
                    target_file: None,
                    kind: LinkKind::Field(field.key),
                    direction: Direction::Outgoing,
                });
            }
        }
        self.incoming_fields(&id, &mut edges)?;
        for link in text {
            if link.target != id && is_document_id(&link.target) && is_live(&link.target)? {
                edges.push(Edge {
                    source: id.clone(),
                    source_file: file.map(str::to_owned),
                    source_comment: None,
                    target: link.target.clone(),
                    target_file: link.file.clone(),
                    kind: if link.wiki {
                        LinkKind::Wiki
                    } else {
                        LinkKind::Mention
                    },
                    direction: Direction::Outgoing,
                });
            }
        }
        self.incoming_text(&id, &mut edges)?;
        Ok(edges)
    }

    /// The links to `id` in the front matter of other live documents' live
    /// files.
    pub(super) fn incoming_fields(&self, id: &str, edges: &mut Vec<Edge>) -> Result<(), Error> {
        for field in db::incoming_fields(&self.conn, id)? {
            edges.push(Edge {
                source: field.document_id,
                source_file: field.file,
                source_comment: None,
                target: id.to_owned(),
                target_file: None,
                kind: LinkKind::Field(field.key),
                direction: Direction::Incoming,
            });
        }
        Ok(())
    }

    /// The links to `id` in other live documents' text that write the ID
    /// itself, and any file as written: all a search may use of a document
    /// that does not exist or that the caller may not see (JD-164 D-14).
    pub(super) fn incoming_as_written(&self, id: &str, edges: &mut Vec<Edge>) -> Result<(), Error> {
        for row in db::incoming_text_links(&self.conn, id)? {
            if row.kind != "wiki" {
                edges.push(Edge {
                    source: row.document_id,
                    source_file: row.file,
                    source_comment: row.comment,
                    target: id.to_owned(),
                    target_file: row.target_file,
                    kind: LinkKind::Mention,
                    direction: Direction::Incoming,
                });
            }
        }
        Ok(())
    }

    /// The links to `id` in the text of other live documents' live files
    /// and live comments (JD-138 D-04): one query of the links table; one
    /// title lookup per wiki page name and project, kept when it resolves
    /// to `id` from the source's project as the renderer resolves it; and,
    /// when a quick link names a file, one read of `id`'s files (from the
    /// database), against which each is resolved as it stands now, or kept
    /// as written (D-15). The key list, for a short form, is loaded at most
    /// once, and only when a short form is needed; an error loading it is
    /// logged and the short forms skipped (AMD01-REQ-02).
    pub(super) fn incoming_text(&self, id: &str, edges: &mut Vec<Edge>) -> Result<(), Error> {
        let rows = db::incoming_text_links(&self.conn, id)?;
        let mut resolves: HashMap<(String, String), bool> = HashMap::new();
        let mut files: Option<LinkFiles> = None;
        let mut key_list: Option<Option<Arc<KeyList>>> = None;
        for row in rows {
            let kind = if row.kind == "wiki" {
                let key = (row.project.clone(), row.target.to_lowercase());
                let here = if let Some(known) = resolves.get(&key) {
                    *known
                } else {
                    let found = self.find_by_title(&row.project, &row.target)?;
                    let here = found.as_deref() == Some(id);
                    resolves.insert(key, here);
                    here
                };
                if !here {
                    continue;
                }
                LinkKind::Wiki
            } else {
                LinkKind::Mention
            };
            let target_file = match row.target_file {
                None => None,
                Some(written) => {
                    if files.is_none() {
                        files = Some(self.link_files(id, None)?);
                    }
                    match &files {
                        // The main file's own name is the document.
                        Some(f) if written.eq_ignore_ascii_case(&f.main) => None,
                        Some(f) => match f.find(&written, || {
                            key_list
                                .get_or_insert_with(|| self.short_form_list(id))
                                .clone()
                        }) {
                            FileMatch::Found(file) => Some(file.to_owned()),
                            FileMatch::Ambiguous(_) | FileMatch::Missing => Some(written),
                        },
                        None => Some(written),
                    }
                }
            };
            edges.push(Edge {
                source: row.document_id,
                source_file: row.file,
                source_comment: row.comment,
                target: id.to_owned(),
                target_file,
                kind,
                direction: Direction::Incoming,
            });
        }
        Ok(())
    }

    /// [`Store::link_key_list`], or `None` with a warning when it cannot be
    /// read: a short form then stays unresolved, and every other path still
    /// resolves (AMD01-REQ-02).
    pub(crate) fn short_form_list(&self, id: &str) -> Option<Arc<KeyList>> {
        match self.link_key_list(id) {
            Ok(list) => Some(list),
            Err(error) => {
                tracing::warn!(
                    document = id,
                    %error,
                    "the key list for quick link short forms could not be read"
                );
                None
            }
        }
    }

    /// The non-empty `attention` text of the live document `id`'s main
    /// file, for the link map's card. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn attention_text(&self, id: &str) -> Result<Option<String>, Error> {
        Ok(db::main_field(&self.conn, id, "attention")?.filter(|text| !text.trim().is_empty()))
    }
}

/// An arrow's style, weakest first: a node takes its strongest link's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Style {
    /// Only mentioned in the text: dashed.
    Text,
    /// A front matter link: plain.
    Field,
    /// A predecessor or successor (D-15): bold, from old to new.
    Succession,
}

/// Where a node sits beside the document shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// On the left: it links to the document shown, or is its predecessor.
    Incoming,
    /// On the right: the document shown links to it, it is linked both
    /// ways, or it is the successor.
    Outgoing,
}

/// Which way a node's arrow points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arrow {
    /// From the node to the document shown.
    ToShown,
    /// From the document shown to the node.
    FromShown,
    /// Both ways: a two-headed arrow.
    Both,
}

/// One way a node is linked, for the card's words.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Way {
    /// How.
    pub kind: LinkKind,
    /// Which way.
    pub direction: Direction,
    /// The file that holds the link, `None` for a main file.
    pub file: Option<String>,
    /// The comment that holds the link, by number.
    pub comment: Option<u64>,
    /// The file of the document it names.
    pub target_file: Option<String>,
}

/// One linked document in the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Its ID.
    pub id: String,
    /// Where it sits.
    pub side: Side,
    /// Which way its arrow points.
    pub arrow: Arrow,
    /// Its arrow's style: its strongest link's.
    pub style: Style,
    /// Every way it is linked, in the order found, each once.
    pub ways: Vec<Way>,
}

/// The graph of the documents linked to one document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkGraph {
    /// The linked documents, one node each: the left side, then the right,
    /// each in ID order.
    pub nodes: Vec<Node>,
}

impl LinkGraph {
    /// The graph of `edges`, all of them between the same document shown
    /// and others: one node per other document, with every way it is
    /// linked. A succession link (D-15) places the predecessor on the left
    /// and the successor on the right, with the arrow from old to new;
    /// otherwise a document linked both ways sits on the right with a
    /// two-headed arrow.
    #[must_use]
    pub fn build(edges: &[Edge]) -> Self {
        let mut order: Vec<&str> = Vec::new();
        let mut by_id: HashMap<&str, Vec<&Edge>> = HashMap::new();
        for edge in edges {
            let other = edge.other();
            by_id
                .entry(other)
                .or_insert_with(|| {
                    order.push(other);
                    Vec::new()
                })
                .push(edge);
        }
        let mut nodes: Vec<Node> = order
            .into_iter()
            .map(|id| node(id, by_id.get(id).map_or(&[][..], Vec::as_slice)))
            .collect();
        nodes.sort_by(|a, b| (a.side, id_order(&a.id)).cmp(&(b.side, id_order(&b.id))));
        Self { nodes }
    }

    /// The nodes on `side`, in order.
    pub fn side(&self, side: Side) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(move |n| n.side == side)
    }
}

/// A document ID's sort key: its project key, then its number.
fn id_order(id: &str) -> (&str, u64) {
    id.split_once('-')
        .map_or((id, 0), |(key, n)| (key, n.parse().unwrap_or_default()))
}

fn node(id: &str, edges: &[&Edge]) -> Node {
    let mut ways: Vec<Way> = Vec::new();
    for edge in edges {
        let way = Way {
            kind: edge.kind.clone(),
            direction: edge.direction,
            file: edge.source_file.clone(),
            comment: edge.source_comment,
            target_file: edge.target_file.clone(),
        };
        if !ways.contains(&way) {
            ways.push(way);
        }
    }
    let style = edges
        .iter()
        .map(|e| e.kind.style())
        .max()
        .unwrap_or(Style::Text);
    let succeeded = edges.iter().find_map(|edge| match &edge.kind {
        LinkKind::Field(key) => succession(key).map(|s| (edge, s)),
        LinkKind::Wiki | LinkKind::Mention => None,
    });
    let (side, arrow) = if let Some((edge, rule)) = succeeded {
        let older = match rule {
            Succession::HolderIsOlder => &edge.source,
            Succession::TargetIsOlder => &edge.target,
        };
        if older == id {
            (Side::Incoming, Arrow::ToShown)
        } else {
            (Side::Outgoing, Arrow::FromShown)
        }
    } else {
        let incoming = edges.iter().any(|e| e.direction == Direction::Incoming);
        let outgoing = edges.iter().any(|e| e.direction == Direction::Outgoing);
        match (incoming, outgoing) {
            (true, true) => (Side::Outgoing, Arrow::Both),
            (true, false) => (Side::Incoming, Arrow::ToShown),
            _ => (Side::Outgoing, Arrow::FromShown),
        }
    };
    Node {
        id: id.to_owned(),
        side,
        arrow,
        style,
        ways,
    }
}
