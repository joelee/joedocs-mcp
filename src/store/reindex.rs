//! Rebuilding the index (documents, revisions and search) from the history.
//!
//! Every revision is one commit whose trailers name the document, the
//! revision, the action and the client (`docs/plan.md` section 6), and each
//! document's latest content holds the rest of its metadata in front
//! matter. So the whole index can be replayed from the history. Projects
//! and API keys live only in the database; a project missing from it is
//! recreated from the documents' front matter.

use std::collections::HashSet;
use std::fs;

use indexmap::IndexMap;

use super::admin_files::{TARGET_DOCUMENT, TARGET_FILE, TARGET_REVISION};
use super::comments::{COMMENT_ACTION_TRAILER, COMMENT_TRAILER};
use super::convert_all::{CONVERTED_PATH_TRAILER, CONVERTED_TRAILER};
use super::documents::{
    Action, FILE_CREATED_KEY_TRAILER, FILE_FROM_TRAILER, FILE_TRAILER, STATUS_CHANGED_TRAILER,
    sha256,
};
use super::key_files::is_key_file;
use super::key_fix::KEYS_FIXED_TRAILER;
use super::key_rename::KEY_RENAMED_TRAILER;
use super::relink::{RELINKED_FILE_TRAILER, RELINKED_TRAILER, moved_summary, relink_summary};
use super::{Error, Store, index_file, lock};
use crate::clock::format_timestamp;
use crate::db::{
    self, Connection, DocumentRow, FileChange, FileRow, ProjectRow, RevisionFileRow, RevisionRow,
};
use crate::document::DocumentId;
use crate::document::front_matter::{self, Fields};
use crate::history::{Change, History, Logged};

const DOCUMENT: &str = "JoeDocs-Document";
const REVISION: &str = "JoeDocs-Revision";
const ACTION: &str = "JoeDocs-Action";
const CLIENT: &str = "JoeDocs-Client";

/// What every trailer of ours starts with.
const TRAILER_PREFIX: &str = "JoeDocs-";

/// The `JoeDocs-` trailers this version reads. No release has written
/// another, so any other one comes from a newer release (JD-84 REQ-02).
const KNOWN_TRAILERS: [&str; 19] = [
    DOCUMENT,
    REVISION,
    ACTION,
    CLIENT,
    FILE_TRAILER,
    FILE_FROM_TRAILER,
    FILE_CREATED_KEY_TRAILER,
    TARGET_DOCUMENT,
    TARGET_FILE,
    TARGET_REVISION,
    RELINKED_TRAILER,
    RELINKED_FILE_TRAILER,
    KEY_RENAMED_TRAILER,
    KEYS_FIXED_TRAILER,
    CONVERTED_TRAILER,
    CONVERTED_PATH_TRAILER,
    STATUS_CHANGED_TRAILER,
    COMMENT_TRAILER,
    COMMENT_ACTION_TRAILER,
];

/// Why `commit` was written by a newer release, if it was: a `JoeDocs-`
/// trailer or a `JoeDocs-Action` value this version does not know.
/// Trailers of other tools (`Co-Authored-By`) are not ours.
pub(super) fn newer_history(commit: &Logged) -> Option<String> {
    let version = env!("CARGO_PKG_VERSION");
    for (key, value) in &commit.trailers {
        let ours = key
            .get(..TRAILER_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(TRAILER_PREFIX));
        if ours && !KNOWN_TRAILERS.contains(&key.as_str()) {
            return Some(format!(
                "the trailer {key} is not known to JoeDocs {version}, so a newer JoeDocs wrote it: \
                 use a newer JoeDocs, or restore a backup"
            ));
        }
        if key == ACTION && Action::from_name(value).is_none() {
            return Some(format!(
                "the action {value} is not known to JoeDocs {version}, so a newer JoeDocs wrote it: \
                 use a newer JoeDocs, or restore a backup"
            ));
        }
    }
    None
}

/// What [`Store::reindex`] rebuilt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reindexed {
    /// Live documents.
    pub documents: u64,
    /// Archived documents.
    pub archived: u64,
    /// Revisions of all documents.
    pub revisions: u64,
    /// History commits that name no document, which were ignored.
    pub skipped_commits: u64,
    /// Projects that were missing from the database and were recreated, as
    /// `(name, key)`.
    pub projects_created: Vec<(String, String)>,
    /// Live documents whose vault file differs from the history, as
    /// `(id, path)`. Writes to them are refused until this is resolved.
    pub drifted: Vec<(String, String)>,
}

/// One document's revisions, as replayed so far.
#[derive(Default)]
struct Replay {
    revisions: Vec<RevisionRow>,
    /// Commit and path of the latest revision that has content (of the
    /// main file, for a multi-file document).
    content: Option<(String, String)>,
    /// Time, key name and reason, if the latest revision archived it.
    archived: Option<(String, String, String)>,
    /// Whether its commits name files (`JoeDocs-File`).
    multifile: bool,
    /// The revision at which the main file last changed.
    main_revision: u64,
    /// Live sub-files by case-folded path.
    files: IndexMap<String, ReplayFile>,
    /// Archived sub-files.
    gone: Vec<ReplayFile>,
    /// The file changes of every revision.
    changes: Vec<RevisionFileRow>,
    /// Commit and path of the main file at the latest revision whose
    /// commit stamped its approval provenance (a [`STATUS_CHANGED_TRAILER`]
    /// for it). The two columns come from there, never from a revision the
    /// server did not stamp (JD-128 AMD01-D-01).
    stamp: Option<(String, String)>,
    /// Its comments (JD-137).
    comments: super::comment_replay::Comments,
}

/// One sub-file, as replayed so far.
struct ReplayFile {
    /// Position among every sub-file created, in history order, so the
    /// rebuilt rows get the IDs the live store gave them.
    order: usize,
    path: String,
    created_at: String,
    created_by: String,
    revision: u64,
    updated_at: String,
    updated_by: String,
    client: String,
    /// Commit and vault path of its latest content.
    content: (String, String),
    /// Commit and vault path of its text when a commit that names it in a
    /// `JoeDocs-File-Created-Key` trailer created it: its `created_by_key`
    /// there is the server's record (JD-153 AMD01-D-03).
    created_key: Option<(String, String)>,
    /// Time and key name, if archived.
    archived: Option<(String, String)>,
}

/// A document ready to insert.
struct Rebuilt {
    row: DocumentRow,
    key: String,
    revisions: Vec<RevisionRow>,
    fields: Fields,
    body: String,
    files: Vec<RebuiltFile>,
    changes: Vec<RevisionFileRow>,
    comments: Vec<super::comment_replay::RebuiltComment>,
    last_comment: u64,
}

/// A sub-file ready to insert, with its search entries when live.
struct RebuiltFile {
    order: usize,
    row: FileRow,
    indexed: Option<(Fields, String)>,
}

fn bad(commit: &str, message: impl Into<String>) -> Error {
    Error::Rebuild {
        commit: commit.to_owned(),
        message: message.into(),
    }
}

impl Store {
    /// Whether the index is behind the history or was built by a build
    /// with another index format, so [`Store::reindex`] should run.
    ///
    /// # Errors
    ///
    /// Returns database and history errors.
    pub fn needs_reindex(&self) -> Result<bool, Error> {
        Ok(db::history_head(&self.conn)? != self.history.head()?
            || !db::index_format_current(&self.conn)?)
    }

    /// Rebuilds every document, revision and search entry from the
    /// history, in one transaction, then compares the vault with it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Rebuild`] when a commit cannot be replayed, and
    /// storage errors. On error the index is unchanged.
    pub fn reindex(&mut self) -> Result<Reindexed, Error> {
        let Self {
            paths,
            conn,
            history,
            ..
        } = self;
        let _lock = lock(paths)?;
        let head = history.head()?;
        let mut report = Reindexed::default();
        let mut replays: IndexMap<String, Replay> = IndexMap::new();
        let mut created = 0;
        let mut comments_added = 0;
        let mut key_files_head = String::new();
        for commit in history.log()? {
            if let Some(why) = newer_history(&commit) {
                return Err(bad(&commit.id, why));
            }
            if commit.changes.iter().any(|(_, path)| is_key_file(path)) {
                key_files_head.clone_from(&commit.id);
            }
            if commit.trailer(DOCUMENT).is_some() {
                replay(&mut replays, &commit, &mut created)?;
            } else if commit.trailer(COMMENT_TRAILER).is_some() {
                replay_comment(&mut replays, &commit, &mut comments_added)?;
            } else if commit.trailer(KEY_RENAMED_TRAILER).is_some() {
                replay_key_change(&mut replays, &commit, KEY_RENAMED_TRAILER)?;
            } else if commit.trailer(KEYS_FIXED_TRAILER).is_some() {
                replay_key_change(&mut replays, &commit, KEYS_FIXED_TRAILER)?;
            } else if commit.trailer(CONVERTED_TRAILER).is_some()
                || commit.trailer(CONVERTED_PATH_TRAILER).is_some()
            {
                replay_converted(&mut replays, &commit)?;
            } else {
                report.skipped_commits += 1;
            }
        }
        let documents = replays
            .into_iter()
            .map(|(id, replay)| rebuild(history.as_ref(), &id, replay))
            .collect::<Result<Vec<_>, _>>()?;

        let tx = conn.transaction()?;
        db::clear_documents(&tx)?;
        let mut files = Vec::new();
        let mut changes = Vec::new();
        let mut comments = Vec::new();
        let mut last_comments = Vec::new();
        for mut document in documents {
            files.append(&mut document.files);
            changes.append(&mut document.changes);
            comments.append(&mut document.comments);
            last_comments.push((document.row.id.clone(), document.last_comment));
            insert(&tx, document, &mut report)?;
        }
        // In the order the live store added them, so they get its IDs.
        comments.sort_by_key(|comment| comment.order);
        for comment in comments {
            let id = db::insert_comment(&tx, &comment.row)?;
            if let Some(body) = &comment.body {
                db::index_comment(&tx, id, body)?;
            }
        }
        for (id, last) in last_comments {
            db::set_last_comment_seq(&tx, &id, last)?;
        }
        // In the order the live store created them, so they get its IDs.
        files.sort_by_key(|file| file.order);
        for file in files {
            let mut row = file.row;
            row.id = db::insert_file(&tx, &row)?;
            if let Some((fields, body)) = file.indexed {
                db::index_file(&tx, &row, &fields, &body)?;
            }
        }
        for change in &changes {
            db::insert_revision_file(&tx, change)?;
        }
        match &head {
            Some(head) => db::set_history_head(&tx, head)?,
            None => db::clear_history_head(&tx)?,
        }
        db::set_key_files_head(&tx, &key_files_head)?;
        db::set_index_format(&tx)?;
        tx.commit()?;

        index_file::retire_all(conn, &paths.home);
        report.drifted = drifted(conn, &paths.home)?;
        Ok(report)
    }
}

/// Adds one comment commit (JD-137 D-03) to its document's replay, which
/// must be live and multi-file. `added` counts the comments added so far.
fn replay_comment(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    added: &mut usize,
) -> Result<(), Error> {
    let (comment, action) = super::comment_replay::named(commit)?;
    let id = comment.document().to_string();
    let doc = replays
        .get_mut(&id)
        .filter(|doc| doc.multifile && doc.archived.is_none())
        .ok_or_else(|| {
            bad(
                &commit.id,
                format!("{comment} is a comment of {id}, which is not a live multi-file document"),
            )
        })?;
    let main = doc
        .revisions
        .last()
        .map(|r| r.path.clone())
        .unwrap_or_default();
    let folder = main.rsplit_once('/').map_or("", |(folder, _)| folder);
    super::comment_replay::replay(&mut doc.comments, commit, (&comment, action), folder, added)
}

/// Adds one commit to its document's replay. `created` counts the sub-files
/// created so far.
fn replay(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    created: &mut usize,
) -> Result<(), Error> {
    let trailer = |key| {
        commit
            .trailer(key)
            .ok_or_else(|| bad(&commit.id, format!("no {key} trailer")))
    };
    let id: DocumentId = trailer(DOCUMENT)?
        .parse()
        .map_err(|e: crate::document::InvalidId| bad(&commit.id, e.to_string()))?;
    let id = id.to_string();
    let revision: u64 = trailer(REVISION)?
        .parse()
        .map_err(|_| bad(&commit.id, "the revision is not a number"))?;
    let action = trailer(ACTION)?;
    check_next(replays, commit, &id, revision)?;
    let (own_links, without_relinked) = replay_other_links(replays, commit, &id)?;
    let commit = without_relinked.as_ref().unwrap_or(commit);
    refuse_created_key_without_file(commit)?;
    if commit.trailer(TARGET_DOCUMENT).is_some() {
        return replay_move(replays, commit, (&id, revision), action, &own_links);
    }
    let doc = replays.entry(id.clone()).or_default();
    let archive = action == "archive";
    let at = format_timestamp(commit.at);
    let client = commit.trailer(CLIENT).unwrap_or("unknown").to_owned();
    let files = file_trailers(commit)?;
    let path = if files.is_empty() {
        if doc.multifile {
            return Err(bad(
                &commit.id,
                format!("{id} is a multi-file document, but the commit names no {FILE_TRAILER}"),
            ));
        }
        commit
            .changes
            .iter()
            .find(|(change, _)| (*change == Change::Deleted) == archive)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| bad(&commit.id, format!("no file for {id}")))?
    } else {
        let step = Step {
            commit,
            id: &id,
            revision,
            at: &at,
            client: &client,
        };
        replay_files(doc, &step, &files, created)?
    };
    if archive {
        let reason = commit
            .subject
            .strip_prefix(&format!("Archive {id}: "))
            .unwrap_or(&commit.subject);
        doc.archived = Some((at.clone(), commit.author.clone(), reason.to_owned()));
    } else {
        doc.archived = None;
        if !doc.multifile {
            doc.content = Some((commit.id.clone(), path.clone()));
        }
    }
    for (key, value) in &commit.trailers {
        if key != STATUS_CHANGED_TRAILER {
            continue;
        }
        if *value != id {
            return Err(bad(
                &commit.id,
                format!("{STATUS_CHANGED_TRAILER} names {value}, not the commit's document {id}"),
            ));
        }
        doc.stamp.clone_from(&doc.content);
    }
    doc.revisions.push(RevisionRow {
        document_id: id,
        revision,
        commit_id: commit.id.clone(),
        path,
        action: action.to_owned(),
        author: commit.author.clone(),
        client,
        summary: commit.subject.clone(),
        created_at: at,
    });
    Ok(())
}

/// Replays the conversion of every single-file document (JD-124 D-06):
/// each [`CONVERTED_TRAILER`] and the [`CONVERTED_PATH_TRAILER`] after it
/// name a live single-file document, its `convert` revision and its new
/// main file. The commit deletes each old file and adds each new one, and
/// changes nothing else.
fn replay_converted(replays: &mut IndexMap<String, Replay>, commit: &Logged) -> Result<(), Error> {
    let fail = |message: String| bad(&commit.id, message);
    let mut named: Vec<(String, u64, Option<String>)> = Vec::new();
    for (key, value) in &commit.trailers {
        if key == CONVERTED_TRAILER {
            let parsed = value.split_once(' ').and_then(|(id, revision)| {
                let id: DocumentId = id.parse().ok()?;
                Some((id.to_string(), revision.parse().ok()?))
            });
            let (id, revision) = parsed.ok_or_else(|| {
                fail(format!(
                    "{CONVERTED_TRAILER} {value} is not a document ID and a revision"
                ))
            })?;
            named.push((id, revision, None));
        } else if key == CONVERTED_PATH_TRAILER {
            match named.last_mut() {
                Some((_, _, path @ None)) => *path = Some(value.clone()),
                _ => {
                    return Err(fail(format!(
                        "{CONVERTED_PATH_TRAILER} without a {CONVERTED_TRAILER} before it"
                    )));
                }
            }
        }
    }
    let at = format_timestamp(commit.at);
    let client = commit.trailer(CLIENT).unwrap_or("unknown").to_owned();
    let changed = |kind: Change, path: &str| {
        commit
            .changes
            .iter()
            .any(|(change, p)| *change == kind && p == path)
    };
    let mut claimed = HashSet::new();
    for (id, revision, path) in named {
        let path = path.ok_or_else(|| fail(format!("no {CONVERTED_PATH_TRAILER} for {id}")))?;
        check_next(replays, commit, &id, revision)?;
        let doc = replays.entry(id.clone()).or_default();
        let old = doc
            .revisions
            .last()
            .filter(|_| doc.archived.is_none() && !doc.multifile)
            .map(|r| r.path.clone())
            .ok_or_else(|| fail(format!("{id} is not a live single-file document")))?;
        if !is_main_path(&path) || !changed(Change::Added, &path) {
            return Err(fail(format!(
                "the commit does not add {path}, a folder's main file, for {id}"
            )));
        }
        if !changed(Change::Deleted, &old) {
            return Err(fail(format!("the commit does not remove {old} for {id}")));
        }
        claimed.insert(old);
        claimed.insert(path.clone());
        doc.multifile = true;
        doc.changes
            .extend(super::files::backfill_main(&doc.revisions));
        let stem = path
            .rsplit_once('/')
            .map_or(path.as_str(), |(_, name)| name)
            .strip_suffix(".md")
            .unwrap_or_default()
            .to_owned();
        doc.changes.push(RevisionFileRow {
            document_id: id.clone(),
            revision,
            path: stem,
            main: true,
            change: FileChange::Added,
            from_path: None,
        });
        doc.main_revision = revision;
        doc.content = Some((commit.id.clone(), path.clone()));
        doc.revisions.push(RevisionRow {
            document_id: id,
            revision,
            commit_id: commit.id.clone(),
            path,
            action: Action::Convert.name().to_owned(),
            author: commit.author.clone(),
            client: client.clone(),
            summary: commit.subject.clone(),
            created_at: at.clone(),
        });
    }
    if let Some((_, path)) = commit
        .changes
        .iter()
        .find(|(_, path)| !claimed.contains(path))
    {
        return Err(fail(format!(
            "the commit changes {path}, which no {CONVERTED_TRAILER} document has"
        )));
    }
    Ok(())
}

/// Refuses `revision` of `id` unless it is the next one.
fn check_next(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    id: &str,
    revision: u64,
) -> Result<(), Error> {
    let expected = replays.entry(id.to_owned()).or_default().revisions.len() as u64 + 1;
    if revision == expected {
        Ok(())
    } else {
        Err(bad(
            &commit.id,
            format!("{id} revision {revision} found where revision {expected} was expected"),
        ))
    }
}

/// Replays a file's move from document `id` to the document its
/// `JoeDocs-Target-*` trailers name: one commit, a revision of each.
fn replay_move(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    (id, revision): (&str, u64),
    action: &str,
    relinked: &[RelinkedTrailer],
) -> Result<(), Error> {
    let fail = |message: String| bad(&commit.id, message);
    let trailer = |key| {
        commit
            .trailer(key)
            .ok_or_else(|| bad(&commit.id, format!("no {key} trailer")))
    };
    let target: DocumentId = trailer(TARGET_DOCUMENT)?
        .parse()
        .map_err(|e: crate::document::InvalidId| fail(e.to_string()))?;
    let target = target.to_string();
    let target_revision: u64 = trailer(TARGET_REVISION)?
        .parse()
        .map_err(|_| fail("the target revision is not a number".into()))?;
    check_next(replays, commit, &target, target_revision)?;
    let old = trailer(FILE_TRAILER)?;
    let new = trailer(TARGET_FILE)?;
    let at = format_timestamp(commit.at);
    let client = commit.trailer(CLIENT).unwrap_or("unknown").to_owned();
    let main_path = |doc_id: &str, replays: &IndexMap<String, Replay>| -> Result<String, Error> {
        replays
            .get(doc_id)
            .and_then(|doc| doc.revisions.last())
            .map(|r| r.path.clone())
            .filter(|path| is_main_path(path))
            .ok_or_else(|| fail(format!("{doc_id} is not a multi-file document")))
    };
    let source_main = main_path(id, replays)?;
    let target_main = main_path(&target, replays)?;
    let folder = |path: &str| path.rsplit_once('/').map_or("", |(f, _)| f).to_owned();
    let from_vault = format!("{}/{old}", folder(&source_main));
    let to_vault = format!("{}/{new}", folder(&target_main));
    let changed = |change: Change, path: &str| {
        commit
            .changes
            .iter()
            .any(|(c, p)| *c == change && p == path)
    };
    let from = (id, revision, source_main.as_str());
    let to = (target.as_str(), target_revision, target_main.as_str());
    let claimed = replay_moved_links(replays, commit, relinked, [from, to])?;
    let moved = commit.changes.iter().filter(|(_, p)| !claimed.contains(p));
    if moved.count() != 2
        || !changed(Change::Deleted, &from_vault)
        || !changed(Change::Added, &to_vault)
    {
        return Err(fail(format!(
            "a move must delete {from_vault} and add {to_vault}, and nothing else"
        )));
    }
    let strip = |name: &str| -> Result<String, Error> {
        name.strip_suffix(".md")
            .map(str::to_owned)
            .ok_or_else(|| fail(format!("{name} does not end in .md")))
    };
    let (old, new) = (strip(old)?, strip(new)?);
    let mut file = replays
        .get_mut(id)
        .and_then(|doc| doc.files.shift_remove(&old.to_lowercase()))
        .ok_or_else(|| fail(format!("{id} has no file {old} to move")))?;
    new.clone_into(&mut file.path);
    file.revision = target_revision;
    at.clone_into(&mut file.updated_at);
    commit.author.clone_into(&mut file.updated_by);
    client.clone_into(&mut file.client);
    file.content = (commit.id.clone(), to_vault);
    for (doc_id, doc_revision, path, change, main) in [
        (id, revision, &old, FileChange::Removed, &source_main),
        (
            target.as_str(),
            target_revision,
            &new,
            FileChange::Added,
            &target_main,
        ),
    ] {
        let doc = replays.entry(doc_id.to_owned()).or_default();
        doc.changes.push(RevisionFileRow {
            document_id: doc_id.to_owned(),
            revision: doc_revision,
            path: path.clone(),
            main: false,
            change,
            from_path: None,
        });
        doc.revisions.push(RevisionRow {
            document_id: doc_id.to_owned(),
            revision: doc_revision,
            commit_id: commit.id.clone(),
            path: main.clone(),
            action: action.to_owned(),
            author: commit.author.clone(),
            client: client.clone(),
            summary: commit.subject.clone(),
            created_at: at.clone(),
        });
    }
    let key = new.to_lowercase();
    replays.entry(target).or_default().files.insert(key, file);
    Ok(())
}

/// One document a rename rewrote links in: its ID, its new revision and
/// (for a multi-file document) the files rewritten, from the
/// `JoeDocs-Relinked` and `JoeDocs-Relinked-File` trailers.
type RelinkedTrailer = (String, u64, Vec<String>);

/// The `JoeDocs-Relinked` trailers of `commit` in order, each with the
/// `JoeDocs-Relinked-File` trailers naming it.
fn relinked_trailers(commit: &Logged) -> Result<Vec<RelinkedTrailer>, Error> {
    let mut relinked: Vec<RelinkedTrailer> = Vec::new();
    for (key, value) in &commit.trailers {
        if key == RELINKED_TRAILER {
            let parsed = value.split_once(' ').and_then(|(id, revision)| {
                let id: DocumentId = id.parse().ok()?;
                Some((id.to_string(), revision.parse().ok()?))
            });
            let (id, revision) = parsed.ok_or_else(|| {
                bad(
                    &commit.id,
                    format!("{RELINKED_TRAILER} {value} is not a document ID and a revision"),
                )
            })?;
            relinked.push((id, revision, Vec::new()));
        } else if key == RELINKED_FILE_TRAILER {
            let named = value.split_once(' ').and_then(|(id, file)| {
                relinked
                    .iter_mut()
                    .find(|(relinked, _, _)| relinked == id)
                    .map(|(_, _, files)| (files, file))
            });
            let (files, file) = named.ok_or_else(|| {
                bad(
                    &commit.id,
                    format!("{RELINKED_FILE_TRAILER} {value} names no {RELINKED_TRAILER} document"),
                )
            })?;
            files.push(file.to_owned());
        }
    }
    Ok(relinked)
}

/// Replays the documents a rename or a move of `id` rewrote links in, but
/// for a move's own two: those name the files it rewrote at the move's
/// revisions, and are returned for [`replay_move`]. Also returns `commit`
/// without the paths of the documents replayed, when there are any.
fn replay_other_links(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    id: &str,
) -> Result<(Vec<RelinkedTrailer>, Option<Logged>), Error> {
    let target = commit.trailer(TARGET_DOCUMENT);
    let (own, others): (Vec<_>, Vec<_>) = relinked_trailers(commit)?
        .into_iter()
        .partition(|(named, _, _)| target.is_some_and(|t| named == id || named == t));
    if others.is_empty() {
        return Ok((own, None));
    }
    let claimed = replay_relinked(replays, commit, id, &others)?;
    let mut left = commit.clone();
    left.changes.retain(|(_, path)| !claimed.contains(path));
    Ok((own, Some(left)))
}

/// Replays the files a move rewrote links in, of its own two documents,
/// each given as its ID, its new revision and its main file. Returns their
/// vault paths.
fn replay_moved_links(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    relinked: &[RelinkedTrailer],
    moved: [(&str, u64, &str); 2],
) -> Result<HashSet<String>, Error> {
    let mut claimed = HashSet::new();
    for (named, at, files) in relinked {
        for (id, revision, main) in moved.iter().filter(|(id, _, _)| id == named) {
            if at != revision {
                return Err(bad(
                    &commit.id,
                    format!(
                        "{RELINKED_TRAILER} names {id} revision {at}, not the move's {revision}"
                    ),
                ));
            }
            let touched = Touched {
                id,
                revision: *revision,
                files: TouchedFiles::Named(files),
                action: Action::MoveFile,
                summary: commit.subject.clone(),
            };
            let doc = replays.entry(named.clone()).or_default();
            claimed.extend(replay_folder(doc, commit, &touched, main)?);
        }
    }
    Ok(claimed)
}

/// Replays the `relink` revision of each document a rename of `renamed`, or
/// a move of a file out of it, rewrote links in: each changed path must be
/// one of its live files, and was modified. Returns the vault paths they
/// claim.
fn replay_relinked(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    renamed: &str,
    relinked: &[RelinkedTrailer],
) -> Result<HashSet<String>, Error> {
    let mut claimed = HashSet::new();
    for (id, revision, files) in relinked {
        if id == renamed {
            return Err(bad(
                &commit.id,
                format!("{RELINKED_TRAILER} names {id}, the renamed document"),
            ));
        }
        let touched = Touched {
            id,
            revision: *revision,
            files: TouchedFiles::Named(files),
            action: Action::Relink,
            summary: if commit.trailer(TARGET_DOCUMENT).is_some() {
                moved_summary(renamed)
            } else {
                relink_summary(renamed)
            },
        };
        claimed.extend(replay_touched(replays, commit, &touched)?);
    }
    Ok(claimed)
}

/// Replays a key rename (JD-124 D-06) or a key fix (JD-128 D-11): the
/// `front_matter` revision of each document a `trailer`
/// (`JoeDocs-Key-Renamed` or `JoeDocs-Keys-Fixed`) names, with the files
/// the commit changed under its folder. Every changed path must belong to
/// one of them.
fn replay_key_change(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    trailer: &str,
) -> Result<(), Error> {
    let mut claimed = HashSet::new();
    for (key, value) in &commit.trailers {
        if key != trailer {
            continue;
        }
        let parsed = value.split_once(' ').and_then(|(id, revision)| {
            let id: DocumentId = id.parse().ok()?;
            Some((id.to_string(), revision.parse().ok()?))
        });
        let (id, revision) = parsed.ok_or_else(|| {
            bad(
                &commit.id,
                format!("{trailer} {value} is not a document ID and a revision"),
            )
        })?;
        let touched = Touched {
            id: &id,
            revision,
            files: TouchedFiles::FromChanges,
            action: Action::FrontMatter,
            summary: commit.subject.clone(),
        };
        claimed.extend(replay_touched(replays, commit, &touched)?);
    }
    if let Some((_, path)) = commit
        .changes
        .iter()
        .find(|(_, path)| !claimed.contains(path))
    {
        return Err(bad(
            &commit.id,
            format!("the commit changes {path}, which no {trailer} document has"),
        ));
    }
    Ok(())
}

/// How a many-document commit names one document's changed files.
enum TouchedFiles<'a> {
    /// By trailers (`JoeDocs-Relinked-File`), as paths in its folder.
    Named(&'a [String]),
    /// As the commit's modified paths under its folder.
    FromChanges,
}

/// One document a many-document commit changed: a relink or a key rename.
struct Touched<'a> {
    id: &'a str,
    revision: u64,
    files: TouchedFiles<'a>,
    action: Action,
    summary: String,
}

/// Replays one document's revision in a many-document commit: each
/// changed path must be one of its live files, and was modified. Returns
/// the vault paths it claims.
fn replay_touched(
    replays: &mut IndexMap<String, Replay>,
    commit: &Logged,
    touched: &Touched<'_>,
) -> Result<HashSet<String>, Error> {
    let Touched {
        id,
        revision,
        ref files,
        action,
        ref summary,
    } = *touched;
    let fail = |message: String| bad(&commit.id, message);
    let at = format_timestamp(commit.at);
    let client = commit.trailer(CLIENT).unwrap_or("unknown").to_owned();
    let modified = |path: &str| {
        commit
            .changes
            .iter()
            .any(|(change, p)| *change == Change::Modified && p == path)
    };
    let none_changed = || fail(format!("the commit changes no file of {id}"));
    check_next(replays, commit, id, revision)?;
    let doc = replays.entry(id.to_owned()).or_default();
    let path = doc
        .revisions
        .last()
        .filter(|_| doc.archived.is_none())
        .map(|r| r.path.clone())
        .ok_or_else(|| fail(format!("{id} is not a live document")))?;
    let mut claimed = HashSet::new();
    if doc.multifile {
        claimed = replay_folder(doc, commit, touched, &path)?;
    } else {
        match files {
            TouchedFiles::Named(names) if !names.is_empty() => {
                return Err(fail(format!(
                    "{id} is a single-file document, but the commit names files of it"
                )));
            }
            TouchedFiles::Named(_) if !modified(&path) => {
                return Err(fail(format!("the commit does not change {path} for {id}")));
            }
            TouchedFiles::FromChanges if !modified(&path) => return Err(none_changed()),
            _ => {}
        }
        doc.content = Some((commit.id.clone(), path.clone()));
        claimed.insert(path.clone());
    }
    doc.revisions.push(RevisionRow {
        document_id: id.to_owned(),
        revision,
        commit_id: commit.id.clone(),
        path,
        action: action.name().to_owned(),
        author: commit.author.clone(),
        client,
        summary: summary.clone(),
        created_at: at,
    });
    Ok(claimed)
}

/// [`replay_touched`] for a multi-file document at `path` (its main
/// file): the files it changed. Returns their vault paths.
fn replay_folder(
    doc: &mut Replay,
    commit: &Logged,
    touched: &Touched<'_>,
    path: &str,
) -> Result<HashSet<String>, Error> {
    let Touched {
        id,
        revision,
        ref files,
        ..
    } = *touched;
    let fail = |message: String| bad(&commit.id, message);
    let at = format_timestamp(commit.at);
    let client = commit.trailer(CLIENT).unwrap_or("unknown").to_owned();
    let modified = |path: &str| {
        commit
            .changes
            .iter()
            .any(|(change, p)| *change == Change::Modified && p == path)
    };
    let none_changed = || fail(format!("the commit changes no file of {id}"));
    let mut claimed = HashSet::new();
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let folder_name = folder.rsplit_once('/').map_or(folder, |(_, name)| name);
    let names: Vec<String> = match files {
        TouchedFiles::Named(names) => {
            if names.is_empty() {
                return Err(fail(format!(
                    "{id} is a multi-file document, but the commit names none of its files"
                )));
            }
            names.to_vec()
        }
        TouchedFiles::FromChanges => {
            let prefix = format!("{folder}/");
            let names: Vec<String> = commit
                .changes
                .iter()
                .filter(|(change, _)| *change == Change::Modified)
                .filter_map(|(_, p)| p.strip_prefix(&prefix).map(str::to_owned))
                .collect();
            if names.is_empty() {
                return Err(none_changed());
            }
            names
        }
    };
    for file in &names {
        let rel = file.strip_suffix(".md").ok_or_else(|| {
            fail(format!(
                "{RELINKED_FILE_TRAILER} {file} does not end in .md"
            ))
        })?;
        let vault = format!("{folder}/{file}");
        if !modified(&vault) {
            return Err(fail(format!("the commit does not change {vault} for {id}")));
        }
        let main = rel == folder_name;
        if main {
            doc.main_revision = revision;
            doc.content = Some((commit.id.clone(), vault.clone()));
        } else {
            let replayed = doc
                .files
                .get_mut(&rel.to_lowercase())
                .ok_or_else(|| fail(format!("{id} has no file {rel}")))?;
            replayed.revision = revision;
            at.clone_into(&mut replayed.updated_at);
            commit.author.clone_into(&mut replayed.updated_by);
            client.clone_into(&mut replayed.client);
            replayed.content = (commit.id.clone(), vault.clone());
        }
        doc.changes.push(RevisionFileRow {
            document_id: id.to_owned(),
            revision,
            path: rel.to_owned(),
            main,
            change: FileChange::Modified,
            from_path: None,
        });
        claimed.insert(vault);
    }
    Ok(claimed)
}

/// The `JoeDocs-File` trailers of `commit` in order, each with the
/// `JoeDocs-File-From` that follows it, if any.
fn file_trailers(commit: &Logged) -> Result<Vec<(String, Option<String>)>, Error> {
    let mut files: Vec<(String, Option<String>)> = Vec::new();
    for (key, value) in &commit.trailers {
        if key == FILE_TRAILER {
            files.push((value.clone(), None));
        } else if key == FILE_FROM_TRAILER {
            match files.last_mut() {
                Some((_, from @ None)) => *from = Some(value.clone()),
                _ => {
                    return Err(bad(
                        &commit.id,
                        format!("{FILE_FROM_TRAILER} without a {FILE_TRAILER} before it"),
                    ));
                }
            }
        }
    }
    Ok(files)
}

/// The files `commit` names in `JoeDocs-File-Created-Key` trailers.
fn created_key_trailers(commit: &Logged) -> Vec<&str> {
    commit
        .trailers
        .iter()
        .filter(|(key, _)| key == FILE_CREATED_KEY_TRAILER)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// Refuses a `JoeDocs-File-Created-Key` trailer on a commit that adds no
/// sub-file: a move, or a commit that names no file.
fn refuse_created_key_without_file(commit: &Logged) -> Result<(), Error> {
    if commit.trailer(FILE_CREATED_KEY_TRAILER).is_some()
        && (commit.trailer(TARGET_DOCUMENT).is_some() || commit.trailer(FILE_TRAILER).is_none())
    {
        return Err(bad(
            &commit.id,
            format!("{FILE_CREATED_KEY_TRAILER} on a commit that adds no sub-file"),
        ));
    }
    Ok(())
}

/// Marks each sub-file a `JoeDocs-File-Created-Key` trailer of the step's
/// commit names with the commit and vault path its creating key ID is read
/// from (JD-153 AMD01-D-03). A trailer on a file the commit does not add
/// is refused.
fn claim_created_keys(doc: &mut Replay, step: &Step<'_>, folder: &str) -> Result<(), Error> {
    let commit = step.commit;
    for file in created_key_trailers(commit) {
        let rel = file.strip_suffix(".md").unwrap_or(file);
        let added = doc.changes.iter().any(|c| {
            c.revision == step.revision && !c.main && c.change == FileChange::Added && c.path == rel
        });
        let Some(replayed) = doc.files.get_mut(&rel.to_lowercase()).filter(|_| added) else {
            return Err(unclaimed_created_key(&commit.id, file));
        };
        replayed.created_key = Some((commit.id.clone(), format!("{folder}/{file}")));
    }
    Ok(())
}

fn unclaimed_created_key(commit: &str, file: &str) -> Error {
    bad(
        commit,
        format!("{FILE_CREATED_KEY_TRAILER} {file} names a file the commit does not add"),
    )
}

/// Whether `path` is the main file of a multi-file document's folder:
/// `<project>/<type>/<name>/<name>.md`.
fn is_main_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    parts.len() == 4 && parts[3].strip_suffix(".md") == Some(parts[2])
}

/// The commit being replayed, for [`replay_files`].
struct Step<'a> {
    commit: &'a Logged,
    id: &'a str,
    revision: u64,
    at: &'a str,
    client: &'a str,
}

/// Replays a multi-file document's commit: each `JoeDocs-File` names a file
/// inside the folder that the commit adds, changes or removes, and every
/// path the commit changes must be named. Returns the main file's path.
fn replay_files(
    doc: &mut Replay,
    step: &Step<'_>,
    files: &[(String, Option<String>)],
    created: &mut usize,
) -> Result<String, Error> {
    let commit = step.commit;
    let fail = |message: String| bad(&commit.id, message);
    doc.multifile = true;
    let previous = doc.revisions.last().map(|r| r.path.clone());
    let main_path = main_path_after(commit, files, previous.as_deref())
        .ok_or_else(|| fail(format!("no main file for {} in the commit", step.id)))?;
    let folder = main_path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let folder_name = folder.rsplit_once('/').map_or(folder, |(_, name)| name);
    // The folder before this commit, when the document moved.
    let old_folder = previous
        .as_deref()
        .filter(|path| is_main_path(path))
        .map(|path| path.rsplit_once('/').map_or("", |(folder, _)| folder))
        .filter(|old| *old != folder)
        .map(str::to_owned);
    let mut named: HashSet<String> = HashSet::new();
    // Converting a single-file document moves its file into the folder.
    if let Some(single) = previous.as_deref().filter(|path| !is_main_path(path)) {
        named.insert(single.to_owned());
        doc.changes
            .extend(super::files::backfill_main(&doc.revisions));
    }
    for (file, from) in files {
        let rel = file
            .strip_suffix(".md")
            .ok_or_else(|| fail(format!("{FILE_TRAILER} {file} does not end in .md")))?;
        let main = rel == folder_name;
        let vault = format!("{folder}/{file}");
        let kind = commit
            .changes
            .iter()
            .find(|(_, path)| *path == vault)
            .map(|(change, _)| *change)
            .ok_or_else(|| {
                fail(format!(
                    "{FILE_TRAILER} {file} names a file the commit does not change"
                ))
            })?;
        named.insert(vault.clone());
        let from_rel = match from {
            Some(from) => {
                // The main file moves with its folder; other files move
                // within it.
                let from_folder = match (&old_folder, main) {
                    (Some(old), true) => old.as_str(),
                    _ => folder,
                };
                named.insert(format!("{from_folder}/{from}"));
                Some(
                    from.strip_suffix(".md")
                        .ok_or_else(|| {
                            fail(format!("{FILE_FROM_TRAILER} {from} does not end in .md"))
                        })?
                        .to_owned(),
                )
            }
            None => None,
        };
        let change = match (kind, &from_rel) {
            (Change::Deleted, _) => FileChange::Removed,
            (Change::Added, Some(_)) => FileChange::Renamed,
            (Change::Added, None) => FileChange::Added,
            (Change::Modified, _) => FileChange::Modified,
        };
        if main {
            doc.main_revision = step.revision;
            if kind != Change::Deleted {
                doc.content = Some((commit.id.clone(), vault));
            }
        } else {
            replay_file(doc, step, rel, change, from_rel.as_deref(), vault, created)?;
        }
        doc.changes.push(RevisionFileRow {
            document_id: step.id.to_owned(),
            revision: step.revision,
            path: rel.to_owned(),
            main,
            change,
            from_path: from_rel,
        });
    }
    claim_created_keys(doc, step, folder)?;
    if let Some(old) = &old_folder {
        move_with_folder(doc, commit, old, folder, &mut named)?;
    }
    super::comment_replay::claim(
        &mut doc.comments,
        commit,
        (old_folder.as_deref(), folder),
        &mut named,
    );
    if let Some((_, path)) = commit
        .changes
        .iter()
        .find(|(_, path)| !named.contains(path))
    {
        return Err(fail(format!(
            "it changes {path}, which no {FILE_TRAILER} trailer names"
        )));
    }
    Ok(main_path)
}

/// The main file's path after `commit`: where a main file it adds (and
/// names in a trailer) is, else where the main file was before
/// (`previous`), if that was a folder's main file.
fn main_path_after(
    commit: &Logged,
    files: &[(String, Option<String>)],
    previous: Option<&str>,
) -> Option<String> {
    let added = commit
        .changes
        .iter()
        .filter(|(change, path)| *change != Change::Deleted && is_main_path(path))
        .map(|(_, path)| path.as_str())
        .find(|path| {
            let name = path.rsplit_once('/').map_or(*path, |(_, name)| name);
            files.iter().any(|(file, _)| file == name)
        });
    added
        .or(previous.filter(|path| is_main_path(path)))
        .map(str::to_owned)
}

/// Moves the live sub-files of a document whose folder moved from `old` to
/// `new` in `commit`: each must be deleted from the old folder and added to
/// the new one, unchanged. Their content is now at the new path.
fn move_with_folder(
    doc: &mut Replay,
    commit: &Logged,
    old: &str,
    new: &str,
    named: &mut HashSet<String>,
) -> Result<(), Error> {
    let has = |change: Change, path: &str| {
        commit
            .changes
            .iter()
            .any(|(c, p)| *c == change && p == path)
    };
    for file in doc.files.values_mut() {
        let from = format!("{old}/{}.md", file.path);
        let to = format!("{new}/{}.md", file.path);
        if named.contains(&to) {
            continue;
        }
        if !has(Change::Deleted, &from) || !has(Change::Added, &to) {
            return Err(bad(
                &commit.id,
                format!(
                    "the folder moved from {old} to {new}, but {} did not move with it",
                    file.path
                ),
            ));
        }
        named.insert(from);
        named.insert(to.clone());
        file.content = (commit.id.clone(), to);
    }
    Ok(())
}

/// Applies one sub-file's change to the replay.
fn replay_file(
    doc: &mut Replay,
    step: &Step<'_>,
    rel: &str,
    change: FileChange,
    from: Option<&str>,
    vault: String,
    created: &mut usize,
) -> Result<(), Error> {
    let fail = |message: String| bad(&step.commit.id, message);
    let key = rel.to_lowercase();
    let author = &step.commit.author;
    let mut file = match (change, from) {
        (FileChange::Added, _) => {
            if doc.files.contains_key(&key) {
                return Err(fail(format!("{} already has a file {rel}", step.id)));
            }
            *created += 1;
            ReplayFile {
                order: *created,
                path: rel.to_owned(),
                created_at: step.at.to_owned(),
                created_by: author.clone(),
                revision: 0,
                updated_at: String::new(),
                updated_by: String::new(),
                client: String::new(),
                content: (String::new(), String::new()),
                created_key: None,
                archived: None,
            }
        }
        (FileChange::Renamed, Some(from)) => doc
            .files
            .shift_remove(&from.to_lowercase())
            .ok_or_else(|| fail(format!("{} has no file {from} to rename", step.id)))?,
        _ => doc
            .files
            .shift_remove(&key)
            .ok_or_else(|| fail(format!("{} has no file {rel}", step.id)))?,
    };
    rel.clone_into(&mut file.path);
    file.revision = step.revision;
    step.at.clone_into(&mut file.updated_at);
    author.clone_into(&mut file.updated_by);
    step.client.clone_into(&mut file.client);
    if change == FileChange::Removed {
        file.archived = Some((step.at.to_owned(), author.clone()));
        doc.gone.push(file);
    } else {
        file.content = (step.commit.id.clone(), vault);
        doc.files.insert(key, file);
    }
    Ok(())
}

/// The approval provenance in the main file at `stamp`, the latest
/// revision the server stamped, or none when no revision was stamped:
/// same-named custom keys from before 0.7.1 are not provenance (JD-128
/// AMD01-D-01).
fn stamp_of(
    history: &dyn History,
    stamp: Option<(String, String)>,
) -> Result<(Option<String>, Option<String>), Error> {
    let Some((commit, path)) = stamp else {
        return Ok((None, None));
    };
    let bytes = history.show(&commit, &path)?;
    let text =
        String::from_utf8(bytes).map_err(|_| bad(&commit, format!("{path} is not UTF-8")))?;
    let parsed =
        front_matter::parse(&text).map_err(|e| bad(&commit, format!("{path}: {}", e.0)))?;
    let key = |name: &str| {
        parsed
            .fields
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    Ok((key("status_changed"), key("status_changed_by")))
}

/// Reads a document's latest content and builds its index row.
fn rebuild(history: &dyn History, id: &str, replay: Replay) -> Result<Rebuilt, Error> {
    let Replay {
        revisions,
        content,
        archived,
        multifile,
        main_revision,
        files: live,
        gone,
        changes,
        stamp,
        comments,
    } = replay;
    let last_comment = comments.last;
    let comments = super::comment_replay::rebuild(history, id, comments, archived.is_some())?;
    let (Some((commit, path)), Some(last)) = (content, revisions.last()) else {
        let commit = revisions.first().map_or("(none)", |r| r.commit_id.as_str());
        return Err(bad(commit, format!("{id} has no revision with content")));
    };
    let bytes = history.show(&commit, &path)?;
    let text =
        String::from_utf8(bytes).map_err(|_| bad(&commit, format!("{path} is not UTF-8")))?;
    let parsed =
        front_matter::parse(&text).map_err(|e| bad(&commit, format!("{path}: {}", e.0)))?;
    let field = |key: &str| {
        parsed
            .fields
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| bad(&commit, format!("{path} has no {key} in its front matter")))
    };
    if field("id")? != id {
        return Err(bad(&commit, format!("{path} does not have id {id}")));
    }
    let parsed_id: DocumentId = id
        .parse()
        .map_err(|e: crate::document::InvalidId| bad(&commit, e.to_string()))?;
    let (archived_at, archived_by, archive_reason) = match archived {
        Some((at, by, reason)) => (Some(at), Some(by), Some(reason)),
        None => (None, None, None),
    };
    let (status_changed_at, status_changed_by) = stamp_of(history, stamp)?;
    let row = DocumentRow {
        id: id.to_owned(),
        project_id: 0,
        project: field("project")?,
        seq: parsed_id.seq(),
        doc_type: field("type")?,
        title: field("title")?,
        path: last.path.clone(),
        status: field("status")?,
        revision: last.revision,
        created_at: field("created")?,
        created_by: field("created_by")?,
        updated_at: last.created_at.clone(),
        updated_by: last.author.clone(),
        client: last.client.clone(),
        content_sha256: sha256(text.as_bytes()),
        archived_at,
        archived_by,
        archive_reason,
        multifile,
        main_revision: if multifile {
            main_revision
        } else {
            last.revision
        },
        status_changed_at,
        status_changed_by,
    };
    let body = parsed.body.to_owned();
    let mut files = Vec::with_capacity(live.len() + gone.len());
    for (file, is_live) in live
        .into_values()
        .map(|f| (f, true))
        .chain(gone.into_iter().map(|f| (f, false)))
    {
        files.push(rebuild_file(history, id, file, is_live)?);
    }
    Ok(Rebuilt {
        row,
        key: parsed_id.key().to_owned(),
        revisions,
        fields: parsed.fields,
        body,
        files,
        changes,
        comments,
        last_comment,
    })
}

/// Reads a sub-file's latest content and builds its row, with its search
/// entries when it is live.
fn rebuild_file(
    history: &dyn History,
    id: &str,
    file: ReplayFile,
    live: bool,
) -> Result<RebuiltFile, Error> {
    let (commit, path) = &file.content;
    let bytes = history.show(commit, path)?;
    let content_sha256 = sha256(&bytes);
    let indexed = if live {
        let text =
            String::from_utf8(bytes).map_err(|_| bad(commit, format!("{path} is not UTF-8")))?;
        let parsed =
            front_matter::parse(&text).map_err(|e| bad(commit, format!("{path}: {}", e.0)))?;
        Some((parsed.fields, parsed.body.to_owned()))
    } else {
        None
    };
    let (archived_at, archived_by) = match file.archived {
        Some((at, by)) => (Some(at), Some(by)),
        None => (None, None),
    };
    let created_by_key = match &file.created_key {
        Some((commit, path)) => created_key_at(history, commit, path)?,
        None => None,
    };
    Ok(RebuiltFile {
        order: file.order,
        row: FileRow {
            id: 0,
            document_id: id.to_owned(),
            path: file.path,
            revision: file.revision,
            created_at: file.created_at,
            created_by: file.created_by,
            created_by_key,
            updated_at: file.updated_at,
            updated_by: file.updated_by,
            client: file.client,
            content_sha256,
            archived_at,
            archived_by,
        },
        indexed,
    })
}

/// The `created_by_key` of the sub-file `path` as `commit` created it: the
/// server's record of its creating key (JD-153 AMD01-D-03).
fn created_key_at(
    history: &dyn History,
    commit: &str,
    path: &str,
) -> Result<Option<String>, Error> {
    let bytes = history.show(commit, path)?;
    let text = String::from_utf8(bytes).map_err(|_| bad(commit, format!("{path} is not UTF-8")))?;
    let parsed = front_matter::parse(&text).map_err(|e| bad(commit, format!("{path}: {}", e.0)))?;
    Ok(parsed
        .fields
        .get("created_by_key")
        .and_then(|value| value.as_str())
        .map(str::to_owned))
}
/// Inserts a rebuilt document, its revisions and its search entries,
/// recreating its project if needed.
fn insert(tx: &Connection, document: Rebuilt, report: &mut Reindexed) -> Result<(), Error> {
    let Rebuilt {
        mut row,
        key,
        revisions,
        fields,
        body,
        ..
    } = document;
    let existing = db::find_project(tx, &key)?.filter(|p| p.key == key);
    let project = if let Some(project) = existing {
        project
    } else {
        let project = recreate_project(tx, &row, &key, &revisions[0].commit_id)?;
        report.projects_created.push((project.name.clone(), key));
        project
    };
    row.project_id = project.id;
    row.project = project.name;
    db::insert_document(tx, &row)?;
    report.revisions += revisions.len() as u64;
    for revision in &revisions {
        db::insert_revision(tx, revision)?;
    }
    db::raise_next_seq(tx, project.id, row.seq + 1)?;
    if row.archived_at.is_some() {
        report.archived += 1;
    } else {
        db::index_document(tx, &row, &fields, &body)?;
        report.documents += 1;
    }
    Ok(())
}

/// Registers the project a document names in its front matter, which is
/// missing from the database, with its name as its title.
fn recreate_project(
    tx: &Connection,
    row: &DocumentRow,
    key: &str,
    commit: &str,
) -> Result<ProjectRow, Error> {
    if db::find_project(tx, &row.project)?.is_some() {
        return Err(bad(
            commit,
            format!(
                "{} belongs to project {} with key {key}, but that name has another key",
                row.id, row.project
            ),
        ));
    }
    let id = db::insert_project(tx, &row.project, key, &row.project, &row.created_at)?;
    db::find_project_by_id(tx, id)?.ok_or_else(|| Error::ProjectNotFound(row.project.clone()))
}

/// Live documents whose vault file is missing or not the indexed content.
pub(super) fn drifted(
    conn: &Connection,
    home: &std::path::Path,
) -> Result<Vec<(String, String)>, Error> {
    let mut drifted = Vec::new();
    let same = |path: &str, hash: &[u8]| {
        fs::read(home.join(path)).is_ok_and(|bytes| sha256(&bytes) == hash)
    };
    for row in db::live_documents(conn)? {
        if !same(&row.path, &row.content_sha256) {
            drifted.push((row.id.clone(), row.path.clone()));
        }
        if row.multifile {
            for file in db::live_files(conn, &row.id)? {
                let path = super::files::vault_path(&row, &file.path);
                if !same(&path, &file.content_sha256) {
                    drifted.push((row.id.clone(), path));
                }
            }
            for (comment, path) in super::comments::live_comments(conn, &row)? {
                if !same(&path, &comment.content_sha256) {
                    drifted.push((row.id.clone(), path));
                }
            }
        }
    }
    Ok(drifted)
}
