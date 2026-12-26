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
    Actor, CommentsRequest, Error, NewComment, NewDocument, NewFile, Paths, Relinked,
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

/// The problems `check` finds besides the single-file documents this
/// test's store has, as a store from before 0.7.0 does: the upgrade
/// converts them (JD-124 REQ-12), and `check` names any left.
fn legacy_problems(report: &joedocs::store::CheckReport) -> usize {
    report.problems() - report.single_file.len()
}
