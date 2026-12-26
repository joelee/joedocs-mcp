//! The top bar's suggestions (JD-112 STEP-06): each rule of REQ-04 and the
//! principal use cases of JD-110 r8 § 4.

use super::*;

/// Adds a document to project `joedocs` and returns its ID.
fn add(fx: &mut Fixture, title: &str, body: &str, front_matter: Value) -> String {
    let mut doc = new_doc(title);
    doc.content = format!("{body}\n");
    doc.front_matter = fields(front_matter);
    fx.store.create(&actor(), doc).unwrap().id
}

fn suggest(fx: &Fixture, input: &str) -> Suggestions {
    fx.store
        .suggest(&["joedocs".to_owned()], None, input)
        .unwrap()
}

/// `(ID, file, close)` of each title row.
fn titles(found: &Suggestions) -> Vec<(String, Option<String>, bool)> {
    found
        .titles
        .iter()
        .map(|r| (r.document.id.clone(), r.file.clone(), r.close))
        .collect()
}

fn ids(rows: &[Suggestion]) -> Vec<&str> {
    rows.iter().map(|r| r.document.id.as_str()).collect()
}

fn row(id: &str) -> (String, Option<String>, bool) {
    (id.to_owned(), None, false)
}

#[test]
fn half_typed_titles_and_aliases_suggest() {
    let mut fx = fixture();
    let plan = add(&mut fx, "Delivery plan - Rate limits", "Body", json!({}));
    let alias = add(
        &mut fx,
        "Request quotas",
        "Body",
        json!({"aliases": ["Throttling"]}),
    );
    add(&mut fx, "Unrelated note", "Body", json!({}));
    assert_eq!(titles(&suggest(&fx, "deliv")), [row(&plan)]);
    assert_eq!(titles(&suggest(&fx, "Rate lim")), [row(&plan)]);
    assert_eq!(titles(&suggest(&fx, "thrott")), [row(&alias)]);
    // Stemming would index "limits" as "limit"; the title index does not.
    assert_eq!(titles(&suggest(&fx, "limits")), [row(&plan)]);
    assert!(suggest(&fx, "d").is_empty(), "under 2 characters");
    assert!(suggest(&fx, "  ").is_empty());
}

#[test]
fn an_id_comes_first_then_the_numbers_it_starts() {
    let mut fx = fixture();
    for n in 1..=12 {
        add(&mut fx, &format!("Note {n}"), "Body", json!({}));
    }
    let found = suggest(&fx, "jd-1");
    assert_eq!(
        titles(&found),
        [row("JD-1"), row("JD-10"), row("JD-11"), row("JD-12")]
    );
    assert_eq!(titles(&suggest(&fx, "JD-12")), [row("JD-12")]);
    assert!(suggest(&fx, "JD-13").is_empty());
    assert!(suggest(&fx, "XX-1").is_empty(), "no such project");
}

#[test]
fn sub_file_paths_suggest_that_file_one_row_per_document() {
    let mut fx = fixture();
    let mut multi = new_doc("Backlog");
    multi.multifile = true;
    let backlog = fx.store.create(&actor(), multi).unwrap().id;
    for file in ["items/aurora", "items/aurora-two", "items/other"] {
        let request = NewFile {
            document_id: backlog.clone(),
            file: file.into(),
            content: "Item\n".into(),
            front_matter: Fields::new(),
            expected_revision: None,
            summary: None,
        };
        fx.store.create_file(&actor(), &request).unwrap();
    }
    let found = suggest(&fx, "items/aur");
    assert_eq!(found.titles.len(), 1, "{found:?}");
    let (id, file, close) = &titles(&found)[0];
    assert_eq!(id, &backlog);
    assert!(
        file.as_deref()
            .is_some_and(|f| f.starts_with("items/aurora"))
    );
    assert!(!close);
}

#[test]
fn close_matches_come_after_the_others_and_are_marked() {
    let mut fx = fixture();
    let release = add(&mut fx, "Release checklist", "Body", json!({}));
    let relapse = add(&mut fx, "Relase notes", "Body", json!({}));
    // "relase" finds "Relase notes" as written, then "Release checklist"
    // as a close match (one letter left out).
    assert_eq!(
        titles(&suggest(&fx, "relase")),
        [row(&relapse), (release.clone(), None, true)]
    );
    // While typing, beginnings: "checkl" is one edit from "chekl".
    assert_eq!(
        titles(&suggest(&fx, "chekl")),
        [(release.clone(), None, true)]
    );
    // Three documents found: no close matches looked for.
    add(&mut fx, "Relase plan", "Body", json!({}));
    add(&mut fx, "Relase rota", "Body", json!({}));
    let found = suggest(&fx, "relase");
    assert_eq!(found.titles.len(), 3);
    assert!(found.titles.iter().all(|r| !r.close));
}

#[test]
fn close_words_come_only_from_the_projects_searched() {
    // JD-116: five words one edit from "relase", each sorting before
    // "release", only in another project or in archived documents, never
    // push out the close match in the projects searched.
    let mut fx = fixture();
    let release = add(&mut fx, "Release checklist", "Body", json!({}));
    fx.store.add_project("other", "OT", Some("Other")).unwrap();
    for word in ["Rebase", "Relace", "Relapse", "Relate", "Relaxe"] {
        let mut doc = new_doc(&format!("{word} notes"));
        doc.project = "other".into();
        fx.store.create(&actor(), doc).unwrap();
        let gone = add(&mut fx, &format!("{word} plan"), "Body", json!({}));
        fx.store.archive(&actor(), &gone, "obsolete").unwrap();
    }
    for input in ["relase", "relase "] {
        assert_eq!(
            titles(&suggest(&fx, input)),
            [(release.clone(), None, true)],
            "{input}"
        );
    }
    // With both projects searched, the closer and more used words win.
    let both = fx
        .store
        .suggest(&["joedocs".to_owned(), "other".to_owned()], None, "relase ")
        .unwrap();
    assert_eq!(both.titles.len(), 5, "{both:?}");
    assert!(both.titles.iter().all(|r| r.document.id.starts_with("OT-")));
}

#[test]
fn short_and_excluded_words_are_never_corrected() {
    let mut fx = fixture();
    add(&mut fx, "Cat care", "Body", json!({}));
    let release = add(&mut fx, "Release checklist", "Body", json!({}));
    assert!(suggest(&fx, "cta").is_empty(), "3 letters");
    assert!(suggest(&fx, "cta car").titles.is_empty(), "3 letters");
    // "relase" would match release, but release is excluded.
    assert_eq!(suggest(&fx, "relase -release").titles, []);
    // An excluded word is never corrected: -relase excludes nothing.
    assert_eq!(titles(&suggest(&fx, "checklist -relase")), [row(&release)]);
}

#[test]
fn a_column_or_phrase_exclusion_keeps_its_word_as_a_close_match() {
    let mut fx = fixture();
    let checklist = add(&mut fx, "Release checklist", "Steps to follow", json!({}));
    add(
        &mut fx,
        "Release notes",
        "What the release candidate changed",
        json!({}),
    );
    let close = (checklist, None, true);
    // -body:release rules out text holding "release", not the title word:
    // the checklist is a close match, and the notes (whose text holds it)
    // are excluded as on the Search page.
    assert_eq!(
        titles(&suggest(&fx, "relase -body:release")),
        std::slice::from_ref(&close)
    );
    // A phrase excludes only the phrase.
    assert_eq!(
        titles(&suggest(&fx, r#"relase -"release candidate""#)),
        [close]
    );
}

#[test]
fn full_words_search_the_text_below_three_title_documents() {
    let mut fx = fixture();
    let titled = add(
        &mut fx,
        "Tailscale setup",
        "How tailscale is set up",
        json!({}),
    );
    let text = add(
        &mut fx,
        "Remote access",
        "We use tailscale for this",
        json!({}),
    );
    // Still being typed: titles only.
    let found = suggest(&fx, "tailscale");
    assert_eq!(titles(&found), [row(&titled)]);
    assert_eq!(found.texts, []);
    // A full word: the text too, without the document already listed.
    let found = suggest(&fx, "tailscale ");
    assert_eq!(titles(&found), [row(&titled)]);
    assert_eq!(ids(&found.texts), [text.as_str()]);
    let snippet = found.texts[0].snippet.as_deref().unwrap();
    assert!(snippet.contains("«tailscale»"), "{snippet}");
    assert!(!found.texts[0].close);
    // Text matches are never close matches.
    assert_eq!(suggest(&fx, "tailscsle ").texts, []);
}

#[test]
fn a_word_ended_by_punctuation_still_searches_the_text() {
    // JD-117: punctuation ends "cache", so typing "r" after it leaves out
    // only the unfinished "r".
    let mut fx = fixture();
    let text = add(&mut fx, "Remote access", "We cache the replies", json!({}));
    for input in ["cache,", "cache,r", "cache/re"] {
        let found = suggest(&fx, input);
        assert_eq!(found.titles, [], "{input}");
        assert_eq!(ids(&found.texts), [text.as_str()], "{input}");
    }
    // A word still being typed stays out of the text.
    assert_eq!(suggest(&fx, "cach").texts, []);
}

#[test]
fn three_title_documents_leave_the_text_out() {
    let mut fx = fixture();
    for n in 1..=3 {
        add(&mut fx, &format!("Gateway {n}"), "Body", json!({}));
    }
    add(&mut fx, "Other", "The gateway is here", json!({}));
    let found = suggest(&fx, "gateway ");
    assert_eq!(found.titles.len(), 3);
    assert_eq!(found.texts, []);
}

#[test]
fn quotes_and_body_terms_search_the_text_whatever_the_titles_find() {
    let mut fx = fixture();
    for n in 1..=3 {
        add(&mut fx, &format!("Approval gate {n}"), "Body", json!({}));
    }
    let text = add(
        &mut fx,
        "Release run",
        "It waited at the approval gate",
        json!({}),
    );
    let found = suggest(&fx, r#""approval ga"#);
    assert_eq!(found.titles.len(), 3, "the title steps search the words");
    assert_eq!(ids(&found.texts), [text.as_str()]);
    let found = suggest(&fx, r#""approval gate""#);
    assert_eq!(ids(&found.texts), [text.as_str()]);

    let migration = add(&mut fx, "Migration 12", "Body", json!({}));
    let body = add(
        &mut fx,
        "Upgrade notes",
        "Run the migration first",
        json!({}),
    );
    let found = suggest(&fx, "body:migration");
    assert!(
        found.titles.is_empty(),
        "a body: term stays out of the titles"
    );
    assert_eq!(ids(&found.texts), [body.as_str()]);
    let found = suggest(&fx, "body:migr");
    assert_eq!(ids(&found.texts), [body.as_str()], "a prefix while typing");
    // A title: term stays out of the text.
    let found = suggest(&fx, "title:migration ");
    assert_eq!(titles(&found), [row(&migration)]);
    assert_eq!(found.texts, []);
}

#[test]
fn at_most_five_titles_and_three_texts() {
    let mut fx = fixture();
    for n in 1..=7 {
        add(&mut fx, &format!("Alpha {n}"), "Body", json!({}));
    }
    for n in 1..=5 {
        add(&mut fx, &format!("Note {n}"), "A zebra crossing", json!({}));
    }
    assert_eq!(suggest(&fx, "alph").titles.len(), MAX_TITLE_ROWS);
    let found = suggest(&fx, "zebra ");
    assert_eq!(found.titles, []);
    assert_eq!(found.texts.len(), MAX_TEXT_ROWS);
}

#[test]
fn archived_documents_and_files_and_other_projects_are_never_suggested() {
    let mut fx = fixture();
    fx.store.add_project("other", "OT", Some("Other")).unwrap();
    let mut secret = new_doc("Delivery secret");
    secret.project = "other".into();
    secret.content = "zebra crossing\n".into();
    fx.store.create(&actor(), secret).unwrap();
    let gone = add(&mut fx, "Delivery archive", "zebra", json!({}));
    fx.store.archive(&actor(), &gone, "obsolete").unwrap();
    let mut multi = new_doc("Backlog");
    multi.multifile = true;
    let backlog = fx.store.create(&actor(), multi).unwrap().id;
    let request = NewFile {
        document_id: backlog.clone(),
        file: "items/delivery".into(),
        content: "zebra\n".into(),
        front_matter: Fields::new(),
        expected_revision: None,
        summary: None,
    };
    fx.store.create_file(&actor(), &request).unwrap();
    fx.store
        .archive_file(&actor(), &backlog, "items/delivery", None, Some("done"))
        .unwrap();

    for input in [
        "deliv",
        "delivery ",
        "zebra ",
        "OT-1",
        "delivry",
        "body:zebra",
    ] {
        assert!(suggest(&fx, input).is_empty(), "{input}");
    }
    let both = fx
        .store
        .suggest(&["joedocs".to_owned(), "other".to_owned()], None, "deliv")
        .unwrap();
    assert_eq!(ids(&both.titles), ["OT-1"]);
    assert!(fx.store.suggest(&[], None, "deliv").unwrap().is_empty());
    assert!(matches!(
        fx.store.suggest(&["nope".to_owned()], None, "deliv"),
        Err(Error::ProjectNotFound(_))
    ));
}

/// JD-164 D-14: with a quick link typed too, only what links to it.
#[test]
fn a_quick_link_narrows_titles_and_text() {
    let mut fx = fixture();
    let target = add(&mut fx, "Release plan", "The plan.", json!({}));
    let link = format!("(({target}))");
    let titled = add(&mut fx, "Release notes", &format!("For {link}."), json!({}));
    let told = add(
        &mut fx,
        "Checklist",
        &format!("The release of {target}."),
        json!({}),
    );
    let other = add(&mut fx, "Release party", "No link.", json!({}));
    let found = suggest(&fx, &format!("{link} release "));
    assert_eq!(ids(&found.titles), [titled.as_str()]);
    assert_eq!(ids(&found.texts), [told.as_str()]);
    let found = suggest(&fx, &format!("-{link} release "));
    assert_eq!(all_ids(&found), [target.clone(), other]);
    // The link alone is the web interface's to offer.
    assert!(suggest(&fx, &link).is_empty());
}

#[test]
fn nothing_found_and_unusable_queries_suggest_nothing() {
    let mut fx = fixture();
    add(&mut fx, "Release checklist", "Body", json!({}));
    assert!(suggest(&fx, "nothing like it").is_empty());
    assert!(suggest(&fx, "-release").is_empty(), "only an exclusion");
    assert!(suggest(&fx, r#""""#).is_empty());
    assert!(
        suggest(&fx, "NEAR(a b) ^x").is_empty(),
        "no FTS5 syntax error"
    );
    let long = "a".repeat(crate::search::query::MAX_QUERY_CHARS + 1);
    assert!(matches!(
        fx.store.suggest(&["joedocs".to_owned()], None, &long),
        Err(Error::Invalid { .. })
    ));
}

/// What the full search finds for `query` in project `joedocs`: the IDs.
fn searched(fx: &Fixture, query: &str) -> Vec<String> {
    let mut ids: Vec<String> = fx
        .store
        .search(&SearchRequest {
            visible: None,
            projects: vec!["joedocs".to_owned()],
            doc_type: None,
            doc_types: Vec::new(),
            query: query.to_owned(),
            filters: serde_json::Map::new(),
            start: 1,
            limit: 50,
            document_id: None,
        })
        .unwrap()
        .items
        .into_iter()
        .map(|hit| hit.document.id)
        .collect();
    ids.sort();
    ids
}

/// Every suggested ID, in both groups, sorted.
fn all_ids(found: &Suggestions) -> Vec<String> {
    let mut ids: Vec<String> = found
        .titles
        .iter()
        .chain(&found.texts)
        .map(|r| r.document.id.clone())
        .collect();
    ids.sort();
    ids
}

#[test]
fn many_matching_files_of_one_document_leave_room_for_others() {
    // JD-112 AMD01-02 (JD-114 MED-03): one row per document is chosen
    // before the limit, so 31 better-ranked files of one backlog never hide
    // four other documents.
    let mut fx = fixture();
    let mut others: Vec<String> = (1..=4)
        .map(|n| {
            add(
                &mut fx,
                &format!("Notes on the gateway of the old cluster, part {n}"),
                "Body",
                json!({}),
            )
        })
        .collect();
    let mut multi = new_doc("Backlog");
    multi.multifile = true;
    let backlog = fx.store.create(&actor(), multi).unwrap().id;
    for n in 1..=31 {
        let request = NewFile {
            document_id: backlog.clone(),
            file: format!("items/gateway-{n}"),
            content: "Item\n".into(),
            front_matter: Fields::new(),
            expected_revision: None,
            summary: None,
        };
        fx.store.create_file(&actor(), &request).unwrap();
    }
    let found = suggest(&fx, "gateway");
    let mut ids: Vec<String> = found.titles.iter().map(|r| r.document.id.clone()).collect();
    ids.sort();
    others.push(backlog);
    others.sort();
    assert_eq!(ids, others, "{found:?}");
    assert!(found.titles.iter().all(|r| !r.close));
}

#[test]
fn exclusions_remove_what_they_remove_in_search() {
    // JD-112 AMD01-02 (JD-114 MED-04): an exclusion of either column, or of
    // both, applies to both groups as on the Search page.
    let mut fx = fixture();
    add(&mut fx, "Rollout", "We moved the cache to redis", json!({}));
    let kept = add(&mut fx, "Rollout plan", "Nothing else here", json!({}));
    let found = suggest(&fx, "rollout -body:redis");
    assert_eq!(all_ids(&found), std::slice::from_ref(&kept));
    assert_eq!(all_ids(&found), searched(&fx, "rollout -body:redis"));

    add(
        &mut fx,
        "Obsolete steps",
        "Run the migration first",
        json!({}),
    );
    let current = add(
        &mut fx,
        "Upgrade notes",
        "Run the migration again",
        json!({}),
    );
    let found = suggest(&fx, "body:migration -title:obsolete");
    assert_eq!(all_ids(&found), std::slice::from_ref(&current));
    assert_eq!(
        all_ids(&found),
        searched(&fx, "body:migration -title:obsolete")
    );

    // A bare -word found only in a body leaves the title group too.
    let found = suggest(&fx, "rollout -redis");
    assert_eq!(all_ids(&found), [kept]);
    assert_eq!(all_ids(&found), searched(&fx, "rollout -redis"));
}
