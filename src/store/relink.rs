//! Rewriting links (`rename_document` and `document move-file` with
//! `rewrite_links`): the wiki links to a renamed document in every live
//! file of every other live document of its project whose `[[Old title]]`
//! resolves to it, and the quick links to a renamed or moved file (JD-164
//! D-19) in every live file of every live document of its project, its own
//! included. A rename and its rewrites are one history commit; each other
//! document gets a `relink` revision, named by a [`RELINKED_TRAILER`] (and,
//! for a multi-file document, a [`RELINKED_FILE_TRAILER`] per file). A
//! renamed file's own document is rewritten in its rename revision, its
//! files named by `JoeDocs-File` trailers as any other change of them.
//!
//! A move's rewrites are a commit of their own, [`moved_commit`], recorded
//! together with the move's, since a version before 0.7.7 reads a move only
//! when it changes the moved file and nothing else (JD-164 AMD02-D-02).
//! Every document rewritten gets a `relink` revision there, the two of the
//! move included.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;

use super::documents::{
    Action, Changed, FILE_TRAILER, FileTouch, integrity, read_verified, write_revision,
};
use super::file_changes::{FileDraft, bump, render, save, verify_all};
use super::files::{FileMatch, LinkFiles, live_paths, main_stem, read_verified_file, vault_path};
use super::journal::Journal;
use super::{Actor, Error, Settings};
use crate::db::{self, Connection, DocumentRow, FileChange, FileRow, RevisionFileRow, RevisionRow};
use crate::document::front_matter::{self, Fields};
use crate::document::keys::KeyList;
use crate::document::links::{file_links, replace_ranges, wiki_pages};
use crate::history::Commit;

/// The trailer naming each document a rename rewrote links in, with its
/// new revision: `JoeDocs-Relinked: JD-7 3`.
pub(super) const RELINKED_TRAILER: &str = "JoeDocs-Relinked";

/// The trailer naming each rewritten file of a multi-file document, its
/// main file included: `JoeDocs-Relinked-File: JD-7 items/one.md`.
pub(super) const RELINKED_FILE_TRAILER: &str = "JoeDocs-Relinked-File";

/// How [`super::Store::rename_with`] and [`super::Store::rename_file_with`]
/// rename.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenameOptions {
    /// Rewrite the wiki links to the old title in the project's other live
    /// documents, or the quick links to the file in all of them.
    pub rewrite_links: bool,
}

/// A document whose links a rename or a move rewrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relinked {
    /// Its ID.
    pub document_id: String,
    /// Its new revision.
    pub revision: u64,
}

/// What [`super::Store::rename_with`] or [`super::Store::rename_file_with`]
/// did.
#[derive(Debug, Clone, PartialEq)]
pub struct Renamed {
    /// The renamed document, or the document of the renamed file.
    pub changed: Changed,
    /// The other documents whose links were rewritten, in document order;
    /// empty without `rewrite_links` or when no link was found.
    pub relinked: Vec<Relinked>,
}

/// The summary of a `relink` revision, by a rename.
pub(super) fn relink_summary(renamed: &str) -> String {
    format!("Rewrite links to renamed {renamed}")
}

/// A document with links to rewrite, read and checked before anything is
/// written.
pub(super) struct Plan {
    pub(super) row: DocumentRow,
    /// The main file's front matter and new body, when it has links.
    pub(super) main: Option<(Fields, String)>,
    /// The sub-files with links, with their new drafts, by path.
    pub(super) files: Vec<(FileRow, FileDraft)>,
}

impl Plan {
    /// A new revision of `row` that rewrites nothing.
    pub(super) fn nothing(row: DocumentRow) -> Self {
        Self {
            row,
            main: None,
            files: Vec::new(),
        }
    }
}

/// One rewritten document, for the commit.
pub(super) struct Written {
    /// Its row at the new revision.
    pub(super) row: DocumentRow,
    /// For a multi-file document, the files rewritten.
    pub(super) files: Vec<FileTouch>,
    /// The vault paths written.
    pub(super) vaults: Vec<String>,
}

/// Finds the links to `renamed` (still under its old title) that a rename
/// to `new_title` rewrites, and checks every file of each document that
/// has one against the index. Changes nothing.
///
/// Candidates come from the search index (the old title's words in a row)
/// and from the links table, which has the links a comment inside the title
/// hides from it; each is then parsed as the web interface parses it, and a
/// link counts when its page is the old title and resolves to `renamed`.
///
/// # Errors
///
/// [`Error::Invalid`] on `rewrite_links` for such a link with a comment
/// inside the title.
pub(super) fn plan(
    conn: &Connection,
    home: &Path,
    renamed: &DocumentRow,
    new_title: &str,
) -> Result<Vec<Plan>, Error> {
    let old = renamed.title.as_str();
    let words: Vec<&str> = old
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut candidates = Candidates::new();
    let mentioning = db::files_mentioning(conn, renamed.project_id, &renamed.id, &words)?;
    let linking = db::files_wiki_linking(conn, renamed.project_id, &renamed.id, old)?;
    for (id, file) in mentioning.into_iter().chain(linking) {
        candidates.entry(id).or_default().push(file);
    }
    for files in candidates.values_mut() {
        files.sort();
        files.dedup();
    }
    let mut resolves: HashMap<String, bool> = HashMap::new();
    let mut links_here = |page: &str| -> Result<bool, Error> {
        // `find_by_title` compares titles with SQLite's NOCASE (ASCII).
        if !page.eq_ignore_ascii_case(old) {
            return Ok(false);
        }
        if let Some(known) = resolves.get(page) {
            return Ok(*known);
        }
        let found = db::find_by_title(conn, &renamed.project, page)?.as_deref()
            == Some(renamed.id.as_str());
        resolves.insert(page.to_owned(), found);
        Ok(found)
    };
    let mut plans = plans_of(conn, home, candidates, &mut |holder, body| {
        rewrite(holder, body, new_title, &mut links_here)
    })?;
    plans.sort_by_key(|plan| plan.row.seq);
    Ok(plans)
}

/// The refusal for a link in the file `holder` whose name has a comment
/// inside: a new name would delete the comment, and the old one left there
/// would no longer lead anywhere (JD-168 AMD02-D-04).
fn comment_inside(holder: &str) -> Error {
    Error::invalid(
        "rewrite_links",
        format!(
            "a link in {holder} has a comment inside the name to rewrite: take the comment out of the link, or rename or move without rewrite_links"
        ),
    )
}

/// Documents and their files (`None`: the main file) that may hold links to
/// rewrite.
type Candidates = IndexMap<String, Vec<Option<String>>>;

/// The plan for each of `candidates` that `rewrite` (given a file, as `JD-1`
/// or `JD-1/items/x`, and its body) gives a new body in one of its files,
/// with every file of it checked against the index. Changes nothing.
fn plans_of(
    conn: &Connection,
    home: &Path,
    candidates: Candidates,
    rewrite: &mut impl FnMut(&str, &str) -> Result<Option<String>, Error>,
) -> Result<Vec<Plan>, Error> {
    let mut plans = Vec::new();
    for (id, files) in candidates {
        let row = db::get_document(conn, &id)?.ok_or_else(|| Error::NotFound(id.clone()))?;
        let live = if row.multifile {
            db::live_files(conn, &row.id)?
        } else {
            Vec::new()
        };
        let mut plan = Plan::nothing(row);
        for file in files {
            match file {
                None => {
                    let text = read_verified(home, &plan.row)?;
                    let parsed = front_matter::parse(&text).map_err(|_| integrity(&plan.row))?;
                    if let Some(body) = rewrite(&id, parsed.body)? {
                        super::legacy_keys::refuse_main(&plan.row, &parsed.fields)?;
                        plan.main = Some((front_matter::extras(&parsed.fields), body));
                    }
                }
                Some(path) => {
                    let Some(file) = live.iter().find(|f| f.path == path) else {
                        continue;
                    };
                    let text = read_verified_file(home, &plan.row, file)?;
                    let mut draft = FileDraft::of(&text).ok_or_else(|| integrity(&plan.row))?;
                    if let Some(body) = rewrite(&format!("{id}/{path}"), &draft.body)? {
                        super::legacy_keys::refuse_file(&plan.row, &file.path, &draft.extra)?;
                        draft.body = body;
                        plan.files.push((file.clone(), draft));
                    }
                }
            }
        }
        if plan.main.is_none() && plan.files.is_empty() {
            continue;
        }
        // Nothing is written over a file someone changed by hand.
        if plan.row.multifile {
            verify_all(conn, home, &plan.row, &live)?;
        } else {
            read_verified(home, &plan.row)?;
        }
        plans.push(plan);
    }
    Ok(plans)
}

/// A renamed or moved sub-file, for the quick links that name it (JD-164
/// D-19).
pub(super) struct RenamedFile {
    /// The document and path that name it before, and after.
    id: String,
    old: String,
    new_id: String,
    new: String,
    /// The document's files before the rename and after it, as quick links
    /// resolve a path against them; `None` after a move, when no path in
    /// the document names the file.
    before: LinkFiles,
    after: Option<LinkFiles>,
    /// The key list with the short forms, when it could be read.
    keys: Option<Arc<KeyList>>,
}

impl RenamedFile {
    /// The file at `old` of `row`, whose live files (before the rename) are
    /// `live`, renamed to `new`.
    pub(super) fn new(
        row: &DocumentRow,
        live: &[FileRow],
        (old, new): (&str, &str),
        keys: Option<Arc<KeyList>>,
    ) -> Self {
        let mut files: Vec<String> = live_paths(live)
            .map(|path| if path == old { new } else { path })
            .map(str::to_owned)
            .collect();
        files.sort();
        let moved = Self::moved(row, live, old, (&row.id, new), keys);
        Self {
            after: Some(LinkFiles {
                files,
                ..moved.before.clone()
            }),
            ..moved
        }
    }

    /// The file at `old` of `row`, whose live files (before the move) are
    /// `live`, moved to document `to` as `new`.
    pub(super) fn moved(
        row: &DocumentRow,
        live: &[FileRow],
        old: &str,
        (to, new): (&str, &str),
        keys: Option<Arc<KeyList>>,
    ) -> Self {
        let mut files: Vec<String> = live_paths(live).map(str::to_owned).collect();
        files.sort();
        Self {
            id: row.id.clone(),
            old: old.to_owned(),
            new_id: to.to_owned(),
            new: new.to_owned(),
            before: LinkFiles {
                main: main_stem(row).to_owned(),
                files,
                doc_type: row.doc_type.clone(),
                ..LinkFiles::default()
            },
            after: None,
            keys,
        }
    }

    /// Whether a quick link's `path` names the file, resolved as the web
    /// interface resolves it, and must change: always after a move; after a
    /// rename one that writes the file's path, and a short form only when it
    /// no longer names the file.
    fn is_named(&self, path: &str) -> bool {
        let names = |files: &LinkFiles, file: &str| matches!(files.find(path, || self.keys.clone()), FileMatch::Found(f) if f == file);
        if path.eq_ignore_ascii_case(&self.before.main) || !names(&self.before, &self.old) {
            return false;
        }
        self.after.as_ref().is_none_or(|after| {
            path != self.new && (path.eq_ignore_ascii_case(&self.old) || !names(after, &self.new))
        })
    }

    /// `body`, of the file `holder` (`JD-1` or `JD-1/items/x`), with each
    /// quick link that names the file given its new document and path, or
    /// `None` when none does. A heading in a link stays.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] on `rewrite_links` when a link cannot write the
    /// new path, or has a comment inside the one it writes.
    pub(super) fn rewrite(&self, holder: &str, body: &str) -> Result<Option<String>, Error> {
        let mut links: Vec<(String, String)> = Vec::new();
        let mut ranges = Vec::new();
        for link in file_links(body) {
            if link.id == self.id && self.is_named(&link.path) {
                ranges.push(link.at.ok_or_else(|| comment_inside(holder))?);
                links.push((self.new_id.clone(), self.new.clone()));
            } else {
                links.push((link.id, link.path));
            }
        }
        if ranges.is_empty() {
            return Ok(None);
        }
        // Markdown may read a character of the new path as formatting:
        // then it is escaped, and the links are read back to be sure.
        for path in [self.new.clone(), escaped(&self.new)] {
            let text = replace_ranges(body, &ranges, &format!("{}/{path}", self.new_id));
            let read = file_links(&text).into_iter().map(|l| (l.id, l.path));
            if read.eq(links.iter().cloned()) {
                return Ok(Some(text));
            }
        }
        Err(Error::invalid(
            "rewrite_links",
            format!(
                "a quick link in {holder} cannot name the new path {}: choose another path, or leave the links as they are",
                self.new
            ),
        ))
    }
}

/// `path` with a backslash before each character Markdown could read as
/// formatting or an entity in it.
fn escaped(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '_' | '`' | '~' | '&') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Finds the quick links to `file`, renamed in or moved out of a document
/// of project `project_id`, that the change rewrites, and checks every file
/// of each document that has one against the index. Changes nothing.
/// Returns the plan of each document, without the file itself (the caller
/// has its text); [`own_plan`] takes out one the caller writes itself.
///
/// Candidates come from the links table; each is then parsed and resolved
/// as the web interface does.
pub(super) fn plan_file(
    conn: &Connection,
    home: &Path,
    project_id: i64,
    file: &RenamedFile,
) -> Result<Vec<Plan>, Error> {
    let mut candidates = Candidates::new();
    for (id, path) in db::files_quick_linking(conn, project_id, &file.id)? {
        if id == file.id && path.as_ref() == Some(&file.old) {
            continue;
        }
        candidates.entry(id).or_default().push(path);
    }
    plans_of(conn, home, candidates, &mut |id, body| {
        file.rewrite(id, body)
    })
}

/// Takes the plan of `row` out of `plans`, or one that rewrites nothing.
pub(super) fn own_plan(plans: &mut Vec<Plan>, row: DocumentRow) -> Plan {
    match plans.iter().position(|plan| plan.row.id == row.id) {
        Some(at) => plans.remove(at),
        None => Plan::nothing(row),
    }
}

/// `plans` with those of `moved`, the documents of a move at its revisions,
/// first and in that order, to be written on top of the move.
pub(super) fn after_move(mut plans: Vec<Plan>, moved: [&DocumentRow; 2]) -> Vec<Plan> {
    let own = |plan: &Plan| moved.iter().position(|row| row.id == plan.row.id);
    for plan in &mut plans {
        if let Some(at) = own(plan) {
            plan.row.clone_from(moved[at]);
        }
    }
    plans.sort_by_key(|plan| own(plan).unwrap_or(moved.len()));
    plans
}

/// The commit of `rewritten`, the documents a file's move out of `source`
/// rewrote links in, to follow the move's own: a `relink` of the first,
/// which names the others as a rename does. Its subject is the summary of
/// each. `None` when there are none.
pub(super) fn moved_commit(
    source: &str,
    rewritten: &[Written],
    actor: &Actor,
    at: jiff::Timestamp,
) -> Option<(Commit, String)> {
    let (first, others) = rewritten.split_first()?;
    let subject = format!("Rewrite links to a file moved from {source}");
    let mut message = format!(
        "{subject}\n\nJoeDocs-Document: {}\nJoeDocs-Revision: {}\nJoeDocs-Action: {}\nJoeDocs-Client: {}\n",
        first.row.id,
        first.row.revision,
        Action::Relink.name(),
        actor.client(),
    );
    for touch in &first.files {
        let _ = writeln!(message, "{FILE_TRAILER}: {}.md", touch.path);
    }
    write_trailers(&mut message, others);
    let paths = rewritten.iter().flat_map(|w| w.vaults.iter().cloned());
    let commit = Commit {
        paths: paths.collect(),
        author: actor.name().to_owned(),
        at,
        message,
    };
    Some((commit, subject))
}

/// `body`, of the file `holder`, with the page of each link `links_here`
/// accepts set to `new_title`, or `None` when it accepts none.
///
/// # Errors
///
/// [`Error::Invalid`] on `rewrite_links` when one it accepts has a comment
/// inside its page.
fn rewrite(
    holder: &str,
    body: &str,
    new_title: &str,
    links_here: &mut impl FnMut(&str) -> Result<bool, Error>,
) -> Result<Option<String>, Error> {
    let mut ranges = Vec::new();
    for link in wiki_pages(body) {
        if links_here(&link.page)? {
            ranges.push(link.at.ok_or_else(|| comment_inside(holder))?);
        }
    }
    Ok((!ranges.is_empty()).then(|| replace_ranges(body, &ranges, new_title)))
}

/// Writes each planned document at a new revision by `actor` at `now`:
/// its rewritten files, their index rows and search entries. The returned
/// journal undoes the file writes if it is dropped before the commit.
///
/// # Errors
///
/// A rewritten file over `server.max_document_bytes` is
/// [`Error::Invalid`] on `rewrite_links`, naming the document.
pub(super) fn write(
    conn: &Connection,
    home: &Path,
    settings: &Settings,
    actor: &Actor,
    now: &str,
    plans: Vec<Plan>,
) -> Result<(Journal, Vec<Written>), Error> {
    write_for(conn, home, settings, (actor, now), plans, REWRITING)
}

/// [`write`], for other many-document changes: `(field, doing)` name the
/// argument and the work in the too-large error.
///
/// # Errors
///
/// A rewritten file over `server.max_document_bytes` is
/// [`Error::Invalid`] on `field`, naming the document.
pub(super) fn write_for(
    conn: &Connection,
    home: &Path,
    settings: &Settings,
    (actor, now): (&Actor, &str),
    plans: Vec<Plan>,
    (field, doing): (&'static str, &str),
) -> Result<(Journal, Vec<Written>), Error> {
    let mut journal = Journal::default();
    let mut written = Vec::with_capacity(plans.len());
    for plan in plans {
        let (wrote, one) = write_plan(conn, home, settings, (actor, now), plan, (field, doing))?;
        journal = journal.then(wrote);
        written.push(one);
    }
    Ok((journal, written))
}

/// The argument and the work named when a rewritten file is too large.
pub(super) const REWRITING: (&str, &str) = ("rewrite_links", "rewriting the links in");

/// A too-large file of document `id`, as [`Error::Invalid`] on `field`.
pub(super) fn too_large(id: &str, (field, doing): (&'static str, &str), error: Error) -> Error {
    match error {
        Error::TooLarge { size, limit } => Error::invalid(
            field,
            format!(
                "{doing} {id} would make a file {size} bytes, over the limit of {limit} (server.max_document_bytes)"
            ),
        ),
        other => other,
    }
}

/// Writes one planned document at a new revision, as [`write_for`] does. A
/// plan that rewrites nothing only moves the document to the revision.
///
/// # Errors
///
/// As [`write_for`].
pub(super) fn write_plan(
    conn: &Connection,
    home: &Path,
    settings: &Settings,
    (actor, now): (&Actor, &str),
    plan: Plan,
    doing: (&'static str, &str),
) -> Result<(Journal, Written), Error> {
    let Plan {
        mut row,
        main,
        files,
    } = plan;
    let id = row.id.clone();
    let too_large = |error: Error| too_large(&id, doing, error);
    let mut journal = Journal::default();
    let mut touches = Vec::new();
    let mut vaults = Vec::new();
    if let Some((extra, body)) = main {
        row.revision += 1;
        row.main_revision = row.revision;
        now.clone_into(&mut row.updated_at);
        actor.name().clone_into(&mut row.updated_by);
        actor.client().clone_into(&mut row.client);
        let path = row.path.clone();
        let (new_row, _, main_journal) = write_revision(
            conn,
            home,
            settings,
            row,
            &extra,
            &body,
            Some(&path),
            actor.key_id(),
        )
        .map_err(too_large)?;
        row = new_row;
        journal = journal.then(main_journal);
        vaults.push(path);
        if row.multifile {
            touches.push(FileTouch {
                path: main_stem(&row).to_owned(),
                main: true,
                change: FileChange::Modified,
                from: None,
            });
        }
    } else {
        bump(conn, &mut row, actor, now)?;
    }
    for (mut file, draft) in files {
        let text = render(&row, &file, actor, now, &draft, settings).map_err(too_large)?;
        save(conn, &row, actor, &mut file, &text)?;
        let vault = vault_path(&row, &file.path);
        journal.write(&home.join(&vault), text.as_bytes())?;
        touches.push(FileTouch {
            path: file.path,
            main: false,
            change: FileChange::Modified,
            from: None,
        });
        vaults.push(vault);
    }
    let written = Written {
        row,
        files: touches,
        vaults,
    };
    Ok((journal, written))
}

/// Adds the trailers naming each rewritten document and file to a commit
/// message.
pub(super) fn write_trailers(message: &mut String, relinked: &[Written]) {
    for written in relinked {
        let id = &written.row.id;
        let _ = writeln!(message, "{RELINKED_TRAILER}: {id} {}", written.row.revision);
        for touch in &written.files {
            let _ = writeln!(message, "{RELINKED_FILE_TRAILER}: {id} {}.md", touch.path);
        }
    }
}

/// Records the `relink` revision of each rewritten document, in commit
/// `commit_id`, with `summary`.
pub(super) fn record(
    conn: &Connection,
    relinked: &[Written],
    commit_id: &str,
    actor: &Actor,
    summary: &str,
) -> Result<(), Error> {
    for written in relinked {
        let row = &written.row;
        db::insert_revision(
            conn,
            &RevisionRow {
                document_id: row.id.clone(),
                revision: row.revision,
                commit_id: commit_id.to_owned(),
                path: row.path.clone(),
                action: Action::Relink.name().to_owned(),
                author: actor.name().to_owned(),
                client: actor.client().to_owned(),
                summary: summary.to_owned(),
                created_at: row.updated_at.clone(),
            },
        )?;
        for touch in &written.files {
            db::insert_revision_file(
                conn,
                &RevisionFileRow {
                    document_id: row.id.clone(),
                    revision: row.revision,
                    path: touch.path.clone(),
                    main: touch.main,
                    change: touch.change,
                    from_path: None,
                },
            )?;
        }
    }
    Ok(())
}

/// After the commit: which documents were rewritten.
pub(super) fn refreshed(relinked: Vec<Written>) -> Vec<Relinked> {
    relinked
        .into_iter()
        .map(|written| Relinked {
            document_id: written.row.id,
            revision: written.row.revision,
        })
        .collect()
}
