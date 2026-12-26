//! A document's links and their graph (JD-122 STEP-02, REQ-02).

use super::*;

/// Adds a document to project `joedocs` with `front_matter`, and returns
/// its ID.
fn add(fx: &mut Fixture, title: &str, front_matter: Value) -> String {
    let mut doc = new_doc(title);
    doc.front_matter = fields(front_matter);
    fx.store.create(&actor(), doc).unwrap().id
}

/// Adds a multi-file document whose sub-files hold `files`' front matter.
fn add_multi(fx: &mut Fixture, title: &str, main: Value, files: &[(&str, Value)]) -> String {
    let mut doc = new_doc(title);
    doc.multifile = true;
    doc.front_matter = fields(main);
    let id = fx.store.create(&actor(), doc).unwrap().id;
    for (file, front_matter) in files {
        let request = NewFile {
            document_id: id.clone(),
            file: (*file).into(),
            content: "Body\n".into(),
            front_matter: fields(front_matter.clone()),
            expected_revision: None,
            summary: None,
        };
        fx.store.create_file(&actor(), &request).unwrap();
    }
    id
}

/// `(other document, key or text kind, direction, file)` of each edge.
fn summary(edges: &[Edge]) -> Vec<(String, String, Direction, Option<String>)> {
    edges
        .iter()
        .map(|e| {
            let kind = match &e.kind {
                LinkKind::Field(key) => key.clone(),
                LinkKind::Wiki => "[[wiki]]".to_owned(),
                LinkKind::Mention => "mention".to_owned(),
            };
            (
                e.other().to_owned(),
                kind,
                e.direction,
                e.source_file.clone(),
            )
        })
        .collect()
}

fn out(other: &str, kind: &str, file: Option<&str>) -> (String, String, Direction, Option<String>) {
    (
        other.to_owned(),
        kind.to_owned(),
        Direction::Outgoing,
        file.map(str::to_owned),
    )
}

fn inc(other: &str, kind: &str, file: Option<&str>) -> (String, String, Direction, Option<String>) {
    (
        other.to_owned(),
        kind.to_owned(),
        Direction::Incoming,
        file.map(str::to_owned),
    )
}

#[test]
fn outgoing_links_come_from_the_main_file_and_every_sub_file() {
    let mut fx = fixture();
    let a = add(&mut fx, "Idea A", json!({}));
    let b = add(&mut fx, "Issue B", json!({}));
    let c = add(&mut fx, "Review C", json!({}));
    let plan = add_multi(
        &mut fx,
        "Plan",
        json!({"x_source_ideas": [a.clone()]}),
        &[
            ("builder/log", json!({"x_related": b.clone()})),
            ("notes/review", json!({"x_reviews": [c.clone(), b.clone()]})),
        ],
    );
    let edges = fx.store.document_links(&plan, None, &[]).unwrap();
    assert_eq!(
        summary(&edges),
        [
            out(&a, "x_source_ideas", None),
            out(&b, "x_related", Some("builder/log")),
            out(&c, "x_reviews", Some("notes/review")),
            out(&b, "x_reviews", Some("notes/review")),
        ]
    );
    assert!(edges.iter().all(|e| e.source == plan));
}

#[test]
fn incoming_links_come_from_other_documents_main_files_and_sub_files() {
    let mut fx = fixture();
    let idea = add(&mut fx, "Idea", json!({}));
    let issue = add(&mut fx, "Issue", json!({"x_related": idea.clone()}));
    let plan = add_multi(
        &mut fx,
        "Plan",
        json!({}),
        &[("builder/log", json!({"x_source_ideas": [idea.clone()]}))],
    );
    let edges = fx.store.document_links(&idea, None, &[]).unwrap();
    assert_eq!(
        summary(&edges),
        [
            inc(&issue, "x_related", None),
            inc(&plan, "x_source_ideas", Some("builder/log")),
        ]
    );
    assert!(edges.iter().all(|e| e.target == idea));
}

#[test]
fn the_documents_own_rows_and_values_that_are_not_live_ids_are_not_links() {
    let mut fx = fixture();
    let gone = add(&mut fx, "Archived", json!({}));
    fx.store.archive(&actor(), &gone, "done").unwrap();
    let live = add(&mut fx, "Live", json!({}));
    let plan = add_multi(
        &mut fx,
        "Plan",
        json!({
            "x_cited": format!("{live} r82"),
            "x_path": "joedocs/plans/JD-1.md",
            "x_missing": "JD-999",
            "x_archived": gone.clone(),
            "x_lower": live.to_lowercase(),
            "x_self": "JD-0",
        }),
        &[("items/one", json!({"x_also": "x"}))],
    );
    // The main file's own `id` row and the sub-file's `document` key name
    // the plan itself; with the values above, none is a link.
    let edges = fx.store.document_links(&plan, None, &[]).unwrap();
    assert_eq!(summary(&edges), []);
    // A link to itself in the text is not one either; one to an archived
    // or missing document neither.
    let text = [
        TextLink {
            target: plan.clone(),
            wiki: true,
            file: None,
        },
        TextLink {
            target: gone.clone(),
            wiki: false,
            file: None,
        },
        TextLink {
            target: "JD-999".into(),
            wiki: false,
            file: None,
        },
    ];
    assert_eq!(
        summary(&fx.store.document_links(&plan, None, &text).unwrap()),
        []
    );
    // An archived document's links to a live one are not shown.
    let other = add(&mut fx, "Other", json!({"x_related": live.clone()}));
    fx.store.archive(&actor(), &other, "done").unwrap();
    assert_eq!(
        summary(&fx.store.document_links(&live, None, &[]).unwrap()),
        []
    );
    // An archived or missing document has no links to show.
    assert!(matches!(
        fx.store.document_links(&gone, None, &[]),
        Err(Error::Archived(_))
    ));
    assert!(matches!(
        fx.store.document_links("JD-999", None, &[]),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn text_links_are_outgoing_from_the_file_on_screen() {
    let mut fx = fixture();
    let a = add(&mut fx, "A", json!({}));
    let b = add(&mut fx, "B", json!({}));
    let plan = add_multi(&mut fx, "Plan", json!({}), &[("notes/one", json!({}))]);
    let text = [
        TextLink {
            target: a.clone(),
            wiki: true,
            file: None,
        },
        TextLink {
            target: b.clone(),
            wiki: false,
            file: None,
        },
    ];
    let edges = fx
        .store
        .document_links(&plan, Some("notes/one"), &text)
        .unwrap();
    assert_eq!(
        summary(&edges),
        [
            out(&a, "[[wiki]]", Some("notes/one")),
            out(&b, "mention", Some("notes/one")),
        ]
    );
}

fn edge(source: &str, target: &str, kind: LinkKind, direction: Direction) -> Edge {
    Edge {
        source: source.into(),
        source_file: None,
        source_comment: None,
        target: target.into(),
        target_file: None,
        kind,
        direction,
    }
}

fn field(key: &str) -> LinkKind {
    LinkKind::Field(key.into())
}

/// `(id, side, arrow, style)` of each node.
fn nodes(graph: &LinkGraph) -> Vec<(&str, Side, Arrow, Style)> {
    graph
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.side, n.arrow, n.style))
        .collect()
}

#[test]
fn one_node_per_document_with_its_strongest_style_and_every_way() {
    use Direction::{Incoming, Outgoing};
    let mut logged = edge("JD-1", "JD-2", field("x_related"), Outgoing);
    logged.source_file = Some("builder/log".into());
    let edges = [
        edge("JD-1", "JD-2", LinkKind::Mention, Outgoing),
        edge("JD-1", "JD-2", field("x_related"), Outgoing),
        logged,
        edge("JD-1", "JD-2", LinkKind::Wiki, Outgoing),
        edge("JD-1", "JD-2", LinkKind::Wiki, Outgoing),
        edge("JD-1", "JD-10", LinkKind::Mention, Outgoing),
        edge("JD-3", "JD-1", field("plan"), Incoming),
    ];
    let graph = LinkGraph::build(&edges);
    assert_eq!(
        nodes(&graph),
        [
            ("JD-3", Side::Incoming, Arrow::ToShown, Style::Field),
            ("JD-2", Side::Outgoing, Arrow::FromShown, Style::Field),
            ("JD-10", Side::Outgoing, Arrow::FromShown, Style::Text),
        ]
    );
    let ways: Vec<(LinkKind, Option<&str>)> = graph.nodes[1]
        .ways
        .iter()
        .map(|w| (w.kind.clone(), w.file.as_deref()))
        .collect();
    assert_eq!(
        ways,
        [
            (LinkKind::Mention, None),
            (field("x_related"), None),
            (field("x_related"), Some("builder/log")),
            (LinkKind::Wiki, None),
        ]
    );
    assert_eq!(graph.side(Side::Incoming).count(), 1);
    assert_eq!(graph.side(Side::Outgoing).count(), 2);
}

#[test]
fn a_document_linked_both_ways_is_one_node_on_the_right_with_two_heads() {
    use Direction::{Incoming, Outgoing};
    let edges = [
        edge("JD-5", "JD-1", field("x_related"), Incoming),
        edge("JD-1", "JD-5", LinkKind::Mention, Outgoing),
    ];
    assert_eq!(
        nodes(&LinkGraph::build(&edges)),
        [("JD-5", Side::Outgoing, Arrow::Both, Style::Field)]
    );
}

#[test]
fn succession_runs_from_old_to_new_whichever_document_holds_the_key() {
    use Direction::{Incoming, Outgoing};
    for (edges, side, arrow) in [
        // The page's document is superseded by JD-2: JD-2 is newer.
        (
            vec![edge("JD-1", "JD-2", field("superseded_by"), Outgoing)],
            Side::Outgoing,
            Arrow::FromShown,
        ),
        // JD-2 is superseded by the page's document: JD-2 is older.
        (
            vec![edge("JD-2", "JD-1", field("superseded_by"), Incoming)],
            Side::Incoming,
            Arrow::ToShown,
        ),
        // The page's document names its previous plan: JD-2 is older.
        (
            vec![edge("JD-1", "JD-2", field("previous_plan"), Outgoing)],
            Side::Incoming,
            Arrow::ToShown,
        ),
        // JD-2 names the page's document as its previous review: newer.
        (
            vec![edge("JD-2", "JD-1", field("previous_review"), Incoming)],
            Side::Outgoing,
            Arrow::FromShown,
        ),
        // Both say so, and a plain link too: still one bold arrow.
        (
            vec![
                edge("JD-1", "JD-2", field("x_related"), Outgoing),
                edge("JD-1", "JD-2", field("previous_plan"), Outgoing),
                edge("JD-2", "JD-1", field("superseded_by"), Incoming),
            ],
            Side::Incoming,
            Arrow::ToShown,
        ),
    ] {
        assert_eq!(
            nodes(&LinkGraph::build(&edges)),
            [("JD-2", side, arrow, Style::Succession)],
            "{edges:?}"
        );
    }
    assert_eq!(succession("supersedes"), None);
}

#[test]
fn ids_are_recognised_as_the_properties_panel_does() {
    assert!(is_document_id("JD-12"));
    assert!(is_document_id("FF1-3"));
    assert!(!is_document_id("JD-12 r3"));
    assert!(!is_document_id("jd-12"));
    assert!(!is_document_id("JD-"));
    assert!(!is_document_id("joedocs/plans/JD-1"));
}

/// Adds a document with `content` to `project`, and returns its ID.
fn add_text(fx: &mut Fixture, project: &str, title: &str, content: &str, front: Value) -> String {
    let mut doc = new_doc(title);
    doc.project = project.into();
    doc.content = content.into();
    doc.front_matter = fields(front);
    fx.store.create(&actor(), doc).unwrap().id
}

/// `(other, kind, direction, source file, comment, target file)` of each
/// edge.
type Place = (
    String,
    String,
    Direction,
    Option<String>,
    Option<u64>,
    Option<String>,
);

fn places(edges: &[Edge]) -> Vec<Place> {
    summary(edges)
        .into_iter()
        .zip(edges)
        .map(|((other, kind, direction, file), e)| {
            (
                other,
                kind,
                direction,
                file,
                e.source_comment,
                e.target_file.clone(),
            )
        })
        .collect()
}

fn text_in(
    other: &str,
    kind: &str,
    file: Option<&str>,
    comment: Option<u64>,
    target_file: Option<&str>,
) -> Place {
    (
        other.to_owned(),
        kind.to_owned(),
        Direction::Incoming,
        file.map(str::to_owned),
        comment,
        target_file.map(str::to_owned),
    )
}

/// JD-138 STEP-03 (D-04, D-15): the documents whose text links here, by
/// wiki link (title or alias, resolved from the source's project), bare ID
/// or quick link, in a main file, a sub-file or a comment.
#[test]
fn incoming_text_links_come_from_files_and_comments_of_other_documents() {
    let mut fx = fixture();
    fx.store.add_project("infra", "IN", None).unwrap();
    let hub = add_multi(
        &mut fx,
        "Hub",
        json!({"aliases": ["The hub"]}),
        &[("amendments/01-fixes", json!({}))],
    );
    let by_title = add_text(&mut fx, "joedocs", "By title", "See [[hub]].\n", json!({}));
    let by_alias = add_text(
        &mut fx,
        "joedocs",
        "By alias",
        "See [[The hub]].\n",
        json!({}),
    );
    let by_id = add_text(
        &mut fx,
        "joedocs",
        "By ID",
        &format!("See {hub} and `{hub}` in code.\n"),
        json!({}),
    );
    let quick = add_multi(&mut fx, "Quick", json!({}), &[]);
    let request = NewFile {
        document_id: quick.clone(),
        file: "notes/one".into(),
        content: format!(
            "(({hub}/amendments/01-fixes)) (({hub}/AMD01)) (({hub}/gone)) (({hub}r1))\n"
        ),
        ..NewFile::default()
    };
    fx.store.create_file(&actor(), &request).unwrap();
    // In another project, "Hub" is that project's own document.
    add_text(&mut fx, "infra", "Hub", "Its own hub.\n", json!({}));
    let elsewhere = add_text(&mut fx, "infra", "Elsewhere", "See [[Hub]].\n", json!({}));
    let commenter = add_multi(&mut fx, "Commenter", json!({}), &[]);
    let author = actor().with_key("k1");
    for content in ["Nothing here.", &format!("About (({hub}-1)) and {hub}.")] {
        fx.store
            .add_comment(
                &author,
                &NewComment {
                    document_id: &commenter,
                    content,
                    reply_to: None,
                },
            )
            .unwrap();
    }
    // The hub's own text never counts.
    fx.store
        .update_file(
            &actor(),
            &hub,
            "amendments/01-fixes",
            &format!("{hub} and [[Hub]]\n"),
            &Fields::new(),
            None,
            None,
        )
        .unwrap();

    let edges = fx.store.document_links(&hub, None, &[]).unwrap();
    let from_quick = |file: Option<&str>| text_in(&quick, "mention", Some("notes/one"), None, file);
    assert_eq!(
        places(&edges),
        [
            text_in(&by_title, "[[wiki]]", None, None, None),
            text_in(&by_alias, "[[wiki]]", None, None, None),
            text_in(&by_id, "mention", None, None, None),
            from_quick(Some("amendments/01-fixes")),
            from_quick(Some("amendments/01-fixes")),
            from_quick(Some("gone")),
            from_quick(None),
            text_in(&commenter, "mention", None, Some(2), None),
            text_in(&commenter, "mention", None, Some(2), None),
        ],
        "{edges:#?}"
    );
    assert!(!edges.iter().any(|e| e.source == elsewhere));

    // Archived sources and removed comments are left out.
    fx.store.archive(&actor(), &by_id, "done").unwrap();
    let admin = Actor::new("ops", "joedocs-cli");
    fx.store
        .remove_comment(&admin, &format!("{commenter}-2"), "off topic")
        .unwrap();
    let edges = fx.store.document_links(&hub, None, &[]).unwrap();
    assert!(
        !edges
            .iter()
            .any(|e| e.source == by_id || e.source == commenter),
        "{edges:#?}"
    );
}

#[test]
fn quick_link_files_read_the_history_only_for_a_short_form() {
    // JD-138 AMD01-REQ-02 (JD-140 MED-02): a document's files for a quick
    // link come from the database; only a short form loads the key list,
    // once per page, and a history error never hides an exact path.
    use std::sync::atomic::Ordering::SeqCst;
    let mut fx = fixture();
    let hub = add_multi(
        &mut fx,
        "Hub",
        json!({}),
        &[("amendments/01-fixes", json!({})), ("notes/one", json!({}))],
    );
    let exact = add_text(
        &mut fx,
        "joedocs",
        "Exact",
        &format!("(({hub}/notes/one)) and (({hub}/NOTES/ONE))\n"),
        json!({}),
    );
    let calls = |fx: &Fixture| (fx.heads.load(SeqCst), fx.reads.load(SeqCst));
    fx.heads.store(0, SeqCst);
    fx.reads.store(0, SeqCst);
    let now = fx.store.link_files(&hub, None).unwrap();
    let then = fx.store.link_files(&hub, Some(2)).unwrap();
    assert_eq!(now.files, ["amendments/01-fixes", "notes/one"]);
    assert_eq!(then.files, ["amendments/01-fixes"]);
    let edges = fx.store.document_links(&hub, None, &[]).unwrap();
    assert_eq!(calls(&fx), (0, 0), "{edges:#?}");
    let target = |edges: &[Edge], source: &str| -> Vec<Option<String>> {
        edges
            .iter()
            .filter(|e| e.source == source)
            .map(|e| e.target_file.clone())
            .collect()
    };
    let notes = Some("notes/one".to_owned());
    assert_eq!(target(&edges, &exact), [notes.clone(), notes.clone()]);

    // Two short forms on one page: one key-list load.
    let short = add_text(
        &mut fx,
        "joedocs",
        "Short",
        &format!("(({hub}/AMD01)) and (({hub}/AMD02))\n"),
        json!({}),
    );
    // The first load reads the key files; then a page reads no history,
    // even after a write, until a key file changes (JD-164 REQ-11).
    fx.store.document_links(&hub, None, &[]).unwrap();
    add_text(&mut fx, "joedocs", "Unrelated", "Text.\n", json!({}));
    fx.heads.store(0, SeqCst);
    fx.reads.store(0, SeqCst);
    let edges = fx.store.document_links(&hub, None, &[]).unwrap();
    assert_eq!(calls(&fx), (0, 0));
    assert_eq!(
        target(&edges, &short),
        [
            Some("amendments/01-fixes".to_owned()),
            Some("AMD02".to_owned())
        ]
    );

    // With a key file changed and the history failing, exact paths still
    // resolve; a short form is kept as written.
    fx.store
        .write_key_file(&actor(), KeyScope::Server, "version = 1\n", 0, None)
        .unwrap();
    fx.fail_head.store(true, SeqCst);
    let mut edges = Vec::new();
    let logs = super::captured_logs(|| {
        edges = fx.store.document_links(&hub, None, &[]).unwrap();
    });
    assert!(
        logs.contains("WARN") && logs.contains("short forms could not be read"),
        "{logs}"
    );
    assert_eq!(target(&edges, &exact), [notes.clone(), notes]);
    assert_eq!(
        target(&edges, &short),
        [Some("AMD01".to_owned()), Some("AMD02".to_owned())]
    );
    assert!(fx.store.link_files(&hub, None).is_ok());
}
