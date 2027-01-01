//! The link map on the document page (JD-121, JD-122): which linked
//! documents a viewer may see, and how much of each; the groups and caps;
//! and the two drawings the server sends as inline SVG, wide (left, this
//! document, right) and narrow (top to bottom, for 390 px), with a media
//! query choosing one. The geometry is computed here and the markup is in
//! `templates/link_map.html`, so askama escapes every text.

use std::collections::HashMap;

use super::pages::view::SessionView;
use super::reasons::{self, Reasons};
use crate::store::{
    self, Arrow, Direction, DocumentInfo, LinkGraph, LinkKind, Node, Side, Store, Style, TextLink,
    Way, succession,
};

/// Most nodes of one type on one side before "+N more" (JD-122 D-09).
pub(crate) const GROUP_CAP: usize = 5;
/// Most documents the map names, drawn or listed in a "+N more" pop-up
/// (D-09, as changed at CHECKPOINT 1: the pop-up lists a group's other
/// documents, so the cap of 30 for a group drawn in full is gone).
pub(crate) const MAP_CAP: usize = 150;
/// The longest title a node shows, in characters, before it is cut.
const TITLE_CHARS: usize = 26;

/// The built-in types, in the order their groups are drawn; any other
/// type comes after them, by name, and documents outside the project set
/// last.
const TYPE_ORDER: [&str; 8] = [
    "plans", "ideas", "issues", "reviews", "specs", "research", "notes", "home",
];

/// How much of a linked document a viewer sees (JD-122 REQ-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Visibility {
    /// In full: a node with its title, type and status, and its card.
    Full(Box<DocumentInfo>),
    /// Its ID only, as a muted node: it is outside the session's active
    /// project set. Its title is never sent.
    IdOnly,
    /// Not shown at all: archived, missing, or in a project the person
    /// cannot see (JD-148 AMD01-REQ-04).
    Hidden,
}

/// The one visibility rule: what `view` sees of the linked document `id`.
///
/// # Errors
///
/// Returns database errors; a missing, archived or malformed document is
/// [`Visibility::Hidden`].
pub(crate) fn visibility(
    store: &Store,
    view: &SessionView,
    id: &str,
) -> Result<Visibility, store::Error> {
    seen_as(store.document_info(id), view)
}

/// [`visibility`] for the result of looking the document up.
fn seen_as(
    found: Result<DocumentInfo, store::Error>,
    view: &SessionView,
) -> Result<Visibility, store::Error> {
    match found {
        // A hidden project's document is not there at all, not even by ID.
        Ok(info) if !view.sees(&info.project) => Ok(Visibility::Hidden),
        Ok(info) if view.covers(&info.project) => Ok(Visibility::Full(Box::new(info))),
        Ok(_) => Ok(Visibility::IdOnly),
        Err(
            store::Error::NotFound(_) | store::Error::Archived(_) | store::Error::Invalid { .. },
        ) => Ok(Visibility::Hidden),
        Err(other) => Err(other),
    }
}

/// One linked document as the map shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapNode {
    /// Its ID.
    pub(crate) id: String,
    /// Its title cut to [`TITLE_CHARS`]; `None` outside the project set.
    pub(crate) title: Option<String>,
    /// Its type; `None` outside the project set.
    pub(crate) doc_type: Option<String>,
    /// Its status; `None` outside the project set.
    pub(crate) status: Option<String>,
    /// Where it sits, its arrow and its arrow's style.
    pub(crate) side: Side,
    pub(crate) arrow: Arrow,
    pub(crate) style: Style,
    /// Its accessible name: ID, title, type, status and how it is linked.
    pub(crate) label: String,
    /// The `id` of its card element.
    pub(crate) card: String,
}

/// A node's detail card, rendered by the server and hidden until asked
/// for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Card {
    /// The element's `id`.
    pub(crate) key: String,
    pub(crate) id: String,
    /// `None` outside the project set: the card then says so.
    pub(crate) title: Option<String>,
    /// Its live comments: 💬 beside its ID when any (JD-138 D-11).
    pub(crate) comments: u64,
    pub(crate) doc_type: Option<String>,
    pub(crate) status: Option<String>,
    /// The last change, as stored (the script shows it relative).
    pub(crate) updated: Option<String>,
    /// The ways it is linked, in words.
    pub(crate) ways: Vec<String>,
    /// Why it needs a person now, if it does.
    pub(crate) attention: Option<Reasons>,
}

/// One group: the nodes of one type on one side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) side: Side,
    /// The type, or `None` for documents outside the project set.
    pub(crate) doc_type: Option<String>,
    /// The nodes drawn.
    pub(crate) nodes: Vec<MapNode>,
    /// How many more there are.
    pub(crate) more: usize,
    /// The ones of them its pop-up lists, in order.
    pub(crate) entries: Vec<Entry>,
    /// The ones it leaves out, once the map names [`MAP_CAP`] documents.
    pub(crate) unlisted: usize,
}

impl Group {
    /// The group's heading in the drawing.
    pub(crate) fn heading(&self) -> &str {
        self.doc_type
            .as_deref()
            .unwrap_or("outside your project set")
    }

    /// The element ID of its "+N more" pop-up: one per side and type, so
    /// the same group has the same pop-up after a live update.
    pub(crate) fn pop_key(&self) -> String {
        format!(
            "lm-pop-{}-{}",
            side_name(self.side),
            self.doc_type.as_deref().unwrap_or("outside")
        )
    }

    /// The name of its "+N more" button and the title of its pop-up.
    pub(crate) fn pop_label(&self) -> String {
        let way = match self.side {
            Side::Incoming => "linking here",
            Side::Outgoing => "linked from here",
        };
        format!("{}: {} more {way}", self.heading(), self.more)
    }
}

/// `in` or `out`, for markup.
fn side_name(side: Side) -> &'static str {
    match side {
        Side::Incoming => "in",
        Side::Outgoing => "out",
    }
}

/// A document a "+N more" pop-up lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) id: String,
    /// Its title, or `None` outside the project set.
    pub(crate) title: Option<String>,
    pub(crate) status: Option<String>,
}

/// A group's "+N more" pop-up: the documents of the group not drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pop {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) entries: Vec<Entry>,
    pub(crate) unlisted: usize,
}

/// The map of one document page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkMap {
    /// How many documents it links with (shown and not).
    pub(crate) count: usize,
    /// The document shown: its ID and type, for the middle node.
    pub(crate) center: Center,
    /// The two drawings.
    pub(crate) wide: Drawing,
    pub(crate) narrow: Drawing,
    /// One card per node drawn.
    pub(crate) cards: Vec<Card>,
    /// One pop-up per group with "+N more".
    pub(crate) pops: Vec<Pop>,
}

impl LinkMap {
    /// Both drawings, wide first.
    pub(crate) fn drawings(&self) -> [&Drawing; 2] {
        [&self.wide, &self.narrow]
    }
}

/// The middle node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Center {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) doc_type: String,
}

/// A linked document and what the viewer sees of it.
type Member<'a> = (&'a Node, &'a Visibility);

/// The map of the document `shown` for `view`: its links (with `text`, the
/// links the renderer resolved in `file`), what the viewer sees of each,
/// grouped, capped and drawn.
///
/// # Errors
///
/// Returns store and database errors.
pub(crate) fn build(
    store: &Store,
    view: &SessionView,
    shown: &DocumentInfo,
    file: Option<&str>,
    text: &[TextLink],
    closed: &[String],
) -> Result<LinkMap, store::Error> {
    let edges = store.document_links(&shown.id, file, text)?;
    let graph = LinkGraph::build(&edges);
    let mut seen: Vec<(&Node, Visibility)> = Vec::new();
    for node in &graph.nodes {
        match visibility(store, view, &node.id)? {
            Visibility::Hidden => {}
            other => seen.push((node, other)),
        }
    }
    let count = seen.len();
    // Each group's members: declared links before text mentions, so
    // mentions are the first to go under "+N more" (D-09); the graph's ID
    // order within each.
    let mut members: Vec<(Side, Option<String>, Vec<Member<'_>>)> = Vec::new();
    for side in [Side::Incoming, Side::Outgoing] {
        let mut by_type: HashMap<Option<String>, Vec<Member<'_>>> = HashMap::new();
        for (node, vis) in seen.iter().filter(|(n, _)| n.side == side) {
            let key = match vis {
                Visibility::Full(info) => Some(info.doc_type.clone()),
                _ => None,
            };
            by_type.entry(key).or_default().push((node, vis));
        }
        let mut keys: Vec<Option<String>> = by_type.keys().cloned().collect();
        keys.sort_by_key(|k| type_rank(k.as_deref()));
        for key in keys {
            let mut group = by_type.remove(&key).unwrap_or_default();
            group.sort_by_key(|(n, _)| std::cmp::Reverse(n.style));
            members.push((side, key, group));
        }
    }
    let sizes: Vec<usize> = members.iter().map(|(_, _, m)| m.len()).collect();
    // Live comment counts for the cards, in one query (JD-138 D-11).
    let shown_ids: Vec<String> = seen
        .iter()
        .filter_map(|(_, vis)| match vis {
            Visibility::Full(info) => Some(info.id.clone()),
            _ => None,
        })
        .collect();
    let comments = store.comment_counts(&shown_ids)?;
    let mut groups: Vec<Group> = Vec::new();
    let mut cards = Vec::new();
    for ((side, doc_type, group), (drawn, listed)) in members.into_iter().zip(allot(&sizes)) {
        let mut nodes = Vec::new();
        for (node, vis) in &group[..drawn] {
            let (map_node, card) = describe(store, node, vis, cards.len(), &comments, closed)?;
            nodes.push(map_node);
            cards.push(card);
        }
        let entries = group[drawn..drawn + listed]
            .iter()
            .map(|(node, vis)| entry(node, vis))
            .collect();
        groups.push(Group {
            side,
            doc_type,
            more: group.len() - drawn,
            unlisted: group.len() - drawn - listed,
            entries,
            nodes,
        });
    }
    let pops = groups
        .iter()
        .filter(|g| g.more > 0)
        .map(|g| Pop {
            key: g.pop_key(),
            label: g.pop_label(),
            entries: g.entries.clone(),
            unlisted: g.unlisted,
        })
        .collect();
    let center = Center {
        id: shown.id.clone(),
        title: cut(&shown.title),
        doc_type: shown.doc_type.clone(),
    };
    Ok(LinkMap {
        count,
        wide: wide(&groups, &center),
        narrow: narrow(&groups, &center),
        center,
        cards,
        pops,
    })
}

/// How many of each group's members, of `sizes`, are drawn and how many
/// listed in its pop-up: up to [`GROUP_CAP`] drawn in every group first,
/// then the rest listed in order while the map names fewer than
/// [`MAP_CAP`].
fn allot(sizes: &[usize]) -> Vec<(usize, usize)> {
    let mut named = 0;
    let drawn: Vec<usize> = sizes
        .iter()
        .map(|size| {
            let n = (*size).min(GROUP_CAP).min(MAP_CAP.saturating_sub(named));
            named += n;
            n
        })
        .collect();
    sizes
        .iter()
        .zip(drawn)
        .map(|(size, drawn)| {
            let listed = (size - drawn).min(MAP_CAP.saturating_sub(named));
            named += listed;
            (drawn, listed)
        })
        .collect()
}

/// The pop-up entry of `node`.
fn entry(node: &Node, vis: &Visibility) -> Entry {
    match vis {
        Visibility::Full(info) => Entry {
            id: info.id.clone(),
            title: Some(info.title.clone()),
            status: Some(info.status.clone()),
        },
        _ => Entry {
            id: node.id.clone(),
            title: None,
            status: None,
        },
    }
}

fn type_rank(doc_type: Option<&str>) -> (usize, String) {
    match doc_type {
        None => (usize::MAX, String::new()),
        Some(t) => (
            TYPE_ORDER
                .iter()
                .position(|known| *known == t)
                .unwrap_or(TYPE_ORDER.len()),
            t.to_owned(),
        ),
    }
}

/// `title` cut to [`TITLE_CHARS`] characters, with an ellipsis.
fn cut(title: &str) -> String {
    if title.chars().count() <= TITLE_CHARS {
        return title.to_owned();
    }
    let mut out: String = title.chars().take(TITLE_CHARS - 1).collect();
    out.push('…');
    out
}

/// The node and the card of `node`, the `n`th drawn.
fn describe(
    store: &Store,
    node: &Node,
    vis: &Visibility,
    n: usize,
    comments: &HashMap<String, u64>,
    closed: &[String],
) -> Result<(MapNode, Card), store::Error> {
    let key = format!("lm-card-{n}");
    // A node outside the set says only how it links and this document's
    // file (JD-138 AMD01-REQ-04): its own files and comments stay out.
    let full = matches!(vis, Visibility::Full(_));
    let mut ways: Vec<String> = Vec::new();
    for way in &node.ways {
        let said = words(way, node, full);
        // Two ways that differ only in what is left out read as one.
        if full || !ways.contains(&said) {
            ways.push(said);
        }
    }
    let how = ways.join("; ");
    let (map_node, card) = match vis {
        Visibility::Full(info) => {
            let label = format!(
                "{} {}, {}, {}. {}",
                info.id, info.title, info.doc_type, info.status, how
            );
            (
                MapNode {
                    id: info.id.clone(),
                    title: Some(cut(&info.title)),
                    doc_type: Some(info.doc_type.clone()),
                    status: Some(info.status.clone()),
                    side: node.side,
                    arrow: node.arrow,
                    style: node.style,
                    label,
                    card: key.clone(),
                },
                Card {
                    key,
                    id: info.id.clone(),
                    title: Some(info.title.clone()),
                    comments: comments.get(&info.id).copied().unwrap_or(0),
                    doc_type: Some(info.doc_type.clone()),
                    status: Some(info.status.clone()),
                    updated: Some(info.updated.clone()),
                    ways,
                    attention: Reasons::of(
                        store.attention_text(&info.id)?,
                        &store.approval_requests(&info.id)?,
                        &reasons::waiting(store, info, closed)?,
                    ),
                },
            )
        }
        _ => (
            MapNode {
                id: node.id.clone(),
                title: None,
                doc_type: None,
                status: None,
                side: node.side,
                arrow: node.arrow,
                style: node.style,
                label: format!("{}, outside your project set. {how}", node.id),
                card: key.clone(),
            },
            Card {
                key,
                id: node.id.clone(),
                title: None,
                comments: 0,
                doc_type: None,
                status: None,
                updated: None,
                ways,
                attention: None,
            },
        ),
    };
    Ok((map_node, card))
}

/// One way a node is linked, in words, for its card and its name: how,
/// the file of the other end a quick link names (JD-138 D-15), and where
/// the link is, a file or a comment (D-04). For a node outside the
/// session's project set (`full` false), only this document's own file:
/// an incoming way keeps the file it names here and drops where it is
/// written; an outgoing way keeps where it is written here and drops the
/// file it names there (AMD01-REQ-04).
fn words(way: &Way, node: &Node, full: bool) -> String {
    let mut what = match (&way.kind, way.direction) {
        (LinkKind::Field(key), _) if succession(key).is_some() => match node.side {
            Side::Incoming => format!("Predecessor ({key})"),
            Side::Outgoing => format!("Successor ({key})"),
        },
        (LinkKind::Field(key), Direction::Outgoing) => format!("This document's {key}"),
        (LinkKind::Field(key), Direction::Incoming) => format!("Names this document in {key}"),
        (LinkKind::Wiki, _) => "Linked in the text".to_owned(),
        (LinkKind::Mention, _) => "Mentioned in the text".to_owned(),
    };
    if let Some(file) = &way.target_file
        && (full || way.direction == Direction::Incoming)
    {
        what.push_str(", links to ");
        what.push_str(file);
    }
    if !full && way.direction == Direction::Incoming {
        return what;
    }
    match (&way.file, way.comment) {
        (_, Some(n)) => format!("{what}, in comment {}-{n}", node.id),
        (Some(file), None) => format!("{what}, in {file}"),
        (None, None) => what,
    }
}

// --- Drawing ------------------------------------------------------------

/// A node's box.
const NODE_W: i32 = 220;
const NODE_H: i32 = 44;
/// The step from one node to the next in a group.
const ROW: i32 = 52;
/// A group heading's height.
const HEADING_H: i32 = 20;
/// The gap after a group.
const GROUP_GAP: i32 = 10;
/// A node's height in the narrow drawing.
const NARROW_H: i32 = 50;
/// A "+N more" node's height.
const MORE_H: i32 = 30;

/// One drawing: its size, its nodes and their arrows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Drawing {
    /// `w` (wide) or `n` (narrow), to keep element IDs apart.
    pub(crate) name: &'static str,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) center: Placed,
    pub(crate) nodes: Vec<Placed>,
    pub(crate) headings: Vec<Heading>,
    pub(crate) mores: Vec<More>,
    pub(crate) edges: Vec<Line>,
}

/// A node placed in a drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    /// The outline for its type.
    pub(crate) shape: String,
    /// A second line some shapes draw (a fold, a bar), or empty.
    pub(crate) detail: String,
    pub(crate) node: MapNode,
}

impl Placed {
    /// The class list of the node's link.
    pub(crate) fn classes(&self) -> String {
        let mut classes = format!(
            "lm-node lm-type-{}",
            self.node.doc_type.as_deref().unwrap_or("outside")
        );
        if self.node.title.is_none() {
            classes.push_str(" lm-muted");
        }
        classes
    }
    /// `in` or `out`: the side the node sits on.
    pub(crate) fn side(&self) -> &'static str {
        side_name(self.node.side)
    }
    pub(crate) fn text_x(&self) -> i32 {
        self.x + 14
    }
    pub(crate) fn id_y(&self) -> i32 {
        self.y + self.h / 2 - 4
    }
    pub(crate) fn title_y(&self) -> i32 {
        self.y + self.h / 2 + 13
    }
    pub(crate) fn mark_x(&self) -> i32 {
        self.x + self.w - 12
    }
    pub(crate) fn mark_y(&self) -> i32 {
        self.y + 12
    }
}

/// A group's heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heading {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) text: String,
}

/// A "+N more" node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct More {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) count: usize,
    /// Its pop-up's ID and name.
    pub(crate) key: String,
    pub(crate) label: String,
}

impl More {
    pub(crate) fn text_y(&self) -> i32 {
        self.y + self.h / 2 + 4
    }
}

/// An arrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) d: String,
    pub(crate) class: &'static str,
    /// Arrowheads at the end, at the start.
    pub(crate) head: bool,
    pub(crate) tail: bool,
}

fn line(d: String, style: Style, arrow: Arrow, toward_end_is_center: bool) -> Line {
    let class = match style {
        Style::Succession => "lm-edge lm-edge-succession",
        Style::Field => "lm-edge lm-edge-field",
        Style::Text => "lm-edge lm-edge-text",
    };
    // `d` runs from the node to the middle when `toward_end_is_center`.
    let (head, tail) = match (arrow, toward_end_is_center) {
        (Arrow::Both, _) => (true, true),
        (Arrow::ToShown, true) | (Arrow::FromShown, false) => (true, false),
        (Arrow::ToShown, false) | (Arrow::FromShown, true) => (false, true),
    };
    Line {
        d,
        class,
        head,
        tail,
    }
}

/// The outline of a node of `doc_type` in the box at `x`, `y`, and the
/// second line some shapes add (JD-122 D-10).
pub(crate) fn shape(doc_type: Option<&str>, x: i32, y: i32, w: i32, h: i32) -> (String, String) {
    let (right, bottom) = (x + w, y + h);
    let mid = y + h / 2;
    match doc_type {
        // A page with a bar down its left side.
        Some("plans") => (
            format!("M{x},{y}H{right}V{bottom}H{x}Z"),
            format!("M{},{y}V{bottom}", x + 6),
        ),
        // A rounded pill.
        Some("ideas") => {
            let round = h / 2;
            (
                format!(
                    "M{},{y}H{}A{round},{round} 0 0 1 {},{bottom}H{}A{round},{round} 0 0 1 {},{y}Z",
                    x + round,
                    right - round,
                    right - round,
                    x + round,
                    x + round
                ),
                String::new(),
            )
        }
        // A hexagon, pointed at both ends.
        Some("issues") => (
            format!(
                "M{},{y}H{}L{right},{mid}L{},{bottom}H{}L{x},{mid}Z",
                x + 12,
                right - 12,
                right - 12,
                x + 12
            ),
            String::new(),
        ),
        // A box with its corners cut.
        Some("reviews") => (
            format!(
                "M{},{y}H{}L{right},{}V{}L{},{bottom}H{}L{x},{}V{}Z",
                x + 9,
                right - 9,
                y + 9,
                bottom - 9,
                right - 9,
                x + 9,
                bottom - 9,
                y + 9
            ),
            String::new(),
        ),
        // A slanted box.
        Some("research") => (
            format!("M{},{y}H{right}L{},{bottom}H{x}Z", x + 10, right - 10),
            String::new(),
        ),
        // A box with a double line.
        Some("specs") => (
            format!("M{x},{y}H{right}V{bottom}H{x}Z"),
            format!(
                "M{},{}H{}V{}H{}Z",
                x + 4,
                y + 4,
                right - 4,
                bottom - 4,
                x + 4
            ),
        ),
        // A page with a folded corner.
        Some("notes") => (
            format!("M{x},{y}H{}L{right},{}V{bottom}H{x}Z", right - 12, y + 12),
            format!("M{},{y}V{}H{right}", right - 12, y + 12),
        ),
        // A tag, pointed to the left.
        Some("home") => (
            format!("M{x},{mid}L{},{y}H{right}V{bottom}H{}Z", x + 12, x + 12),
            String::new(),
        ),
        // Any other type, and a document outside the set: a rounded box.
        _ => {
            let round = 6;
            (
                format!(
                    "M{},{y}H{}Q{right},{y} {right},{}V{}Q{right},{bottom} {},{bottom}H{}Q{x},{bottom} {x},{}V{}Q{x},{y} {},{y}Z",
                    x + round,
                    right - round,
                    y + round,
                    bottom - round,
                    right - round,
                    x + round,
                    bottom - round,
                    y + round,
                    x + round
                ),
                String::new(),
            )
        }
    }
}

fn place(node: &MapNode, x: i32, y: i32, (w, h): (i32, i32)) -> Placed {
    let (shape, detail) = shape(node.doc_type.as_deref(), x, y, w, h);
    Placed {
        x,
        y,
        w,
        h,
        shape,
        detail,
        node: node.clone(),
    }
}

fn center_node(center: &Center, x: i32, y: i32, size: (i32, i32)) -> Placed {
    let node = MapNode {
        id: center.id.clone(),
        title: Some(center.title.clone()),
        doc_type: Some(center.doc_type.clone()),
        status: None,
        side: Side::Incoming,
        arrow: Arrow::Both,
        style: Style::Field,
        label: String::new(),
        card: String::new(),
    };
    place(&node, x, y, size)
}

/// Lays out one column of groups from `top` at `x`; returns where it ends.
fn column(groups: &[&Group], x: i32, (w, h): (i32, i32), top: i32, drawing: &mut Drawing) -> i32 {
    let mut y = top;
    for group in groups {
        drawing.headings.push(Heading {
            x,
            y: y + 14,
            text: group.heading().to_owned(),
        });
        y += HEADING_H;
        for node in &group.nodes {
            drawing.nodes.push(place(node, x, y, (w, h)));
            y += h + ROW - NODE_H;
        }
        if group.more > 0 {
            // As tall as a node in the narrow drawing, a touch target.
            let more_h = if h > NODE_H { h } else { MORE_H };
            drawing.mores.push(More {
                x,
                y,
                w,
                h: more_h,
                count: group.more,
                key: group.pop_key(),
                label: group.pop_label(),
            });
            y += more_h + 8;
        }
        y += GROUP_GAP;
    }
    y
}

/// The wide drawing: the documents that link here on the left, this one
/// in the middle, the ones it links to on the right.
fn wide(groups: &[Group], center: &Center) -> Drawing {
    let (left_x, mid_x, right_x) = (10, 300, 590);
    let mut drawing = Drawing {
        name: "w",
        width: right_x + NODE_W + 10,
        height: 0,
        center: center_node(center, mid_x, 0, (NODE_W, NODE_H)),
        nodes: Vec::new(),
        headings: Vec::new(),
        mores: Vec::new(),
        edges: Vec::new(),
    };
    let left: Vec<&Group> = groups.iter().filter(|g| g.side == Side::Incoming).collect();
    let right: Vec<&Group> = groups.iter().filter(|g| g.side == Side::Outgoing).collect();
    let left_end = column(&left, left_x, (NODE_W, NODE_H), 10, &mut drawing);
    let right_end = column(&right, right_x, (NODE_W, NODE_H), 10, &mut drawing);
    let height = left_end.max(right_end).max(NODE_H + 40);
    let cy = (height - NODE_H) / 2;
    drawing.center = center_node(center, mid_x, cy, (NODE_W, NODE_H));
    drawing.height = height;
    let mid = cy + NODE_H / 2;
    for placed in &drawing.nodes {
        let ny = placed.y + NODE_H / 2;
        let (d, toward_center) = match placed.node.side {
            Side::Incoming => {
                let (x1, x2) = (placed.x + placed.w, mid_x);
                (
                    format!("M{x1},{ny}C{},{ny} {},{mid} {x2},{mid}", x1 + 40, x2 - 40),
                    true,
                )
            }
            Side::Outgoing => {
                let (x1, x2) = (mid_x + NODE_W, placed.x);
                (
                    format!("M{x1},{mid}C{},{mid} {},{ny} {x2},{ny}", x1 + 40, x2 - 40),
                    false,
                )
            }
        };
        drawing
            .edges
            .push(line(d, placed.node.style, placed.node.arrow, toward_center));
    }
    drawing
}

/// The narrow drawing: the documents that link here above, this one, then
/// the ones it links to below, one node per row; each arrow runs in a
/// gutter beside the nodes.
fn narrow(groups: &[Group], center: &Center) -> Drawing {
    // Taller nodes, so they stay at least 44 px high when the drawing is
    // scaled to a 390 px screen.
    let (x, w, h) = (30, 300, NARROW_H);
    let mut drawing = Drawing {
        name: "n",
        width: x + w + 30,
        height: 0,
        center: center_node(center, x, 0, (w, h)),
        nodes: Vec::new(),
        headings: Vec::new(),
        mores: Vec::new(),
        edges: Vec::new(),
    };
    let above: Vec<&Group> = groups.iter().filter(|g| g.side == Side::Incoming).collect();
    let below: Vec<&Group> = groups.iter().filter(|g| g.side == Side::Outgoing).collect();
    let above_end = column(&above, x, (w, h), 10, &mut drawing);
    let cy = above_end;
    drawing.center = center_node(center, x, cy, (w, h));
    let below_end = column(&below, x, (w, h), cy + h + 16, &mut drawing);
    drawing.height = below_end.max(cy + h + 10);
    let mid = cy + h / 2;
    for placed in &drawing.nodes {
        let ny = placed.y + h / 2;
        let (d, toward_center) = match placed.node.side {
            Side::Incoming => (format!("M{x},{ny}H14V{mid}H{x}"), true),
            Side::Outgoing => {
                let r = x + w;
                (format!("M{r},{mid}H{}V{ny}H{r}", r + 16), false)
            }
        };
        drawing
            .edges
            .push(line(d, placed.node.style, placed.node.arrow, toward_center));
    }
    drawing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectSet, ProjectSets};

    fn info(project: &str) -> DocumentInfo {
        DocumentInfo {
            id: "JD-2".into(),
            project: project.into(),
            doc_type: "plans".into(),
            title: "A plan".into(),
            status: "draft".into(),
            revision: 1,
            path: "p.md".into(),
            created: "t".into(),
            created_by: "k".into(),
            updated: "t".into(),
            updated_by: "k".into(),
            client: "c".into(),
            multifile: false,
            files: 0,
        }
    }

    fn working_on(projects: &[&str]) -> SessionView {
        SessionView::from_sets(ProjectSets {
            active: Some("s1".into()),
            sets: vec![ProjectSet {
                id: "s1".into(),
                name: "Work".into(),
                projects: projects.iter().map(|p| (*p).to_owned()).collect(),
            }],
        })
    }

    #[test]
    fn linked_documents_show_in_full_by_id_only_or_not_at_all() {
        let all = SessionView::all();
        let set = working_on(&["joedocs"]);
        assert_eq!(
            seen_as(Ok(info("joedocs")), &all).unwrap(),
            Visibility::Full(Box::new(info("joedocs")))
        );
        assert_eq!(
            seen_as(Ok(info("joedocs")), &set).unwrap(),
            Visibility::Full(Box::new(info("joedocs")))
        );
        assert_eq!(
            seen_as(Ok(info("other")), &all).unwrap(),
            Visibility::Full(Box::new(info("other")))
        );
        assert_eq!(
            seen_as(Ok(info("other")), &set).unwrap(),
            Visibility::IdOnly
        );
        for gone in [
            store::Error::NotFound("JD-9".into()),
            store::Error::Archived("JD-9".into()),
        ] {
            assert_eq!(seen_as(Err(gone), &set).unwrap(), Visibility::Hidden);
        }
        // A project hidden from the person: not shown, in a set or not; a
        // visible one outside the set stays a muted ID (AMD01-REQ-04).
        let visible = |projects: &[&str]| -> std::collections::BTreeSet<String> {
            projects.iter().map(|p| (*p).to_owned()).collect()
        };
        let hiding = SessionView::within(ProjectSets::default(), Some(visible(&["joedocs"])));
        assert_eq!(
            seen_as(Ok(info("hideaway")), &hiding).unwrap(),
            Visibility::Hidden
        );
        let hiding_in_set = SessionView::within(
            ProjectSets {
                active: Some("s1".into()),
                sets: vec![ProjectSet {
                    id: "s1".into(),
                    name: "Work".into(),
                    projects: vec!["joedocs".into()],
                }],
            },
            Some(visible(&["joedocs", "other"])),
        );
        assert_eq!(
            seen_as(Ok(info("hideaway")), &hiding_in_set).unwrap(),
            Visibility::Hidden
        );
        assert_eq!(
            seen_as(Ok(info("other")), &hiding_in_set).unwrap(),
            Visibility::IdOnly
        );
        assert!(
            seen_as(
                Err(store::Error::Io {
                    action: "read",
                    path: "x".into(),
                    source: std::io::Error::other("disk"),
                }),
                &all
            )
            .is_err()
        );
    }

    fn group(side: Side, doc_type: &str, drawn: usize, more: usize) -> Group {
        let nodes = (0..drawn)
            .map(|n| MapNode {
                id: format!("JD-{n}"),
                title: Some(format!("Document {n}")),
                doc_type: Some(doc_type.to_owned()),
                status: Some("draft".into()),
                side,
                arrow: Arrow::FromShown,
                style: Style::Field,
                label: String::new(),
                card: format!("lm-card-{n}"),
            })
            .collect();
        Group {
            side,
            doc_type: Some(doc_type.to_owned()),
            nodes,
            more,
            entries: Vec::new(),
            unlisted: 0,
        }
    }

    fn middle() -> Center {
        Center {
            id: "JD-9".into(),
            title: "This one".into(),
            doc_type: "issues".into(),
        }
    }

    #[test]
    fn the_documents_own_box_is_in_the_middle_of_both_drawings() {
        // JD-122 CHECKPOINT 1: with no links, one side only (one node or
        // several), or both sides, wide and narrow.
        let cases: Vec<(&str, Vec<Group>)> = vec![
            ("no links", vec![]),
            ("one outgoing", vec![group(Side::Outgoing, "plans", 1, 0)]),
            ("one incoming", vec![group(Side::Incoming, "plans", 1, 0)]),
            (
                "outgoing only",
                vec![
                    group(Side::Outgoing, "plans", 5, 3),
                    group(Side::Outgoing, "notes", 2, 0),
                ],
            ),
            (
                "both, uneven",
                vec![
                    group(Side::Incoming, "reviews", 1, 0),
                    group(Side::Outgoing, "plans", 5, 7),
                    group(Side::Outgoing, "issues", 4, 0),
                ],
            ),
        ];
        for (name, groups) in &cases {
            for drawing in [wide(groups, &middle()), narrow(groups, &middle())] {
                let center = &drawing.center;
                assert_eq!(
                    2 * center.x + center.w,
                    drawing.width,
                    "{name}, {}: across",
                    drawing.name
                );
                if drawing.name == "w" {
                    assert!(
                        (2 * center.y + center.h - drawing.height).abs() <= 1,
                        "{name}: down"
                    );
                }
                for placed in &drawing.nodes {
                    assert!(
                        placed.x >= 0 && placed.x + placed.w <= drawing.width,
                        "{name}"
                    );
                }
            }
        }
    }

    #[test]
    fn nodes_are_drawn_first_and_the_rest_listed_up_to_the_map_cap() {
        // Five drawn per group; every hidden one listed in its group's
        // pop-up while the map names fewer than 150 (D-09, as changed at
        // CHECKPOINT 1: no cap of 30 per group).
        assert_eq!(allot(&[3, 8, 40]), vec![(3, 0), (5, 3), (5, 35)]);
        // Drawn nodes come first in every group, then the lists in order.
        let big = allot(&[200, 30]);
        assert_eq!(big, vec![(5, 140), (5, 0)]);
        let named: usize = big.iter().map(|(d, l)| d + l).sum();
        assert_eq!(named, MAP_CAP);
        assert_eq!(allot(&[]), Vec::<(usize, usize)>::new());
    }

    #[test]
    fn a_pop_up_is_named_for_its_group_and_side() {
        let mut incoming = group(Side::Incoming, "plans", 5, 7);
        assert_eq!(incoming.pop_key(), "lm-pop-in-plans");
        assert_eq!(incoming.pop_label(), "plans: 7 more linking here");
        incoming.doc_type = None;
        assert_eq!(incoming.pop_key(), "lm-pop-in-outside");
        assert_eq!(
            incoming.pop_label(),
            "outside your project set: 7 more linking here"
        );
        let outgoing = group(Side::Outgoing, "notes", 5, 1);
        assert_eq!(outgoing.pop_key(), "lm-pop-out-notes");
        assert_eq!(outgoing.pop_label(), "notes: 1 more linked from here");
    }
}
