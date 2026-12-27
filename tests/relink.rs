//! `rewrite_links`: wiki links to a renamed document rewritten in the other
//! documents of its project (`Store::rename_with`), and quick links to a
//! renamed file in every document of its project, its own included
//! (`Store::rename_file_with`), in one commit.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use joedocs::Config;
use joedocs::clock::FixedClock;
use joedocs::document::front_matter::Fields;
use joedocs::history::{GitCli, History as _, Logged};
use joedocs::store::{
    Actor, CommentsRequest, Error, MoveOptions, NewComment, NewDocument, NewFile, Paths, Relinked,
    RenameOptions, Settings, Store,
};
use tempfile::TempDir;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn paths(root: &Path) -> Paths {
    Paths {
        home: root.join("vault"),
        state_dir: root.join("state"),
    }
}

fn git(root: &Path) -> GitCli {
    let paths = paths(root);
    GitCli::new(paths.git_dir(), &paths.home)
}

fn open_with(root: &Path, config: &Config) -> Result<Store, Error> {
    let paths = paths(root);
    Store::init(&paths, &git(root))?;
    let mut store = Store::open(
        paths,
        Settings::from_config(config),
        Box::new(git(root)),
        Arc::new(FixedClock::at(1_793_000_000)),
    )?;
    if store.projects()?.is_empty() {
        store.add_project("joedocs", "JD", None)?;
        store.add_project("infra", "IN", None)?;
    }
    Ok(store)
}

fn open(root: &Path) -> Result<Store, Error> {
    open_with(root, &Config::default())
}

fn actor() -> Actor {
    Actor::new("laptop", "claude-code")
}

fn create(store: &mut Store, project: &str, title: &str, body: &str) -> Result<String, Error> {
    create_typed(store, project, "plans", title, body, false)
}

fn create_typed(
    store: &mut Store,
    project: &str,
    doc_type: &str,
    title: &str,
    body: &str,
    multifile: bool,
) -> Result<String, Error> {
    Ok(store
        .create(
            &actor(),
            NewDocument {
                project: project.into(),
                doc_type: Some(doc_type.into()),
                title: title.into(),
                content: body.into(),
                multifile,
                ..NewDocument::default()
            },
        )?
        .id)
}

fn body(store: &Store, id: &str) -> TestResult<String> {
    let markdown = store.get(id, None)?.markdown;
    let (_, body) = markdown.split_once("\n---\n").ok_or("no front matter")?;
    Ok(body.to_owned())
}

fn file_body(store: &Store, id: &str, file: &str) -> TestResult<String> {
    let markdown = store.get_file(id, file, None)?.markdown;
    let (_, body) = markdown.split_once("\n---\n").ok_or("no front matter")?;
    Ok(body.to_owned())
}

fn relinking() -> RenameOptions {
    RenameOptions {
        rewrite_links: true,
    }
}

fn moving() -> MoveOptions<'static> {
    MoveOptions {
        rewrite_links: true,
        ..MoveOptions::default()
    }
}

fn last_commit(root: &Path) -> TestResult<Logged> {
    Ok(git(root).log()?.pop().ok_or("no commits")?)
}

fn trailers(commit: &Logged, key: &str) -> Vec<String> {
    commit
        .trailers
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .collect()
}

const LINKS: &str = "See [[Old plan]], [[old plan|the plan]], [[Old plan#Scope]],\n\
                     [[Old plan#Scope|scope]] and ![[Old plan]].\n\n\
                     Not `[[Old plan]]`, nor\n\n```\n[[Old plan]]\n```\n\n\
                     and [[Other]] stays.\n";

const RELINKED: &str = "See [[New plan]], [[New plan|the plan]], [[New plan#Scope]],\n\
                        [[New plan#Scope|scope]] and ![[New plan]].\n\n\
                        Not `[[Old plan]]`, nor\n\n```\n[[Old plan]]\n```\n\n\
                        and [[Other]] stays.\n";

#[test]
fn every_link_form_is_rewritten_in_one_commit() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let plan = create(
        &mut store,
        "joedocs",
        "Old plan",
        "Links to [[Old plan]] itself.\n",
    )
    .unwrap();
    let notes = create(&mut store, "joedocs", "Notes", LINKS).unwrap();
    let unrelated = create(&mut store, "joedocs", "Other", "No links.\n").unwrap();
    let commits = git(dir.path()).log().unwrap().len();

    let renamed = store
        .rename_with(&actor(), &plan, "New plan", Some(1), relinking())
        .unwrap();
    assert_eq!(renamed.changed.revision, 2);
    assert_eq!(
        renamed.relinked,
        [Relinked {
            document_id: notes.clone(),
            revision: 2
        }]
    );
    assert_eq!(body(&store, &notes).unwrap(), RELINKED);
    // The renamed document's own body is not rewritten, and keeps the alias.
    assert_eq!(
        body(&store, &plan).unwrap(),
        "Links to [[Old plan]] itself.\n"
    );
    assert!(
        store
            .get(&plan, None)
            .unwrap()
            .markdown
            .contains("- Old plan\n")
    );
    assert_eq!(store.get(&unrelated, None).unwrap().document.revision, 1);

    let log = git(dir.path()).log().unwrap();
    assert_eq!(log.len(), commits + 1, "one commit");
    let commit = log.last().unwrap();
    assert_eq!(commit.trailer("JoeDocs-Document"), Some(plan.as_str()));
    assert_eq!(commit.trailer("JoeDocs-Action"), Some("rename"));
    assert_eq!(trailers(commit, "JoeDocs-Relinked"), [format!("{notes} 2")]);
    assert_eq!(
        trailers(commit, "JoeDocs-Relinked-File"),
        Vec::<String>::new()
    );

    let history = store.history(&notes, 1, 10).unwrap();
    let latest = &history.revisions[0];
    assert_eq!((latest.revision, latest.action.as_str()), (2, "relink"));
    assert_eq!(latest.summary, format!("Rewrite links to renamed {plan}"));
    assert_eq!(latest.commit, commit.id);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn only_live_documents_of_the_project_that_resolve_to_it_are_rewritten() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let plan = create(&mut store, "joedocs", "Old plan", "Body.\n").unwrap();
    // A note with the same title, newer, so links resolve to the plan.
    let twin = create_typed(&mut store, "joedocs", "notes", "Old plan", "Twin.\n", false).unwrap();
    let other_project = create(&mut store, "infra", "Infra", "[[Old plan]]\n").unwrap();
    let archived = create(&mut store, "joedocs", "Gone", "[[Old plan]]\n").unwrap();
    store.archive(&actor(), &archived, "old").unwrap();
    let live = create(&mut store, "joedocs", "Live", "[[Old plan]]\n").unwrap();

    // Renaming the twin rewrites nothing: its title's links go to the plan.
    let renamed = store
        .rename_with(&actor(), &twin, "Twin note", None, relinking())
        .unwrap();
    assert_eq!(renamed.relinked, []);
    assert_eq!(body(&store, &live).unwrap(), "[[Old plan]]\n");

    let renamed = store
        .rename_with(&actor(), &plan, "New plan", None, relinking())
        .unwrap();
    assert_eq!(renamed.relinked.len(), 1);
    assert_eq!(renamed.relinked[0].document_id, live);
    assert_eq!(body(&store, &live).unwrap(), "[[New plan]]\n");
    assert_eq!(body(&store, &other_project).unwrap(), "[[Old plan]]\n");
    assert_eq!(
        store.get(&other_project, None).unwrap().document.revision,
        1
    );
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-Relinked"), [format!("{live} 2")]);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn files_of_a_multi_file_document_are_rewritten_and_named() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let plan = create(&mut store, "joedocs", "Old plan", "Body.\n").unwrap();
    let folder = create_typed(
        &mut store,
        "joedocs",
        "notes",
        "Folder",
        "Main [[Old plan]].\n",
        true,
    )
    .unwrap();
    for (file, content) in [
        ("items/one", "One [[Old plan|plan]].\n"),
        ("items/two", "Two, no link.\n"),
    ] {
        store
            .create_file(
                &actor(),
                &NewFile {
                    document_id: folder.clone(),
                    file: file.into(),
                    content: content.into(),
                    ..NewFile::default()
                },
            )
            .unwrap();
    }

    let renamed = store
        .rename_with(&actor(), &plan, "New plan", None, relinking())
        .unwrap();
    assert_eq!(
        renamed.relinked,
        [Relinked {
            document_id: folder.clone(),
            revision: 4
        }]
    );
    assert_eq!(body(&store, &folder).unwrap(), "Main [[New plan]].\n");
    assert_eq!(
        file_body(&store, &folder, "items/one").unwrap(),
        "One [[New plan|plan]].\n"
    );
    let files = store.list_files(&folder, None).unwrap();
    let two = files.iter().find(|f| f.file == "items/two").unwrap();
    assert_eq!(two.revision, 3, "a file without links is not rewritten");

    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(
        trailers(&commit, "JoeDocs-Relinked"),
        [format!("{folder} 4")]
    );
    assert_eq!(
        trailers(&commit, "JoeDocs-Relinked-File"),
        [
            format!("{folder} Folder.md"),
            format!("{folder} items/one.md")
        ]
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn without_the_option_no_link_is_rewritten() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let plan = create(&mut store, "joedocs", "Old plan", "Body.\n").unwrap();
    let notes = create(&mut store, "joedocs", "Notes", LINKS).unwrap();
    let renamed = store
        .rename_with(&actor(), &plan, "New plan", None, RenameOptions::default())
        .unwrap();
    assert_eq!(renamed.relinked, []);
    assert_eq!(body(&store, &notes).unwrap(), LINKS);
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-Relinked"), Vec::<String>::new());
    // `rename` is the same call without the option.
    let changed = store
        .rename(&actor(), &plan, "Newer plan", Some(2))
        .unwrap();
    assert_eq!(changed.revision, 3);
    assert_eq!(body(&store, &notes).unwrap(), LINKS);
}

/// Every vault file and the index's view of each document, to show that
/// a refused rename changed nothing.
fn state(root: &Path, store: &Store, ids: &[&str]) -> TestResult<Vec<String>> {
    let mut lines = Vec::new();
    let mut stack = vec![paths(root).home];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                lines.push(format!("{} {}", path.display(), fs::read_to_string(&path)?));
            }
        }
    }
    lines.sort();
    for id in ids {
        let info = store.history(id, 1, 1)?.document;
        lines.push(format!("{id} r{} {}", info.revision, info.title));
    }
    lines.push(format!("commits {}", git(root).log()?.len()));
    Ok(lines)
}

#[test]
fn an_oversize_rewrite_is_refused_and_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let mut config = Config::default();
    config.server.max_document_bytes = 480;
    let mut store = open_with(dir.path(), &config).unwrap();
    let plan = create(&mut store, "joedocs", "P", "Body.\n").unwrap();
    let small = create(&mut store, "joedocs", "Small", "[[P]]\n").unwrap();
    let big = create(&mut store, "joedocs", "Big", &"[[P]] ".repeat(30)).unwrap();
    let before = state(dir.path(), &store, &[&plan, &small, &big]).unwrap();

    let err = store
        .rename_with(&actor(), &plan, "A much longer title", None, relinking())
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Invalid {
                field: "rewrite_links",
                ..
            }
        ),
        "{err:?}"
    );
    assert!(err.to_string().contains(&big), "{err}");
    assert_eq!(
        state(dir.path(), &store, &[&plan, &small, &big]).unwrap(),
        before
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn a_hand_edited_linking_file_is_refused_and_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let plan = create(&mut store, "joedocs", "Old plan", "Body.\n").unwrap();
    let notes = create(&mut store, "joedocs", "Notes", "[[Old plan]]\n").unwrap();
    let path = paths(dir.path())
        .home
        .join(store.get(&notes, None).unwrap().document.path);
    let edited = format!("{}hand edit\n", fs::read_to_string(&path).unwrap());
    fs::write(&path, &edited).unwrap();
    let before = state(dir.path(), &store, &[&plan, &notes]).unwrap();

    let err = store
        .rename_with(&actor(), &plan, "New plan", None, relinking())
        .unwrap_err();
    assert!(
        matches!(err, Error::Integrity { ref id, .. } if *id == notes),
        "{err:?}"
    );
    assert_eq!(state(dir.path(), &store, &[&plan, &notes]).unwrap(), before);
}

#[test]
fn a_title_without_words_is_found_without_the_search_index() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let odd = create(&mut store, "joedocs", "+++", "Body.\n").unwrap();
    let notes = create(&mut store, "joedocs", "Notes", "[[+++]] and [[+++|plus]]\n").unwrap();
    let renamed = store
        .rename_with(&actor(), &odd, "Plus", None, relinking())
        .unwrap();
    assert_eq!(renamed.relinked.len(), 1);
    assert_eq!(
        body(&store, &notes).unwrap(),
        "[[Plus]] and [[Plus|plus]]\n"
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

fn add_file(store: &mut Store, id: &str, file: &str, content: &str) -> Result<(), Error> {
    store.create_file(
        &actor(),
        &NewFile {
            document_id: id.into(),
            file: file.into(),
            content: content.into(),
            ..NewFile::default()
        },
    )?;
    Ok(())
}

/// The multi-file document `Backlog` of type `doc_type`, with `files`.
fn backlog(
    store: &mut Store,
    doc_type: &str,
    body: &str,
    files: &[(&str, &str)],
) -> Result<String, Error> {
    let id = create_typed(store, "joedocs", doc_type, "Backlog", body, true)?;
    for (file, content) in files {
        add_file(store, &id, file, content)?;
    }
    Ok(id)
}

const FILE_LINKS: &str = "See ((JD-1/items/old)), ((JD-1/items/old.md#In scope)) and\n\
                          ((JD-1/Items/Old)), **((JD-1/items/old#a (b)))**.\n\n\
                          Not ((JD-1r2/items/old)), `((JD-1/items/old))`,\n\
                          ((JD-1/items/other)), ((JD-1)), JD-1 nor\n\n\
                          ```\n((JD-1/items/old))\n```\n";

const FILE_RELINKED: &str = "See ((JD-1/items/new)), ((JD-1/items/new#In scope)) and\n\
                             ((JD-1/items/new)), **((JD-1/items/new#a (b)))**.\n\n\
                             Not ((JD-1r2/items/old)), `((JD-1/items/old))`,\n\
                             ((JD-1/items/other)), ((JD-1)), JD-1 nor\n\n\
                             ```\n((JD-1/items/old))\n```\n";

/// `JD-1`, with links to its file `items/old` in its own files; `Notes`,
/// with links in two files; and documents no rename of the file changes:
/// one with no link but in a comment, and one of another project.
fn linked_backlog(store: &mut Store) -> Result<[String; 4], Error> {
    let doc = backlog(
        store,
        "notes",
        "Main ((JD-1/items/old)).\n",
        &[
            ("items/old", "Self ((JD-1/items/old#Here)).\n"),
            ("items/other", FILE_LINKS),
            ("items/none", "((JD-1/items/other))\n"),
        ],
    )?;
    let notes = create_typed(store, "joedocs", "notes", "Notes", FILE_LINKS, true)?;
    add_file(store, &notes, "deep/one", "((JD-1/items/old))\n")?;
    add_file(store, &notes, "deep/two", "No link.\n")?;
    let quiet = create_typed(
        store,
        "joedocs",
        "notes",
        "Quiet",
        "((JD-1/items/other))\n",
        true,
    )?;
    let other_project = create(store, "infra", "Infra", "((JD-1/items/old))\n")?;
    let archived = create(store, "joedocs", "Gone", "((JD-1/items/old))\n")?;
    store.archive(&actor(), &archived, "old")?;
    store.add_comment(
        &actor().with_key("k1"),
        &NewComment {
            document_id: &quiet,
            content: "((JD-1/items/old))",
            reply_to: None,
        },
    )?;
    Ok([doc, notes, quiet, other_project])
}

#[test]
fn quick_links_to_a_renamed_file_are_rewritten_in_one_commit() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let [doc, notes, quiet, other_project] = linked_backlog(&mut store).unwrap();
    assert_eq!(doc, "JD-1");
    let commits = git(dir.path()).log().unwrap().len();

    let renamed = store
        .rename_file_with(
            &actor(),
            &doc,
            "items/old",
            "items/new",
            Some(4),
            relinking(),
        )
        .unwrap();
    assert_eq!(renamed.changed.revision, 5, "one revision");
    assert_eq!(renamed.changed.file.as_deref(), Some("items/new"));
    assert_eq!(
        renamed.relinked,
        [Relinked {
            document_id: notes.clone(),
            revision: 4
        }]
    );

    // The renamed document's own files, in its rename revision.
    assert_eq!(body(&store, &doc).unwrap(), "Main ((JD-1/items/new)).\n");
    assert_eq!(
        file_body(&store, &doc, "items/new").unwrap(),
        "Self ((JD-1/items/new#Here)).\n"
    );
    assert_eq!(
        file_body(&store, &doc, "items/other").unwrap(),
        FILE_RELINKED
    );
    let revisions: Vec<(String, u64)> = store
        .list_files(&doc, None)
        .unwrap()
        .into_iter()
        .map(|f| (f.file, f.revision))
        .collect();
    assert_eq!(
        revisions,
        [
            ("Backlog".to_owned(), 5),
            ("items/new".to_owned(), 5),
            ("items/none".to_owned(), 4),
            ("items/other".to_owned(), 5),
        ]
    );
    // The other document, in one `relink` revision.
    assert_eq!(body(&store, &notes).unwrap(), FILE_RELINKED);
    assert_eq!(
        file_body(&store, &notes, "deep/one").unwrap(),
        "((JD-1/items/new))\n"
    );
    let entry = store.history(&notes, 1, 1).unwrap().revisions.remove(0);
    assert_eq!(entry.action, "relink");
    assert_eq!(entry.summary, "Rewrite links to renamed JD-1");
    // Nothing else changed: other files, projects and comments.
    for id in [&quiet, &other_project] {
        assert_eq!(store.get(id, None).unwrap().document.revision, 1, "{id}");
    }
    let comments = store
        .list_comments(&CommentsRequest {
            document_id: &quiet,
            since: 0,
            start: 1,
            limit: 10,
        })
        .unwrap();
    assert_eq!(
        comments.comments[0].content.as_deref(),
        Some("((JD-1/items/old))")
    );

    let log = git(dir.path()).log().unwrap();
    assert_eq!(log.len(), commits + 1);
    let commit = log.last().unwrap();
    assert_eq!(commit.subject, "Rename JD-1: items/old → items/new");
    assert_eq!(
        trailers(commit, "JoeDocs-File"),
        ["items/new.md", "Backlog.md", "items/other.md"]
    );
    assert_eq!(trailers(commit, "JoeDocs-File-From"), ["items/old.md"]);
    assert_eq!(trailers(commit, "JoeDocs-Relinked"), [format!("{notes} 4")]);
    assert_eq!(
        trailers(commit, "JoeDocs-Relinked-File"),
        [format!("{notes} Notes.md"), format!("{notes} deep/one.md")]
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

/// Links in an HTML comment are none: they stay as written, and the links
/// around it, on every side of a comment over several paragraphs, are
/// rewritten in their own place (JD-168 AMD01-REQ-06).
#[test]
fn links_in_html_comments_stay_as_written() {
    let text = |file: &str, page: &str| {
        format!(
            "é ((JD-1/items/{file})) <!-- é ((JD-1/items/old))\n\n[[Backlog]] --> \
             ((JD-1/items/{file}#x)), [[{page}]]\n\n<!--\n((JD-1/items/old)) [[Backlog]]\n-->\n\n\
             - ((JD-1/items/{file})) <!-- [[Backlog]]\n- x --> [[{page}|name]]\n"
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path()).unwrap();
    let doc = backlog(&mut store, "notes", "Main.\n", &[("items/old", "Text.\n")]).unwrap();
    assert_eq!(doc, "JD-1");
    let notes = create(&mut store, "joedocs", "Notes", &text("old", "Backlog")).unwrap();
    let revision = store.get(&doc, None).unwrap().document.revision;
    store
        .rename_file_with(
            &actor(),
            &doc,
            "items/old",
            "items/new",
            Some(revision),
            relinking(),
        )
        .unwrap();
    assert_eq!(body(&store, &notes).unwrap(), text("new", "Backlog"));
    store
        .rename_with(&actor(), &doc, "Later", Some(revision + 1), relinking())
        .unwrap();
    assert_eq!(body(&store, &notes).unwrap(), text("new", "Later"));
}

/// Links to `JD-1/items/old`, and to `Backlog`, whose name a comment stands
/// in: the page shows links (JD-168 AMD02-D-04).
const SPLIT_FILE_LINKS: &[&str] = &[
    "((JD-1/items/o<!-- x\n\nx -->ld))",
    "((JD-1/items/o%%x%%ld))",
    "((JD-1%%x%%/items/old#In scope))",
];
const SPLIT_TITLE_LINKS: &[&str] = &[
    "[[Back<!-- x -->log]]",
    "![[back<!-- x\n\ny -->log]]",
    "[[Back<!-- x\ny -->log#In scope]]",
];

/// `Backlog` (JD-1, with `items/old` and `items/other`), `Done` (JD-2) and
/// `Notes` (JD-3, with `links`), each text an ordinary link to the file and
/// the title, but for `text` in the file `at` (`JD-1/items/old`, or an ID
/// for its main file).
fn with_link_at(root: &Path, at: &str, text: &str) -> Result<Store, Error> {
    let mut store = open(root)?;
    let texts = |place: &str| {
        let plain = "((JD-1/items/old)) and [[Backlog]]";
        format!("{}.\n", if place == at { text } else { plain })
    };
    backlog(
        &mut store,
        "notes",
        &texts("JD-1"),
        &[
            ("items/old", &texts("JD-1/items/old")),
            ("items/other", &texts("JD-1/items/other")),
        ],
    )?;
    create_typed(&mut store, "joedocs", "notes", "Done", "Done.\n", true)?;
    let main = texts("JD-3");
    create_typed(&mut store, "joedocs", "notes", "Notes", &main, true)?;
    add_file(&mut store, "JD-3", "links", &texts("JD-3/links"))?;
    Ok(store)
}

/// `change` refused for the link in the file `at`, with nothing written.
fn refused_for_a_comment(
    root: &Path,
    store: &mut Store,
    at: &str,
    change: impl FnOnce(&mut Store) -> Result<(), Error>,
) -> TestResult<()> {
    let ids = ["JD-1", "JD-2", "JD-3"];
    let before = state(root, store, &ids)?;
    let Err(err) = change(store) else {
        return Err(format!("not refused: {at}").into());
    };
    let named = matches!(
        err,
        Error::Invalid {
            field: "rewrite_links",
            ..
        }
    );
    let text = err.to_string();
    if !named || !text.contains(&format!("a link in {at} has a comment inside")) {
        return Err(format!("{at}: {text}").into());
    }
    if state(root, store, &ids)? != before {
        return Err(format!("something was written: {at}").into());
    }
    Ok(())
}

#[test]
fn a_file_link_with_a_comment_inside_its_name_stops_a_rename_and_a_move() {
    for link in SPLIT_FILE_LINKS {
        for text in [(*link).to_owned(), format!("((JD-1/items/old)) and {link}")] {
            for at in [
                "JD-3",
                "JD-3/links",
                "JD-1",
                "JD-1/items/other",
                "JD-1/items/old",
            ] {
                let dir = TempDir::new().unwrap();
                let mut store = with_link_at(dir.path(), at, &text).unwrap();
                refused_for_a_comment(dir.path(), &mut store, at, |store| {
                    store
                        .rename_file_with(
                            &actor(),
                            "JD-1",
                            "items/old",
                            "items/new",
                            None,
                            relinking(),
                        )
                        .map(drop)
                })
                .unwrap();
                refused_for_a_comment(dir.path(), &mut store, at, |store| {
                    store
                        .move_file_with(&actor(), "JD-1", "items/old", "JD-2", None, moving())
                        .map(drop)
                })
                .unwrap();
                // Without the option no link is followed, so none stops it.
                store
                    .rename_file(&actor(), "JD-1", "items/old", "items/new", None)
                    .unwrap();
            }
        }
    }
}

#[test]
fn a_wiki_link_with_a_comment_inside_its_name_stops_a_rename() {
    for link in SPLIT_TITLE_LINKS {
        // Alone, the search index does not find the title's words together.
        for text in [(*link).to_owned(), format!("[[Backlog]] and {link}")] {
            for at in ["JD-3", "JD-3/links"] {
                let dir = TempDir::new().unwrap();
                let mut store = with_link_at(dir.path(), at, &text).unwrap();
                refused_for_a_comment(dir.path(), &mut store, at, |store| {
                    store
                        .rename_with(&actor(), "JD-1", "Later", None, relinking())
                        .map(drop)
                })
                .unwrap();
                store
                    .rename_with(&actor(), "JD-1", "Later", None, RenameOptions::default())
                    .unwrap();
            }
        }
    }
}

/// A comment beside the name, in a link to something else or in the renamed
/// document's own text stops nothing, and every comment stays.
#[test]
fn a_comment_elsewhere_in_a_link_stops_nothing() {
    let text = |file: &str, page: &str| {
        format!(
            "((JD-1/items/{file}#a%%x%%b)) ((JD-1/items/{file}%%x%%)) ((%%x%%JD-1/items/{file}))\n\n\
             ((JD-1/items/{file}#a<!-- x\n\ny -->b)) ((JD-1/items/o%%x%%ther))\n\n\
             ((JD-1/items/o<!-- x -->ld)), text on the page, as one line has it\n\n\
             ((JD-1/items/ot<!-- x\n\ny -->her)) ((JD-1r2/items/o%%x%%ld))\n\n\
             [[{page}#a<!-- x -->b]] [[{page}|a<!-- x -->b]] [[{page}<!-- x -->]] [[<!-- x -->{page}]]\n\n\
             ![[{page}<!-- x\n\ny -->#a]] [[Do<!-- x -->ne]] [[Back%%x%%log]]\n\n\
             %%[[Back<!-- x -->log]] ((JD-1/items/o<!-- x\n\ny -->ld))%%"
        )
    };
    let dir = TempDir::new().unwrap();
    let mut store = with_link_at(dir.path(), "JD-3", &text("old", "Backlog")).unwrap();
    store
        .update_file(
            &actor(),
            "JD-1",
            "items/other",
            "[[Back<!-- x -->log]]\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    let renamed = store
        .rename_file_with(
            &actor(),
            "JD-1",
            "items/old",
            "items/new",
            None,
            relinking(),
        )
        .unwrap();
    assert_eq!(renamed.relinked.len(), 1);
    assert_eq!(
        body(&store, "JD-3").unwrap(),
        format!("{}.\n", text("new", "Backlog"))
    );
    store
        .rename_with(&actor(), "JD-1", "Later", None, relinking())
        .unwrap();
    assert_eq!(
        body(&store, "JD-3").unwrap(),
        format!("{}.\n", text("new", "Later"))
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

/// A short form that still names the file after the rename is left as it
/// is, so a comment in it stops nothing.
#[test]
fn a_comment_in_a_short_form_that_stays_stops_nothing() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let links = "((JD-1/AMD%%x%%01)) and ((JD-1/amendments/01-old))\n";
    let doc = backlog(
        &mut store,
        "plans",
        links,
        &[("amendments/01-old", "Text.\n")],
    )
    .unwrap();
    store
        .rename_file_with(
            &actor(),
            &doc,
            "amendments/01-old",
            "amendments/01-new",
            None,
            relinking(),
        )
        .unwrap();
    assert_eq!(body(&store, &doc).unwrap(), links.replace("-old", "-new"));
}

#[test]
fn without_the_option_no_quick_link_is_rewritten() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let doc = backlog(
        &mut store,
        "notes",
        "((JD-1/items/old))\n",
        &[("items/old", "Old.\n")],
    )
    .unwrap();
    let notes = create(&mut store, "joedocs", "Notes", FILE_LINKS).unwrap();
    let options = RenameOptions::default();
    let renamed = store
        .rename_file_with(&actor(), &doc, "items/old", "items/new", None, options)
        .unwrap();
    assert_eq!(renamed.relinked, []);
    // `rename_file` is the same call without the option.
    store
        .rename_file(&actor(), &doc, "items/new", "items/newer", None)
        .unwrap();
    assert_eq!(body(&store, &doc).unwrap(), "((JD-1/items/old))\n");
    assert_eq!(body(&store, &notes).unwrap(), FILE_LINKS);
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-File"), ["items/newer.md"]);
    assert_eq!(trailers(&commit, "JoeDocs-Relinked"), Vec::<String>::new());
}

#[test]
fn a_short_form_is_rewritten_only_when_it_no_longer_names_the_file() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let doc = backlog(
        &mut store,
        "plans",
        "((JD-1/AMD01)), ((JD-1/AMD02)) and ((JD-1/AMD01#AMD01-REQ-01))\n",
        &[
            ("amendments/01-review", "First.\n"),
            ("amendments/02-more", "Second.\n"),
        ],
    )
    .unwrap();
    let links = create(
        &mut store,
        "joedocs",
        "Notes",
        "((JD-1/AMD01)) and ((JD-1/amendments/01-review))\n",
    )
    .unwrap();

    // The number stays: only the path changes.
    let renamed = store
        .rename_file_with(
            &actor(),
            &doc,
            "amendments/01-review",
            "amendments/01-round-1",
            None,
            relinking(),
        )
        .unwrap();
    assert_eq!(renamed.relinked.len(), 1);
    assert_eq!(
        body(&store, &doc).unwrap(),
        "((JD-1/AMD01)), ((JD-1/AMD02)) and ((JD-1/AMD01#AMD01-REQ-01))\n"
    );
    assert_eq!(
        body(&store, &links).unwrap(),
        "((JD-1/AMD01)) and ((JD-1/amendments/01-round-1))\n"
    );

    // The number changes: the short form becomes the path.
    store
        .rename_file_with(
            &actor(),
            &doc,
            "amendments/01-round-1",
            "amendments/03-round-1",
            None,
            relinking(),
        )
        .unwrap();
    assert_eq!(
        body(&store, &doc).unwrap(),
        "((JD-1/amendments/03-round-1)), ((JD-1/AMD02)) and \
         ((JD-1/amendments/03-round-1#AMD01-REQ-01))\n"
    );
    assert_eq!(
        body(&store, &links).unwrap(),
        "((JD-1/amendments/03-round-1)) and ((JD-1/amendments/03-round-1))\n"
    );

    // Two files with the number: the short form names neither any more.
    add_file(&mut store, &links, "x", "((JD-1/AMD02))\n").unwrap();
    store
        .rename_file_with(
            &actor(),
            &doc,
            "amendments/02-more",
            "amendments/03-more",
            None,
            relinking(),
        )
        .unwrap();
    assert_eq!(
        file_body(&store, &links, "x").unwrap(),
        "((JD-1/amendments/03-more))\n"
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn a_new_path_is_written_so_the_link_reads_it() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let doc = backlog(
        &mut store,
        "notes",
        "((JD-1/notes)) and ((JD-1/Notes))\n",
        &[("notes", "Old.\n")],
    )
    .unwrap();
    let mut rename = |from: &str, to: &str| {
        store
            .rename_file_with(&actor(), &doc, from, to, None, relinking())
            .map(|_| body(&store, &doc).unwrap())
    };
    // Only the case.
    assert_eq!(
        rename("notes", "Notes").unwrap(),
        "((JD-1/Notes)) and ((JD-1/Notes))\n"
    );
    // Characters Markdown would read are escaped.
    assert_eq!(
        rename("Notes", "a_b").unwrap(),
        "((JD-1/a_b)) and ((JD-1/a_b))\n"
    );
    assert_eq!(
        rename("a_b", "_draft_").unwrap(),
        "((JD-1/\\_draft\\_)) and ((JD-1/\\_draft\\_))\n"
    );
    assert_eq!(
        rename("_draft_", "x (final)").unwrap(),
        "((JD-1/x (final))) and ((JD-1/x (final)))\n"
    );
    // A path no quick link can hold is refused.
    let err = rename("x (final)", "a)) b").unwrap_err();
    assert!(
        matches!(
            err,
            Error::Invalid {
                field: "rewrite_links",
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(store.get(&doc, None).unwrap().document.revision, 6);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn an_oversize_quick_link_rewrite_is_refused_and_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let mut config = Config::default();
    config.server.max_document_bytes = 700;
    let mut store = open_with(dir.path(), &config).unwrap();
    let many = "((JD-1/a)) ".repeat(30);
    let doc = backlog(&mut store, "notes", "Main.\n", &[("a", "A.\n")]).unwrap();
    let small = create(&mut store, "joedocs", "Small", "((JD-1/a))\n").unwrap();
    let big = create(&mut store, "joedocs", "Big", &many).unwrap();
    let ids = [doc.as_str(), &small, &big];
    let before = state(dir.path(), &store, &ids).unwrap();
    let refused = |named: &str, store: &mut Store| {
        let err = store
            .rename_file_with(
                &actor(),
                "JD-1",
                "a",
                "a-much-longer-name",
                None,
                relinking(),
            )
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Invalid {
                    field: "rewrite_links",
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(err.to_string().contains(named), "{err}");
    };
    refused(&big, &mut store);
    assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);

    // Its own text: another file of it, or the file itself.
    store.archive(&actor(), &big, "big").unwrap();
    add_file(&mut store, &doc, "b", &many).unwrap();
    refused("JD-1", &mut store);
    store.archive_file(&actor(), &doc, "b", None, None).unwrap();
    store
        .update_file(&actor(), &doc, "a", &many, &Fields::new(), None, None)
        .unwrap();
    let before = state(dir.path(), &store, &[&doc, &small]).unwrap();
    refused("JD-1", &mut store);
    assert_eq!(state(dir.path(), &store, &[&doc, &small]).unwrap(), before);
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn a_hand_edited_file_with_quick_links_is_refused_and_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let doc = backlog(&mut store, "notes", "Main.\n", &[("a", "A.\n")]).unwrap();
    let notes = create_typed(&mut store, "joedocs", "notes", "Notes", "Main.\n", true).unwrap();
    add_file(&mut store, &notes, "links", "((JD-1/a))\n").unwrap();
    add_file(&mut store, &notes, "edited", "No link.\n").unwrap();
    // Any file of a linking document, as for a title rename.
    let path = paths(dir.path()).home.join("joedocs/notes/Notes/edited.md");
    let edited = format!("{}hand edit\n", fs::read_to_string(&path).unwrap());
    fs::write(&path, &edited).unwrap();
    let before = state(dir.path(), &store, &[&doc, &notes]).unwrap();

    let err = store
        .rename_file_with(&actor(), &doc, "a", "b", None, relinking())
        .unwrap_err();
    assert!(
        matches!(err, Error::Integrity { ref id, .. } if *id == notes),
        "{err:?}"
    );
    assert_eq!(state(dir.path(), &store, &[&doc, &notes]).unwrap(), before);
}

const FILE_MOVED: &str = "See ((JD-5/items/new)), ((JD-5/items/new#In scope)) and\n\
                          ((JD-5/items/new)), **((JD-5/items/new#a (b)))**.\n\n\
                          Not ((JD-1r2/items/old)), `((JD-1/items/old))`,\n\
                          ((JD-1/items/other)), ((JD-1)), JD-1 nor\n\n\
                          ```\n((JD-1/items/old))\n```\n";

/// [`linked_backlog`], and `Done` of type `notes` in `project`, whose main
/// file and one other file link to JD-1's `items/old`.
fn linked_target(store: &mut Store, project: &str) -> Result<([String; 4], String), Error> {
    let documents = linked_backlog(store)?;
    let target = create_typed(
        store,
        project,
        "notes",
        "Done",
        "Done ((JD-1/items/old)).\n",
        true,
    )?;
    add_file(store, &target, "log", "((JD-1/items/old#x))\n")?;
    add_file(store, &target, "still", "No link.\n")?;
    Ok((documents, target))
}

/// Each file of `id` and the document revision that last changed it.
fn file_revisions(store: &Store, id: &str) -> TestResult<Vec<(String, u64)>> {
    let files = store.list_files(id, None)?;
    Ok(files.into_iter().map(|f| (f.file, f.revision)).collect())
}

#[test]
fn quick_links_to_a_moved_file_are_rewritten_right_after_the_move() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let ([doc, notes, quiet, other_project], target) =
        linked_target(&mut store, "joedocs").unwrap();
    assert_eq!((doc.as_str(), target.as_str()), ("JD-1", "JD-5"));
    let commits = git(dir.path()).log().unwrap().len();

    let new = Some("items/new");
    let moved = store
        .move_file_with(&actor(), &doc, "items/old", &target, new, moving())
        .unwrap();
    assert_eq!((moved.source_revision, moved.target_revision), (6, 5));
    let relinked = |id: &str, revision| Relinked {
        document_id: id.to_owned(),
        revision,
    };
    assert_eq!(
        moved.relinked,
        [relinked(&doc, 6), relinked(&target, 5), relinked(&notes, 4)]
    );

    // The moved file in the move's revision of the target, and the other
    // files of both documents in a `relink` revision of each after it.
    assert_eq!(body(&store, &doc).unwrap(), "Main ((JD-5/items/new)).\n");
    assert_eq!(file_body(&store, &doc, "items/other").unwrap(), FILE_MOVED);
    assert_eq!(
        file_body(&store, &target, "items/new").unwrap(),
        "Self ((JD-5/items/new#Here)).\n"
    );
    assert_eq!(body(&store, &target).unwrap(), "Done ((JD-5/items/new)).\n");
    assert_eq!(
        file_body(&store, &target, "log").unwrap(),
        "((JD-5/items/new#x))\n"
    );
    let named = |files: &[(&str, u64)]| -> Vec<(String, u64)> {
        files.iter().map(|(f, r)| ((*f).to_owned(), *r)).collect()
    };
    assert_eq!(
        file_revisions(&store, &doc).unwrap(),
        named(&[("Backlog", 6), ("items/none", 4), ("items/other", 6)])
    );
    assert_eq!(
        file_revisions(&store, &target).unwrap(),
        named(&[("Done", 5), ("items/new", 4), ("log", 5), ("still", 3)])
    );
    // Another document has the `relink` revision only.
    assert_eq!(body(&store, &notes).unwrap(), FILE_MOVED);
    let latest = |id: &str, n: u64| -> Vec<(u64, String, String)> {
        let history = store.history(id, 1, n).unwrap().revisions.into_iter();
        history.map(|r| (r.revision, r.action, r.summary)).collect()
    };
    let relink = |n: u64| {
        let summary = "Rewrite links to a file moved from JD-1";
        (n, "relink".to_owned(), summary.to_owned())
    };
    let move_file = |n: u64| {
        let summary = "Move a file of JD-1 to JD-5: items/old → items/new";
        (n, "move_file".to_owned(), summary.to_owned())
    };
    assert_eq!(latest(&doc, 2), [relink(6), move_file(5)]);
    assert_eq!(latest(&target, 2), [relink(5), move_file(4)]);
    assert_eq!(latest(&notes, 1), [relink(4)]);
    for id in [&quiet, &other_project] {
        assert_eq!(store.get(id, None).unwrap().document.revision, 1, "{id}");
    }

    // The move is a commit 0.7.6 can read: two paths, and no other
    // document. A second one holds every other rewritten file.
    let log = git(dir.path()).log().unwrap();
    assert_eq!(log.len(), commits + 2);
    let (commit, links) = (&log[commits], &log[commits + 1]);
    assert_eq!(
        commit.subject,
        "Move a file of JD-1 to JD-5: items/old → items/new"
    );
    assert_eq!(commit.changes.len(), 2, "{:?}", commit.changes);
    assert_eq!(trailers(commit, "JoeDocs-Revision"), ["5"]);
    assert_eq!(trailers(commit, "JoeDocs-Target-Revision"), ["4"]);
    assert_eq!(trailers(commit, "JoeDocs-File"), ["items/old.md"]);
    assert_eq!(trailers(commit, "JoeDocs-Relinked"), Vec::<String>::new());
    assert_eq!(links.subject, "Rewrite links to a file moved from JD-1");
    assert_eq!((&links.author, links.at), (&commit.author, commit.at));
    assert_eq!(trailers(links, "JoeDocs-Document"), ["JD-1"]);
    assert_eq!(trailers(links, "JoeDocs-Revision"), ["6"]);
    assert_eq!(trailers(links, "JoeDocs-Action"), ["relink"]);
    assert_eq!(
        trailers(links, "JoeDocs-Client"),
        trailers(commit, "JoeDocs-Client")
    );
    assert_eq!(
        trailers(links, "JoeDocs-File"),
        ["Backlog.md", "items/other.md"]
    );
    assert_eq!(trailers(links, "JoeDocs-Relinked"), ["JD-5 5", "JD-2 4"]);
    assert_eq!(
        trailers(links, "JoeDocs-Relinked-File"),
        [
            "JD-5 Done.md",
            "JD-5 log.md",
            "JD-2 Notes.md",
            "JD-2 deep/one.md",
        ]
    );
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn without_the_option_a_move_changes_no_link() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let ([doc, notes, ..], target) = linked_target(&mut store, "joedocs").unwrap();
    let moved = store
        .move_file(&actor(), &doc, "items/old", &target, None)
        .unwrap();
    assert_eq!(moved.relinked, []);
    assert_eq!(body(&store, &doc).unwrap(), "Main ((JD-1/items/old)).\n");
    assert_eq!(body(&store, &target).unwrap(), "Done ((JD-1/items/old)).\n");
    assert_eq!(
        file_body(&store, &target, "items/old").unwrap(),
        "Self ((JD-1/items/old#Here)).\n"
    );
    assert_eq!(body(&store, &notes).unwrap(), FILE_LINKS);
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-Relinked"), Vec::<String>::new());
}

#[test]
fn a_move_that_changes_no_other_file_is_one_commit() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let files = [("a", "A.\n"), ("b", "Self ((JD-1/b)).\n")];
    let doc = backlog(&mut store, "notes", "Main.\n", &files).unwrap();
    let target = create_typed(&mut store, "joedocs", "notes", "Done", "Done.\n", true).unwrap();
    let moved = store
        .move_file_with(&actor(), &doc, "a", &target, None, moving())
        .unwrap();
    assert_eq!(moved.relinked, []);
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-Action"), ["move_file"]);

    // Only its own text links to it: part of the move.
    let moved = store
        .move_file_with(&actor(), &doc, "b", &target, None, moving())
        .unwrap();
    assert_eq!((moved.source_revision, moved.target_revision), (5, 3));
    let own = Relinked {
        document_id: target.clone(),
        revision: 3,
    };
    assert_eq!(moved.relinked, [own]);
    assert_eq!(
        file_body(&store, &target, "b").unwrap(),
        "Self ((JD-2/b)).\n"
    );
    let commit = last_commit(dir.path()).unwrap();
    assert_eq!(trailers(&commit, "JoeDocs-Action"), ["move_file"]);
    assert_eq!(trailers(&commit, "JoeDocs-Relinked"), Vec::<String>::new());
}

/// A short form names a file of its document, so after a move it always
/// becomes the new path, even when the number is the same there.
#[test]
fn a_short_form_of_a_moved_file_becomes_its_path() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let doc = backlog(
        &mut store,
        "plans",
        "((JD-1/AMD01#Scope)) and ((JD-1/AMD02))\n",
        &[
            ("amendments/01-review", "First.\n"),
            ("amendments/02-more", "Second.\n"),
        ],
    )
    .unwrap();
    let target = create_typed(&mut store, "joedocs", "plans", "Next", "Next.\n", true).unwrap();
    let file = "amendments/01-review";
    let moved = store
        .move_file_with(&actor(), &doc, file, &target, None, moving())
        .unwrap();
    assert_eq!(moved.relinked.len(), 1);
    assert_eq!(
        body(&store, &doc).unwrap(),
        "((JD-2/amendments/01-review#Scope)) and ((JD-1/AMD02))\n"
    );
}

/// The links rewritten are those of the project the file leaves, as for a
/// rename: a target in another project keeps its own as they are.
#[test]
fn a_move_to_another_project_rewrites_the_links_of_the_project_it_leaves() {
    let dir = TempDir::new().unwrap();
    let mut store = open(dir.path()).unwrap();
    let ([doc, notes, _, infra], target) = linked_target(&mut store, "infra").unwrap();
    assert_eq!(target, "IN-2");
    let moved = store
        .move_file_with(&actor(), &doc, "items/old", &target, None, moving())
        .unwrap();
    let ids: Vec<&str> = moved
        .relinked
        .iter()
        .map(|r| r.document_id.as_str())
        .collect();
    assert_eq!(ids, [doc.as_str(), &target, &notes], "its own text moved");
    assert_eq!(body(&store, &doc).unwrap(), "Main ((IN-2/items/old)).\n");
    assert_eq!(
        file_body(&store, &notes, "deep/one").unwrap(),
        "((IN-2/items/old))\n"
    );
    assert_eq!(
        file_body(&store, &target, "items/old").unwrap(),
        "Self ((IN-2/items/old#Here)).\n"
    );
    assert_eq!(body(&store, &target).unwrap(), "Done ((JD-1/items/old)).\n");
    assert_eq!(body(&store, &infra).unwrap(), "((JD-1/items/old))\n");
    assert_eq!(legacy_problems(&store.check().unwrap()), 0);
}

#[test]
fn a_move_that_cannot_rewrite_every_link_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let mut config = Config::default();
    config.server.max_document_bytes = 700;
    let mut store = open_with(dir.path(), &config).unwrap();
    let many = "((JD-1/a)) ".repeat(30);
    let doc = backlog(&mut store, "notes", "Main.\n", &[("a", "A.\n")]).unwrap();
    let target = create_typed(&mut store, "joedocs", "notes", "Done", "Done.\n", true).unwrap();
    let notes = create_typed(&mut store, "joedocs", "notes", "Notes", &many, true).unwrap();
    add_file(&mut store, &notes, "edited", "No link.\n").unwrap();
    let ids = [doc.as_str(), &target, &notes];
    let refused = |file: &str, new: &str, store: &mut Store| {
        store
            .move_file_with(&actor(), "JD-1", file, "JD-2", Some(new), moving())
            .unwrap_err()
    };
    // Too large in another document, then in the moved file itself.
    let before = state(dir.path(), &store, &ids).unwrap();
    let err = refused("a", "a-much-longer-name", &mut store);
    assert!(
        err.to_string().contains(&format!("the links in {notes}")),
        "{err}"
    );
    assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);
    add_file(&mut store, &doc, "b", &many.replace("/a", "/b")).unwrap();
    let before = state(dir.path(), &store, &ids).unwrap();
    let err = refused("b", "a-much-longer-name", &mut store);
    assert!(
        matches!(
            err,
            Error::Invalid {
                field: "rewrite_links",
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);

    // A linking document with a file changed by hand.
    let path = paths(dir.path()).home.join("joedocs/notes/Notes/edited.md");
    let edited = format!("{}hand edit\n", fs::read_to_string(&path).unwrap());
    fs::write(&path, &edited).unwrap();
    let before = state(dir.path(), &store, &ids).unwrap();
    let err = refused("a", "z", &mut store);
    assert!(
        matches!(err, Error::Integrity { ref id, .. } if *id == notes),
        "{err:?}"
    );
    assert_eq!(state(dir.path(), &store, &ids).unwrap(), before);
}

/// The problems `check` finds besides the single-file documents this
/// test's store has, as a store from before 0.7.0 does: the upgrade
/// converts them (JD-124 REQ-12), and `check` names any left.
fn legacy_problems(report: &joedocs::store::CheckReport) -> usize {
    report.problems() - report.single_file.len()
}
