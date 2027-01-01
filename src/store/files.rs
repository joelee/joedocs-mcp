//! The files of multi-file documents: creating, reading and listing them.
//!
//! A multi-file document is a folder `<project>/<type>/<stem>/`. Its main
//! file `<stem>/<stem>.md` keeps the document's front matter and its
//! `documents` row; every other file (a sub-file) has a `document_files`
//! row and its own front matter (`document`, `revision`, `updated`, the
//! provenance keys from 0.7.4, then the client's keys). Every change to any file raises the document's
//! revision and is one history commit naming the files it changed in
//! `JoeDocs-File` trailers.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::admin_files::{convert_locked, converted_row};
use super::documents::{
    Action, Change, Changed, Fetched, FileTouch, document_info, finish, integrity, live_row,
    parse_id, revision_with_content, sha256, tidy_line,
};
use super::journal::Journal;
use super::stated::stated_in_file;
use super::variables::{self, WriteContext};
use super::{Actor, Error, Store, begin_write};
use crate::db::{self, Connection, DocumentRow, FileChange, FileRow, RevisionFileRow};
use crate::document::FilePath;
use crate::document::front_matter::{self, Fields, FileHeader};
use crate::document::keys::KeyList;

/// A request to add a file to a multi-file document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewFile {
    /// Document ID.
    pub document_id: String,
    /// Path inside the document folder, with or without `.md`.
    pub file: String,
    /// Markdown body, without front matter.
    pub content: String,
    /// Front matter keys: any but the server's
    /// ([`front_matter::FILE_SERVER_OWNED`] and [`front_matter::KEY_IDS`]).
    pub front_matter: Fields,
    /// The document revision the client last read, if it gives one.
    pub expected_revision: Option<u64>,
    /// Commit summary; the file's path when `None`.
    pub summary: Option<String>,
}

/// One live file of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    /// Path inside the document folder, without `.md`; the main file's
    /// stem for the main file.
    pub file: String,
    /// Whether this is the main file.
    pub main: bool,
    /// The document revision at which the file last changed.
    pub revision: u64,
    /// When it last changed.
    pub updated: String,
}

/// A document's files as a quick link resolves a path against them
/// (JD-138 D-12): at the latest revision or at an earlier one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkFiles {
    /// The main file's stem (then).
    pub main: String,
    /// The sub-files' paths (then), without `.md`, sorted.
    pub files: Vec<String>,
    /// At the latest revision, the paths of archived sub-files no live file
    /// has (ignoring case); empty at an earlier revision.
    pub archived: Vec<String>,
    /// The document's type, whose short forms (JD-138 D-14) a one-part
    /// path may be.
    pub doc_type: String,
    /// The first headings of the live sub-files as they are now, by their
    /// path in lower case, at any revision (JD-138 D-13).
    pub headings: std::collections::BTreeMap<String, String>,
}

/// What a quick link's path names among a document's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileMatch<'a> {
    /// One file.
    Found(&'a str),
    /// A short form two or more files fit.
    Ambiguous(Vec<&'a str>),
    /// None.
    Missing,
}

impl LinkFiles {
    /// The file `path` names (JD-138 D-12): the file with exactly that
    /// path, then, for a one-part path, the file a short form names
    /// (D-14), then the file with that path in another case. The main
    /// file's stem is not looked at. `key_list` gives the key list of the
    /// document's project as it is now, for the short forms; it is called
    /// only when a one-part path matches no file exactly (AMD01-REQ-02),
    /// and `None` skips the short-form step.
    #[must_use]
    pub fn find(
        &self,
        path: &str,
        key_list: impl FnOnce() -> Option<Arc<KeyList>>,
    ) -> FileMatch<'_> {
        if let Some(exact) = self.files.iter().find(|f| *f == path) {
            return FileMatch::Found(exact);
        }
        if !path.contains('/')
            && let Some(list) = key_list()
            && let Some(named) = list.short_form_files(&self.doc_type, path, &self.files)
        {
            match named.as_slice() {
                [] => {}
                [one] => return FileMatch::Found(one),
                _ => return FileMatch::Ambiguous(named),
            }
        }
        self.files
            .iter()
            .find(|f| f.eq_ignore_ascii_case(path))
            .map_or(FileMatch::Missing, |f| FileMatch::Found(f))
    }
}

/// The folder of a multi-file document's main file `row.path`, e.g.
/// `joedocs/plans/Roadmap`.
pub(super) fn folder(row: &DocumentRow) -> &str {
    row.path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The main file's stem, which is also the folder's name.
pub(super) fn main_stem(row: &DocumentRow) -> &str {
    let folder = folder(row);
    folder.rsplit_once('/').map_or(folder, |(_, name)| name)
}

/// The vault path of the file `path` (without `.md`) in `row`'s folder.
pub(super) fn vault_path(row: &DocumentRow, path: &str) -> String {
    format!("{}/{path}.md", folder(row))
}

fn file_integrity(row: &DocumentRow, file: &FileRow) -> Error {
    Error::Integrity {
        id: row.id.clone(),
        path: vault_path(row, &file.path),
    }
}

/// Reads a sub-file and checks it is the one the index recorded.
pub(super) fn read_verified_file(
    home: &Path,
    row: &DocumentRow,
    file: &FileRow,
) -> Result<String, Error> {
    let path = home.join(vault_path(row, &file.path));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(file_integrity(row, file));
        }
        Err(error) => return Err(Error::io("read", &path)(error)),
    };
    if sha256(&bytes) != file.content_sha256 {
        return Err(file_integrity(row, file));
    }
    String::from_utf8(bytes).map_err(|_| file_integrity(row, file))
}

/// Checks every live sub-file of `row` against the index, so a document
/// with a file changed by hand is not written to.
pub(super) fn verify_files(conn: &Connection, home: &Path, row: &DocumentRow) -> Result<(), Error> {
    for file in db::live_files(conn, &row.id)? {
        read_verified_file(home, row, &file)?;
    }
    Ok(())
}

/// The main file and the live sub-files at document revision `revision`,
/// replayed from the recorded file changes: the main file's stem and the
/// revision it last changed at, and each sub-file's path and revision by
/// its case-folded path.
pub(super) struct AtRevision {
    pub(super) main: Option<(String, u64)>,
    pub(super) files: BTreeMap<String, (String, u64)>,
}

pub(super) fn files_at(changes: &[RevisionFileRow], revision: u64) -> AtRevision {
    let mut at = AtRevision {
        main: None,
        files: BTreeMap::new(),
    };
    for change in changes.iter().filter(|c| c.revision <= revision) {
        if change.main {
            at.main = Some((change.path.clone(), change.revision));
            continue;
        }
        let key = change.path.to_lowercase();
        match change.change {
            FileChange::Added | FileChange::Modified => {
                at.files.insert(key, (change.path.clone(), change.revision));
            }
            FileChange::Renamed => {
                if let Some(from) = &change.from_path {
                    at.files.remove(&from.to_lowercase());
                }
                at.files.insert(key, (change.path.clone(), change.revision));
            }
            FileChange::Removed => {
                at.files.remove(&key);
            }
        }
    }
    at
}

/// The main-file changes of a document's revisions from before it became
/// multi-file (`revisions`, oldest first), so that its file history covers
/// them: `added` for `create` and `unarchive`, `removed` for `archive`,
/// `renamed` when the file name changed, `modified` otherwise. Both
/// `document convert` and a rebuild of the index record them, from the same
/// revisions, so the two agree.
pub(super) fn backfill_main(revisions: &[db::RevisionRow]) -> Vec<RevisionFileRow> {
    let mut rows = Vec::with_capacity(revisions.len());
    let mut previous: Option<String> = None;
    for revision in revisions {
        let stem = super::documents::stem_of(&revision.path).to_owned();
        let (change, from) = match revision.action.as_str() {
            "create" | "unarchive" => (FileChange::Added, None),
            "archive" => (FileChange::Removed, None),
            _ => match &previous {
                Some(before) if *before != stem => (FileChange::Renamed, Some(before.clone())),
                _ => (FileChange::Modified, None),
            },
        };
        previous = (change != FileChange::Removed).then(|| stem.clone());
        rows.push(RevisionFileRow {
            document_id: revision.document_id.clone(),
            revision: revision.revision,
            path: stem,
            main: true,
            change,
            from_path: from,
        });
    }
    rows
}

/// The paths of `row`'s live sub-files at revision `wanted`, sorted.
pub(super) fn live_paths_at(
    conn: &Connection,
    row: &DocumentRow,
    wanted: u64,
) -> Result<Vec<String>, Error> {
    if wanted == row.revision {
        return Ok(db::live_files(conn, &row.id)?
            .into_iter()
            .map(|f| f.path)
            .collect());
    }
    let changes = db::revision_files(conn, &row.id)?;
    let mut paths: Vec<String> = files_at(&changes, wanted)
        .files
        .into_values()
        .map(|(path, _)| path)
        .collect();
    paths.sort();
    Ok(paths)
}

/// Checks a new file for `row`, a multi-file document, before anything is
/// written: the document is not behind `expected_revision`, the path is
/// valid and free (ignoring case, in the index and on disk), the document
/// has room, and none of its files was changed by hand.
fn check_new_file(
    conn: &Connection,
    home: &Path,
    max_files: u64,
    row: &DocumentRow,
    request: &NewFile,
) -> Result<FilePath, Error> {
    let path = check_new_path(conn, home, max_files, row, request)?;
    super::documents::read_verified(home, row)?;
    for file in &db::live_files(conn, &row.id)? {
        read_verified_file(home, row, file)?;
    }
    super::beside::verify(conn, home, row)?;
    Ok(path)
}

/// The checks of [`check_new_file`] but the files' integrity, so they can
/// run against the row a single-file document would have once converted.
fn check_new_path(
    conn: &Connection,
    home: &Path,
    max_files: u64,
    row: &DocumentRow,
    request: &NewFile,
) -> Result<FilePath, Error> {
    if let Some(expected) = request.expected_revision
        && expected > row.revision
    {
        return Err(Error::Conflict {
            id: row.id.clone(),
            expected,
            current: row.revision,
        });
    }
    let path = file_path(row, &request.file)?;
    let live = db::live_files(conn, &row.id)?;
    if live.iter().any(|f| f.path.to_lowercase() == path.key()) {
        return Err(Error::AlreadyExists(format!("file {path} in {}", row.id)));
    }
    refuse_folder_case("file", row, &path.as_str(), live_paths(&live))?;
    if live.len() as u64 >= max_files {
        return Err(Error::invalid(
            "documents.max_files",
            format!(
                "{} already has {} files besides its main file, the most allowed",
                row.id,
                live.len()
            ),
        ));
    }
    let vault = vault_path(row, &path.as_str());
    super::vault::refuse_unknown(home, &vault)?;
    Ok(path)
}

/// The text of a new sub-file of `row` at `revision`, with its size checked.
fn new_file_text(
    row: &DocumentRow,
    revision: u64,
    vars: &WriteContext<'_>,
    request: &NewFile,
    path: &str,
    max_document_bytes: u64,
) -> Result<String, Error> {
    super::documents::check_questions(None, &request.content)?;
    let mut extra = Fields::new();
    super::legacy_keys::refuse_file_input(&request.front_matter, "")?;
    front_matter::apply_file(
        &mut extra,
        &variables::fill(&request.front_matter, vars)?,
        &[],
    )
    .map_err(|e| Error::invalid("front_matter", e.0))?;
    if let Some(guard) = vars.keys {
        guard.check(
            &row.doc_type,
            Some(path),
            &Fields::new(),
            &extra,
            Some(vars.actor),
        )?;
    }
    // Created now by the writer, with its key ID, as a main file is
    // (JD-152).
    let key = vars
        .actor
        .key_id()
        .map(|key| serde_json::Value::from(key.to_owned()));
    super::file_changes::stamp_key(&mut extra, "created_by_key", key.clone());
    super::file_changes::stamp_key(&mut extra, "updated_by_key", key);
    let header = FileHeader {
        document: row.id.clone(),
        revision,
        updated: vars.now.to_owned(),
        created: vars.now.to_owned(),
        created_by: vars.actor.name().to_owned(),
        updated_by: vars.actor.name().to_owned(),
        client: vars.actor.client().to_owned(),
    };
    let text = front_matter::render_file(&header, &extra, &request.content)
        .map_err(|e| Error::invalid("front_matter", e.0))?;
    let size = text.len() as u64;
    if size > max_document_bytes {
        return Err(Error::TooLarge {
            size,
            limit: max_document_bytes,
        });
    }
    Ok(text)
}

/// Whether `file` names `row`'s main file: its stem in any case, with or
/// without a `.md` suffix in any case (JD-108 AMD03-REQ-02). Every check
/// of a `file` against the main file uses it.
pub(super) fn is_main_name(row: &DocumentRow, file: &str) -> bool {
    let name = file
        .len()
        .checked_sub(3)
        .and_then(|at| Some((file.get(..at)?, file.get(at..)?)))
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case(".md"))
        .map_or(file, |(stem, _)| stem);
    name.to_lowercase() == main_stem(row).to_lowercase()
}

fn multifile_row(row: &DocumentRow) -> Result<(), Error> {
    if row.multifile {
        Ok(())
    } else {
        Err(Error::invalid(
            "file",
            format!(
                "{0} is a single-file document; leave out file, or ask an administrator to make it multi-file with `joedocs document convert {0}`",
                row.id
            ),
        ))
    }
}

fn file_path(row: &DocumentRow, file: &str) -> Result<FilePath, Error> {
    FilePath::parse_client(file, main_stem(row)).map_err(|message| Error::invalid("file", message))
}

impl Store {
    /// A live document's index entry, with its files counted, without
    /// reading its file.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`] and database errors.
    pub fn document_info(&self, id: &str) -> Result<super::DocumentInfo, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        document_info(&self.conn, &row)
    }

    /// Adds a sub-file to a multi-file document as a new revision. A
    /// single-file document is first converted, as [`Store::convert`] does,
    /// under the same write lock and only once every check has passed: two
    /// revisions, `convert` then `create_file`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad path or front matter, or too
    /// many files; [`Error::AlreadyExists`] when the
    /// path is taken (ignoring case) by a live file or by a file the index
    /// does not know; [`Error::Conflict`] when `expected_revision` is ahead
    /// of the document; [`Error::Integrity`] when a file of the document was
    /// changed by hand; and the errors of [`Store::create`].
    pub fn create_file(&mut self, actor: &Actor, request: &NewFile) -> Result<Changed, Error> {
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        // Under the write lock (JD-124 AMD01-REQ-06).
        let guard = self.key_guard_for(&request.document_id)?;
        let id = parse_id(&request.document_id)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let vars = WriteContext {
            actor,
            now: &now,
            keys: guard.as_ref(),
            restore_keys: None,
        };
        let mut tx = conn.transaction()?;
        let mut row = live_row(&tx, &id)?;
        if !row.multifile {
            // Every check first, against the row it would have once
            // converted; then the convert revision, then the file's.
            let future = converted_row(&tx, &paths.home, &row)?;
            let path = check_new_path(&tx, &paths.home, settings.max_files, &future, request)?;
            new_file_text(
                &future,
                future.revision + 2,
                &vars,
                request,
                &path.as_str(),
                settings.max_document_bytes,
            )?;
            drop(tx);
            convert_locked(conn, paths, settings, history.as_ref(), actor, at, &id)?;
            tx = conn.transaction()?;
            row = live_row(&tx, &id)?;
        }
        let path = check_new_file(&tx, &paths.home, settings.max_files, &row, request)?;
        let vault = vault_path(&row, &path.as_str());

        row.revision += 1;
        row.updated_at.clone_from(&now);
        actor.name().clone_into(&mut row.updated_by);
        actor.client().clone_into(&mut row.client);
        let text = new_file_text(
            &row,
            row.revision,
            &vars,
            request,
            &path.as_str(),
            settings.max_document_bytes,
        )?;
        db::save_document(&tx, &row)?;
        let mut file = FileRow {
            id: 0,
            document_id: row.id.clone(),
            path: path.as_str(),
            revision: row.revision,
            created_at: now.clone(),
            created_by: actor.name().to_owned(),
            created_by_key: actor.key_id().map(str::to_owned),
            updated_at: now.clone(),
            updated_by: actor.name().to_owned(),
            client: actor.client().to_owned(),
            content_sha256: sha256(text.as_bytes()),
            archived_at: None,
            archived_by: None,
        };
        file.id = db::insert_file(&tx, &file)?;
        let parsed = front_matter::parse(&text).map_err(|e| Error::invalid("front_matter", e.0))?;
        db::index_file(&tx, &file, &parsed.fields, parsed.body)?;

        let mut journal = Journal::default();
        journal.write(&paths.home.join(&vault), text.as_bytes())?;
        let summary = tidy_line(request.summary.as_deref()).unwrap_or_else(|| path.as_str());
        let touched = [FileTouch {
            path: path.as_str(),
            main: false,
            change: FileChange::Added,
            from: None,
        }];
        let commit = Change {
            row: &row,
            at,
            action: Action::CreateFile,
            summary: &summary,
            actor,
            paths: &[&vault],
            files: &touched,
            stamped: false,
        };
        finish(tx, history.as_ref(), journal, &commit)?;
        let decided = stated_in_file(&file.path, &request.front_matter, None, &parsed.fields);
        let changed = Changed {
            id: row.id,
            revision: row.revision,
            path: vault,
            file: Some(path.as_str()),
            front_matter: parsed.fields,
            warnings: super::key_files::warnings_of(guard.as_ref()),
        };
        Ok(self.with_stated(actor, changed, &decided))
    }

    /// Reads one file of a multi-file document: the latest revision, or
    /// the file as it was at document revision `version`. Naming the main
    /// file's stem reads the main file, as [`Store::get`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a single-file document or a bad path,
    /// [`Error::FileNotFound`] when the document has no such file (then),
    /// and the errors of [`Store::get`].
    pub fn get_file(&self, id: &str, file: &str, version: Option<u64>) -> Result<Fetched, Error> {
        let parsed_id = parse_id(id)?;
        let row = live_row(&self.conn, &parsed_id)?;
        multifile_row(&row)?;
        if is_main_name(&row, file) {
            let mut fetched = self.get(id, version)?;
            fetched.file = Some(main_stem(&row).to_owned());
            return Ok(fetched);
        }
        let path = file_path(&row, file)?;
        let wanted = version.unwrap_or(row.revision);
        let revision = revision_with_content(&self.conn, &row, wanted, "version")?;
        let not_found = |at: String| Error::FileNotFound {
            id: row.id.clone(),
            file: path.as_str(),
            at,
        };
        let (stored, markdown) = if wanted == row.revision {
            let found = db::live_files(&self.conn, &row.id)?
                .into_iter()
                .find(|f| f.path.to_lowercase() == path.key())
                .ok_or_else(|| not_found(String::new()))?;
            let markdown = match read_verified_file(&self.paths.home, &row, &found) {
                Ok(text) => text,
                Err(error) => {
                    tracing::warn!(%error, "serving the committed file instead of the vault's");
                    self.committed_file(&row, &revision.commit_id, &vault_path(&row, &found.path))?
                }
            };
            (found.path, markdown)
        } else {
            let changes = db::revision_files(&self.conn, &row.id)?;
            let (stored, _) = files_at(&changes, wanted)
                .files
                .remove(&path.key())
                .ok_or_else(|| not_found(format!(" at revision {wanted}")))?;
            let folder = revision.path.rsplit_once('/').map_or("", |(f, _)| f);
            let markdown =
                self.committed_file(&row, &revision.commit_id, &format!("{folder}/{stored}.md"))?;
            (stored, markdown)
        };
        let files = live_paths_at(&self.conn, &row, wanted)?;
        Ok(Fetched {
            document: document_info(&self.conn, &row)?,
            revision: revision.into(),
            markdown,
            file: Some(stored),
            files,
        })
    }

    fn committed_file(&self, row: &DocumentRow, commit: &str, path: &str) -> Result<String, Error> {
        let bytes = self.history.show(commit, path)?;
        String::from_utf8(bytes).map_err(|_| integrity(row))
    }

    /// The files of the live document `id` at the latest revision, or at
    /// revision `version` (replayed from the recorded file changes, never
    /// the history), for a quick link (JD-138 D-12), with the live files'
    /// headings (D-13). Reads no file and no history (AMD01-REQ-02): the
    /// short forms come from [`Store::link_key_list`], only when needed.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`], an invalid ID, and
    /// database errors.
    pub fn link_files(&self, id: &str, version: Option<u64>) -> Result<LinkFiles, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        let stem = if row.multifile {
            main_stem(&row).to_owned()
        } else {
            super::documents::stem_of(&row.path).to_owned()
        };
        let mut found = self.link_files_of(&row, stem, version)?;
        found.doc_type.clone_from(&row.doc_type);
        found.headings = db::file_headings(&self.conn, &row.id)?
            .into_iter()
            .collect();
        Ok(found)
    }

    /// The key list of the project of the live document `id` as it is now,
    /// for the short forms of its quick links (JD-138 D-14): the one step
    /// of resolving a quick link's path that may read the history (A-02), at
    /// the first use after a start or a key file change, so callers ask only
    /// when a short form is needed, once per project.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`], an invalid ID, and
    /// history and database errors.
    pub fn link_key_list(&self, id: &str) -> Result<Arc<KeyList>, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        self.document_key_list(&row.id)
    }

    /// [`Store::link_files`] without the type and the headings.
    fn link_files_of(
        &self,
        row: &DocumentRow,
        stem: String,
        version: Option<u64>,
    ) -> Result<LinkFiles, Error> {
        match version.filter(|v| *v != row.revision) {
            None => {
                let mut files = Vec::new();
                let mut archived = Vec::new();
                for file in db::files_of(&self.conn, &row.id)? {
                    if file.archived_at.is_none() {
                        files.push(file.path);
                    } else {
                        archived.push(file.path);
                    }
                }
                files.sort();
                archived.retain(|gone| !files.iter().any(|f| f.eq_ignore_ascii_case(gone)));
                archived.sort();
                archived.dedup();
                Ok(LinkFiles {
                    main: stem,
                    files,
                    archived,
                    ..LinkFiles::default()
                })
            }
            Some(wanted) => {
                let changes = db::revision_files(&self.conn, &row.id)?;
                let at = files_at(&changes, wanted);
                let mut files: Vec<String> = at.files.into_values().map(|(path, _)| path).collect();
                files.sort();
                Ok(LinkFiles {
                    main: at.main.map_or(stem, |(main, _)| main),
                    files,
                    ..LinkFiles::default()
                })
            }
        }
    }

    /// Lists a document's live files: the main file first, then the
    /// sub-files by path; at document revision `version` when given.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`], [`Error::Invalid`]
    /// for a revision that does not exist, and storage errors.
    pub fn list_files(&self, id: &str, version: Option<u64>) -> Result<Vec<FileInfo>, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        let wanted = version.unwrap_or(row.revision);
        revision_with_content(&self.conn, &row, wanted, "version")?;
        let time = |revision: u64| -> Result<String, Error> {
            Ok(db::get_revision(&self.conn, &row.id, revision)?
                .map(|r| r.created_at)
                .unwrap_or_default())
        };
        if !row.multifile || wanted == row.revision {
            let mut files = vec![FileInfo {
                file: if row.multifile {
                    main_stem(&row).to_owned()
                } else {
                    super::documents::stem_of(&row.path).to_owned()
                },
                main: true,
                revision: if row.multifile {
                    row.main_revision
                } else {
                    wanted
                },
                updated: time(if row.multifile {
                    row.main_revision
                } else {
                    wanted
                })?,
            }];
            if row.multifile {
                files.extend(
                    db::live_files(&self.conn, &row.id)?
                        .into_iter()
                        .map(|f| FileInfo {
                            file: f.path,
                            main: false,
                            revision: f.revision,
                            updated: f.updated_at,
                        }),
                );
            }
            return Ok(files);
        }
        let changes = db::revision_files(&self.conn, &row.id)?;
        let at = files_at(&changes, wanted);
        let mut files = Vec::with_capacity(at.files.len() + 1);
        if let Some((stem, revision)) = at.main {
            files.push(FileInfo {
                file: stem,
                main: true,
                revision,
                updated: time(revision)?,
            });
        }
        let mut subs: Vec<(String, u64)> = at.files.into_values().collect();
        subs.sort();
        for (file, revision) in subs {
            files.push(FileInfo {
                file,
                main: false,
                revision,
                updated: time(revision)?,
            });
        }
        Ok(files)
    }
}

/// Refuses `path` for a file of `row` when one of its folders differs only
/// in case from a folder of `used` (the document's live files), which a
/// case-insensitive file system would hold as one folder.
///
/// # Errors
///
/// Returns [`Error::Invalid`] for `field`, naming both spellings.
pub(super) fn refuse_folder_case<'a>(
    field: &'static str,
    row: &DocumentRow,
    path: &str,
    used: impl IntoIterator<Item = &'a str>,
) -> Result<(), Error> {
    match crate::document::folder_case_clash(path, used) {
        Some((ours, theirs)) => Err(Error::invalid(
            field,
            folder_case_message(&ours, &theirs, &row.id),
        )),
        None => Ok(()),
    }
}

/// The message of a [`refuse_folder_case`] refusal.
pub(super) fn folder_case_message(ours: &str, theirs: &str, id: &str) -> String {
    format!("folder {ours} differs only in case from {theirs}, which {id} already uses")
}

/// The paths of `files`, for [`refuse_folder_case`].
pub(super) fn live_paths(files: &[FileRow]) -> impl Iterator<Item = &str> {
    files.iter().map(|f| f.path.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(
        revision: u64,
        path: &str,
        main: bool,
        kind: FileChange,
        from: Option<&str>,
    ) -> RevisionFileRow {
        RevisionFileRow {
            document_id: "JD-1".into(),
            revision,
            path: path.into(),
            main,
            change: kind,
            from_path: from.map(str::to_owned),
        }
    }

    #[test]
    fn files_at_a_revision_follow_adds_changes_renames_and_removals() {
        let changes = [
            change(1, "Roadmap", true, FileChange::Added, None),
            change(2, "a", false, FileChange::Added, None),
            change(3, "b", false, FileChange::Added, None),
            change(4, "A2", false, FileChange::Renamed, Some("a")),
            change(5, "b", false, FileChange::Removed, None),
            change(6, "Roadmap", true, FileChange::Modified, None),
            change(6, "A2", false, FileChange::Modified, None),
        ];
        let names =
            |at: &AtRevision| -> Vec<(String, u64)> { at.files.values().cloned().collect() };
        let at = files_at(&changes, 3);
        assert_eq!(at.main, Some(("Roadmap".into(), 1)));
        assert_eq!(names(&at), [("a".into(), 2), ("b".into(), 3)]);
        assert_eq!(
            names(&files_at(&changes, 4)),
            [("A2".into(), 4), ("b".into(), 3)]
        );
        let at = files_at(&changes, 6);
        assert_eq!(at.main, Some(("Roadmap".into(), 6)));
        assert_eq!(names(&at), [("A2".into(), 6)]);
    }
}
