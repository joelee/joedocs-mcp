//! Administrator-only file operations (never MCP tools): converting a
//! single-file document into a multi-file one, moving a file to another
//! multi-file document, and restoring one file as it was at an earlier
//! revision.

use std::fmt::Write as _;
use std::sync::Arc;

use rusqlite::Transaction;

use super::documents::{
    Action, Change, Changed, FILE_TRAILER, FileTouch, Layout, choose_path, finish, integrity,
    live_row, main_touch, parse_id, read_verified, revision_with_content, write_revision,
};
use super::file_changes::{
    FileDraft, bump, new_row, parse_path, remove_empty_dirs, render, require_multifile, save,
    verify_all,
};
use super::files::{files_at, main_stem, read_verified_file, vault_path};
use super::folders::clean_after_move;
use super::identity::FileHistory;
use super::journal::Journal;
use super::relink::{self, Plan, Relinked, RenamedFile, Written};
use super::{Actor, Capability, Error, Roles, Settings, Store, begin_write};
use crate::db::{self, DocumentRow, FileChange, FileRow, RevisionFileRow, RevisionRow};
use crate::document::keys::KeyList;
use crate::document::{DocumentId, front_matter};
use crate::history::{Commit, History};

/// The trailer naming the document a file moved to.
pub(super) const TARGET_DOCUMENT: &str = "JoeDocs-Target-Document";
/// The trailer giving the target document's new revision.
pub(super) const TARGET_REVISION: &str = "JoeDocs-Target-Revision";
/// The trailer giving the file's path in the target document.
pub(super) const TARGET_FILE: &str = "JoeDocs-Target-File";

/// How [`Store::move_file_with`] moves a file, and for whom.
#[derive(Debug, Clone, Copy, Default)]
pub struct MoveOptions<'a> {
    /// Rewrite the quick links to the file.
    pub rewrite_links: bool,
    /// The roles of the person who moves it, checked on the document it
    /// joins; `None` for the command line on the server, which may do all.
    pub mover: Option<&'a Roles>,
}

/// The result of [`Store::move_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedFile {
    /// The document the file left.
    pub source: String,
    /// Its latest revision: the move's, or the one after it that rewrote
    /// its links.
    pub source_revision: u64,
    /// The document the file joined.
    pub target: String,
    /// Its latest revision, as the source's.
    pub target_revision: u64,
    /// The file's path in the target document, without `.md`.
    pub file: String,
    /// Its vault path.
    pub path: String,
    /// The documents whose links to the file were rewritten: the source and
    /// the target when theirs were, then the others in document order.
    /// Empty without `rewrite_links` or when no link was found.
    pub relinked: Vec<Relinked>,
}

/// The row `row` (a single-file document) would have once converted: the
/// folder path [`Store::convert`] would choose, and `multifile`; its
/// revision is unchanged. Checks its file was not changed by hand, so a
/// file tool can run every check before it converts.
pub(super) fn converted_row(
    conn: &rusqlite::Connection,
    home: &std::path::Path,
    row: &DocumentRow,
) -> Result<DocumentRow, Error> {
    let text = read_verified(home, row)?;
    let parsed = front_matter::parse(&text).map_err(|_| integrity(row))?;
    super::legacy_keys::refuse_main(row, &parsed.fields)?;
    let mut future = row.clone();
    future.path = choose_path(
        conn,
        home,
        &row.project,
        &row.doc_type,
        &row.title,
        &row.id,
        None,
        &Layout::Folder(&[]),
    )?;
    future.multifile = true;
    Ok(future)
}

/// [`Store::convert`] with the write lock already held, so a file tool can
/// convert a document and then add its files under the same lock.
pub(super) fn convert_locked(
    conn: &mut rusqlite::Connection,
    paths: &super::Paths,
    settings: &super::Settings,
    history: &dyn History,
    actor: &Actor,
    at: jiff::Timestamp,
    id: &DocumentId,
) -> Result<Changed, Error> {
    let now = crate::clock::format_timestamp(at);
    let tx = conn.transaction()?;
    let mut row = live_row(&tx, id)?;
    if row.multifile {
        return Err(Error::invalid(
            "document_id",
            format!("{} is already a multi-file document", row.id),
        ));
    }
    let text = read_verified(&paths.home, &row)?;
    let parsed = front_matter::parse(&text).map_err(|_| integrity(&row))?;
    super::legacy_keys::refuse_main(&row, &parsed.fields)?;
    let extra = front_matter::extras(&parsed.fields);
    let old_path = row.path.clone();
    row.path = choose_path(
        &tx,
        &paths.home,
        &row.project,
        &row.doc_type,
        &row.title,
        &row.id,
        None,
        &Layout::Folder(&[]),
    )?;
    row.multifile = true;
    row.revision += 1;
    row.main_revision = row.revision;
    now.clone_into(&mut row.updated_at);
    actor.name().clone_into(&mut row.updated_by);
    actor.client().clone_into(&mut row.client);
    let (row, fields, journal) = write_revision(
        &tx,
        &paths.home,
        settings,
        row,
        &extra,
        parsed.body,
        Some(&old_path),
        actor.key_id(),
    )?;
    // Its file history covers the revisions before it became multi-file.
    let mut earlier = db::list_revisions(&tx, &row.id, 0, row.revision)?;
    earlier.reverse();
    for change in super::files::backfill_main(&earlier) {
        db::insert_revision_file(&tx, &change)?;
    }
    let touched = main_touch(&row, FileChange::Added);
    let commit = Change {
        row: &row,
        at,
        action: Action::Convert,
        summary: "single file → folder",
        actor,
        paths: &[&old_path, &row.path],
        files: &touched,
        stamped: false,
    };
    finish(tx, history, journal, &commit)?;
    clean_after_move(&paths.home, &old_path, Some(&row.path));
    Ok(Changed {
        id: row.id.clone(),
        revision: row.revision,
        path: row.path.clone(),
        file: None,
        front_matter: fields,
        warnings: Vec::new(),
    })
}

impl Store {
    /// Turns a single-file document into a multi-file one: its file moves
    /// from `<type>/<stem>.md` to `<type>/<stem>/<stem>.md` as one new
    /// revision, keeping its ID, history, front matter and body.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a document that is already
    /// multi-file, [`Error::AlreadyExists`] when no folder name is free,
    /// [`Error::Integrity`] when its file was changed by hand, and storage
    /// errors.
    pub fn convert(&mut self, actor: &Actor, id: &str) -> Result<Changed, Error> {
        let id = parse_id(id)?;
        let at = self.clock.now();
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let _lock = begin_write(paths, conn, history.as_ref())?;
        convert_locked(conn, paths, settings, history.as_ref(), actor, at, &id)
    }
    /// Moves a sub-file to another multi-file document, as `as_file` or
    /// under its own path, in one commit that raises both documents'
    /// revisions. The file's front matter then names the target.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] when either document is single-file, they
    /// are the same, the path is bad or the main file's, or the target has
    /// no room; [`Error::FileNotFound`]; [`Error::AlreadyExists`] when the
    /// path is taken in the target; [`Error::Integrity`] when a file of
    /// either document was changed by hand; and storage errors.
    pub fn move_file(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        to: &str,
        as_file: Option<&str>,
    ) -> Result<MovedFile, Error> {
        self.move_file_with(actor, id, file, to, as_file, MoveOptions::default())
    }

    /// [`Store::move_file`] that, with `rewrite_links`, also changes the
    /// quick links to the file in every live document of the project it
    /// leaves, and in its own text, to its new document and path (JD-164
    /// D-19): in its own text in the move's revision, and in one `relink`
    /// revision of each document with such a link in another file, the two
    /// of the move included. Those are a second commit, recorded with the
    /// move's or not at all (AMD02-D-02).
    ///
    /// With `mover`, a person's roles, it also checks that they may write
    /// to the document the file joins (JD-164 AMD01-REQ-01). The caller
    /// checks the role on the one it leaves.
    ///
    /// # Errors
    ///
    /// Those of [`Store::move_file`]; with `mover`, [`Error::NotFound`] for
    /// a joined document in a project hidden from them, as for a missing
    /// one, and [`Error::RoleRequired`] without the writer role there; and
    /// with `rewrite_links`, [`Error::Integrity`] when a file of a document
    /// with such a link was changed by hand, and [`Error::Invalid`] on
    /// `rewrite_links` when a rewritten file would be too large or a link
    /// cannot name the new path or has a comment inside the old one.
    pub fn move_file_with(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        to: &str,
        as_file: Option<&str>,
        options: MoveOptions<'_>,
    ) -> Result<MovedFile, Error> {
        let ids = move_ids(id, to)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let short_forms = options
            .rewrite_links
            .then(|| self.short_form_list(id))
            .flatten();
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let home = &paths.home;
        let tx = conn.transaction()?;
        let documents = (&ids.0, &ids.1);
        let mut moving = checked_move(
            &tx,
            home,
            settings,
            documents,
            (file, as_file),
            options.mover,
        )?;
        let (plans, own_links) = if options.rewrite_links {
            moving.rewrite_links(&tx, home, short_forms)?
        } else {
            (Vec::new(), false)
        };
        let Moving {
            mut source,
            mut target,
            mut file,
            draft,
            new,
            ..
        } = moving;
        let old_vault = vault_path(&source, &file.path);
        let new_vault = vault_path(&target, &new);

        bump(&tx, &mut source, actor, &now)?;
        bump(&tx, &mut target, actor, &now)?;
        let rendered = render(&target, &file, actor, &now, &draft, settings).map_err(|error| {
            if options.rewrite_links {
                relink::too_large(&target.id, relink::REWRITING, error)
            } else {
                error
            }
        })?;
        let old = std::mem::replace(&mut file.path, new);
        target.id.clone_into(&mut file.document_id);
        save(&tx, &target, actor, &mut file, &rendered)?;
        let mut journal = Journal::default();
        journal.write(&home.join(&new_vault), rendered.as_bytes())?;
        journal.remove(&home.join(&old_vault))?;
        let plans = relink::after_move(plans, [&source, &target]);
        let (links_journal, rewritten) = relink::write(&tx, home, settings, actor, &now, plans)?;
        let moved = Move {
            source: &source,
            target: &target,
            old: &old,
            new: &file.path,
            vaults: [&old_vault, &new_vault],
            rewritten: &rewritten,
        };
        finish_move(
            tx,
            history.as_ref(),
            journal.then(links_journal),
            &moved,
            at,
            actor,
        )?;
        remove_empty_dirs(home, &source, &old_vault);
        let latest = |row: &DocumentRow| {
            let written = rewritten.iter().find(|w| w.row.id == row.id);
            written.map_or(row.revision, |w| w.row.revision)
        };
        let (source_revision, target_revision) = (latest(&source), latest(&target));
        let mut relinked = relink::refreshed(rewritten);
        if own_links && target_revision == target.revision {
            // The target's only links are in the moved file; it comes after
            // the source.
            let own = Relinked {
                document_id: target.id.clone(),
                revision: target_revision,
            };
            relinked.insert(usize::from(source_revision != source.revision), own);
        }
        Ok(MovedFile {
            source: source.id,
            source_revision,
            target: target.id,
            target_revision,
            file: file.path,
            path: new_vault,
            relinked,
        })
    }

    /// Brings back one sub-file as it was at document revision `version`
    /// (named by its path then), as one new revision: its content then, at
    /// its path then. It works whether the file has since changed, been
    /// renamed, been archived, or been archived and brought back.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FileNotFound`] when the document had no such file
    /// then, [`Error::Invalid`] when the file is already as it was,
    /// [`Error::AlreadyExists`] when another live file holds its path then,
    /// and the errors of [`Store::update_file`].
    pub fn restore_file(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        version: u64,
    ) -> Result<Changed, Error> {
        let id = parse_id(id)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        // Under the write lock (JD-131), for the legacy keys (JD-130).
        let list = self.document_key_list(&id.to_string())?;
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let tx = conn.transaction()?;
        let mut row = live_row(&tx, &id)?;
        require_multifile(&row, "document_id")?;
        let RestorePlan {
            mut target,
            from,
            change,
            draft,
            path_then,
        } = plan_restore(
            &tx,
            history.as_ref(),
            &paths.home,
            (settings.max_files, &list),
            &row,
            file,
            version,
        )?;
        if change == FileChange::Added {
            now.clone_into(&mut target.created_at);
            actor.name().clone_into(&mut target.created_by);
        }
        let new_vault = vault_path(&row, &path_then);

        bump(&tx, &mut row, actor, &now)?;
        let rendered = render(&row, &target, actor, &now, &draft, settings)?;
        let old_vault = vault_path(&row, &target.path);
        path_then.clone_into(&mut target.path);
        save(&tx, &row, actor, &mut target, &rendered)?;
        let mut journal = Journal::default();
        if from.is_some() {
            journal.rename(&paths.home.join(&old_vault), &paths.home.join(&new_vault))?;
        }
        journal.write(&paths.home.join(&new_vault), rendered.as_bytes())?;
        let touched = [FileTouch {
            path: target.path.clone(),
            main: false,
            change,
            from,
        }];
        let summary = format!("{} to revision {version}", target.path);
        let commit = Change {
            row: &row,
            at,
            action: Action::RestoreFile,
            summary: &summary,
            actor,
            paths: &[&old_vault, &new_vault],
            files: &touched,
            stamped: false,
        };
        finish(tx, history.as_ref(), journal, &commit)?;
        if old_vault != new_vault {
            remove_empty_dirs(&paths.home, &row, &old_vault);
        }
        let fields = front_matter::parse(&rendered)
            .map(|p| p.fields)
            .unwrap_or_default();
        Ok(Changed {
            id: row.id,
            revision: row.revision,
            path: new_vault,
            file: Some(target.path),
            front_matter: fields,
            warnings: Vec::new(),
        })
    }
}

/// What [`Store::restore_file`] will write: the file's row (a new one, ID
/// 0, when it was archived), its old path when it moves back, the change,
/// its draft then and its path then.
struct RestorePlan {
    target: FileRow,
    from: Option<String>,
    change: FileChange,
    draft: FileDraft,
    path_then: String,
}

/// Checks a single-file restore of `file` (its path at `version`) and plans
/// it, before anything is written. Its legacy keys come back under their
/// free names, as `list` allows (JD-130), as a folder restore's do.
fn plan_restore(
    conn: &rusqlite::Connection,
    history: &dyn History,
    home: &std::path::Path,
    (max_files, list): (u64, &crate::document::keys::KeyList),
    row: &DocumentRow,
    file: &str,
    version: u64,
) -> Result<RestorePlan, Error> {
    let then = revision_with_content(conn, row, version, "version")?;
    let changes = db::revision_files(conn, &row.id)?;
    // `file` is the path at `version`, which may be the main file's name
    // today; that collision is refused below, with `already_exists`.
    let path = crate::document::FilePath::parse(file, "")
        .map_err(|message| Error::invalid("file", message))?;
    let (path_then, _) = files_at(&changes, version)
        .files
        .remove(&path.key())
        .ok_or_else(|| Error::FileNotFound {
            id: row.id.clone(),
            file: path.as_str(),
            at: format!(" at revision {version}"),
        })?;
    // Never back to a name a client may not give (JD-137 D-04).
    crate::document::FilePath::parse_client(&path_then, "")
        .map_err(|message| Error::invalid("file", message))?;
    if !path_then.contains('/') && path_then.to_lowercase() == main_stem(row).to_lowercase() {
        return Err(Error::AlreadyExists(format!(
            "file {path_then} in {}: it is named like the main file; rename the document first",
            row.id
        )));
    }
    let live = db::live_files(conn, &row.id)?;
    verify_all(conn, home, row, &live)?;
    super::files::refuse_folder_case("file", row, &path_then, super::files::live_paths(&live))?;
    let mut draft = draft_then(history, row, &then, &path_then)?;
    let rules = list.rules_for(&row.doc_type, Some(&path_then));
    draft.extra = super::legacy_keys::restored_file(&rules, draft.extra)?;
    let files = FileHistory::of(conn, &row.id)?;
    let current = current_name(&files, &changes, version, &path_then)
        .and_then(|name| {
            live.iter()
                .find(|f| f.path.to_lowercase() == name.to_lowercase())
        })
        .cloned();
    let held = live.iter().any(|f| {
        f.path.to_lowercase() == path_then.to_lowercase()
            && Some(f.id) != current.as_ref().map(|c| c.id)
    });
    if held {
        return Err(Error::AlreadyExists(format!(
            "file {path_then} in {}; it is another file now",
            row.id
        )));
    }
    let (target, from, change) = if let Some(file) = current {
        let text = read_verified_file(home, row, &file)?;
        let current = FileDraft::of(&text).ok_or_else(|| integrity(row))?;
        if file.path == path_then && current.same_as(&draft) {
            return Err(Error::invalid(
                "version",
                format!("{path_then} is already as it was at revision {version}"),
            ));
        }
        super::legacy_keys::refuse_file(row, &file.path, &current.extra)?;
        let from = (file.path != path_then).then(|| file.path.clone());
        // Renamed back: nothing may be at that path, unless it is this very
        // file under another case on a case-insensitive filesystem.
        if from.is_some() {
            super::vault::refuse_occupied(
                home,
                &vault_path(row, &file.path),
                &vault_path(row, &path_then),
            )?;
        }
        let change = if from.is_some() {
            FileChange::Renamed
        } else {
            FileChange::Modified
        };
        (file, from, change)
    } else {
        if live.len() as u64 >= max_files {
            return Err(Error::invalid(
                "documents.max_files",
                format!("{} already has the most files allowed", row.id),
            ));
        }
        super::vault::refuse_unknown(home, &vault_path(row, &path_then))?;
        let checked = parse_path(row, &path_then, "file")?;
        (new_row(row, &checked), None, FileChange::Added)
    };
    Ok(RestorePlan {
        target,
        from,
        change,
        draft,
        path_then,
    })
}

/// A sub-file's draft as committed at revision `then` under `path`.
fn draft_then(
    history: &dyn History,
    row: &DocumentRow,
    then: &RevisionRow,
    path: &str,
) -> Result<FileDraft, Error> {
    let folder = then.path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let bytes = history.show(&then.commit_id, &format!("{folder}/{path}.md"))?;
    let text = String::from_utf8(bytes).map_err(|_| integrity(row))?;
    FileDraft::of(&text).ok_or_else(|| integrity(row))
}

/// The path, now, of the sub-file that was `path` at revision `since`,
/// following its renames; `None` when it was archived since. One that came
/// back to `path` itself is still that file, unless another one was made
/// there (`files` tells them apart); one that came back elsewhere is not
/// followed, so a restore adds a copy at `path`.
fn current_name(
    files: &FileHistory,
    changes: &[RevisionFileRow],
    since: u64,
    path: &str,
) -> Option<String> {
    let mut name = path.to_lowercase();
    let mut current = path.to_owned();
    for change in changes.iter().filter(|c| c.revision > since && !c.main) {
        match change.change {
            FileChange::Renamed
                if change
                    .from_path
                    .as_deref()
                    .map(str::to_lowercase)
                    .as_deref()
                    == Some(name.as_str()) =>
            {
                change.path.clone_into(&mut current);
                name = change.path.to_lowercase();
            }
            FileChange::Removed if change.path.to_lowercase() == name => {
                let now = files.now(path, since).ok()?;
                return (now.to_lowercase() == path.to_lowercase()).then(|| now.to_owned());
            }
            _ => {}
        }
    }
    Some(current)
}

/// The IDs of the document a file leaves and the other one it joins.
fn move_ids(id: &str, to: &str) -> Result<(DocumentId, DocumentId), Error> {
    let source = parse_id(id)?;
    let target = parse_id(to)
        .map_err(|_| Error::invalid("to", format!("\"{to}\" is not a document ID like JD-42")))?;
    if source == target {
        return Err(Error::invalid(
            "to",
            "is the same document; rename the file within it instead",
        ));
    }
    Ok((source, target))
}

/// A file about to move between documents, read and checked.
struct Moving {
    source: DocumentRow,
    /// The source's live files, the moving one included.
    live: Vec<FileRow>,
    target: DocumentRow,
    /// The file, still at its path in the source, and its text.
    file: FileRow,
    draft: FileDraft,
    /// Its path in the target, without `.md`.
    new: String,
}

impl Moving {
    /// Gives each quick link to the file in its own text its new document
    /// and path, and plans the same in every document of the project it
    /// leaves. Returns the plans, and whether its own text had one.
    fn rewrite_links(
        &mut self,
        conn: &rusqlite::Connection,
        home: &std::path::Path,
        short_forms: Option<Arc<KeyList>>,
    ) -> Result<(Vec<Plan>, bool), Error> {
        let Self {
            source,
            live,
            target,
            file,
            draft,
            new,
        } = self;
        let to = (target.id.as_str(), new.as_str());
        let renamed = RenamedFile::moved(source, live, &file.path, to, short_forms);
        let holder = format!("{}/{}", source.id, file.path);
        let body = renamed.rewrite(&holder, &draft.body)?;
        let own = body.is_some();
        if let Some(body) = body {
            draft.body = body;
        }
        let plans = relink::plan_file(conn, home, source.project_id, &renamed)?;
        Ok((plans, own))
    }
}

/// The live document `id` a file joins, for `mover` (`None` may do all).
/// One in a project hidden from them answers here, where a missing one
/// does, so that no order of the other refusals tells the two apart
/// (JD-164 AMD01-D-02).
fn joined_row(
    conn: &rusqlite::Connection,
    id: &DocumentId,
    mover: Option<&Roles>,
) -> Result<DocumentRow, Error> {
    let id = id.to_string();
    let row = db::get_document(conn, &id)?
        .filter(|row| mover.is_none_or(|roles| roles.sees(&row.project)))
        .ok_or_else(|| Error::NotFound(id.clone()))?;
    if row.archived_at.is_some() {
        return Err(Error::Archived(id));
    }
    if mover.is_some_and(|roles| !roles.allows(&row.project, Capability::Write)) {
        return Err(Error::role_required(Capability::Write, Some(&row.project)));
    }
    Ok(row)
}

/// Checks a move of `file` from one document to another, as `as_file` or
/// under its own path, by `mover`, and every file of both against the
/// index, before anything is written.
fn checked_move(
    conn: &rusqlite::Connection,
    home: &std::path::Path,
    settings: &Settings,
    (source, target): (&DocumentId, &DocumentId),
    (file, as_file): (&str, Option<&str>),
    mover: Option<&Roles>,
) -> Result<Moving, Error> {
    let source = live_row(conn, source)?;
    require_multifile(&source, "document_id")?;
    let target = joined_row(conn, target, mover)?;
    if !target.multifile {
        return Err(Error::invalid(
            "to",
            format!("{} is a single-file document", target.id),
        ));
    }
    // An existing `~` file may be moved out (JD-137 D-04).
    let path = crate::document::FilePath::parse(file, main_stem(&source))
        .map_err(|message| Error::invalid("file", message))?;
    let live = db::live_files(conn, &source.id)?;
    let file = live
        .iter()
        .find(|f| f.path.to_lowercase() == path.key())
        .cloned()
        .ok_or_else(|| Error::FileNotFound {
            id: source.id.clone(),
            file: path.as_str(),
            at: String::new(),
        })?;
    let new_path = parse_path(&target, as_file.unwrap_or(&file.path), "as")?;
    let target_live = db::live_files(conn, &target.id)?;
    if target_live
        .iter()
        .any(|f| f.path.to_lowercase() == new_path.key())
    {
        return Err(Error::AlreadyExists(format!(
            "file {new_path} in {}",
            target.id
        )));
    }
    super::files::refuse_folder_case(
        "file",
        &target,
        &new_path.as_str(),
        super::files::live_paths(&target_live),
    )?;
    let new = new_path.as_str();
    super::vault::refuse_unknown(home, &vault_path(&target, &new))?;
    if target_live.len() as u64 >= settings.max_files {
        return Err(Error::invalid(
            "documents.max_files",
            format!("{} already has the most files allowed", target.id),
        ));
    }
    verify_all(conn, home, &source, &live)?;
    verify_all(conn, home, &target, &target_live)?;
    let text = read_verified_file(home, &source, &file)?;
    let draft = FileDraft::of(&text).ok_or_else(|| integrity(&source))?;
    super::legacy_keys::refuse_file(&source, &file.path, &draft.extra)?;
    Ok(Moving {
        source,
        live,
        target,
        file,
        draft,
        new,
    })
}

/// A file moving between documents, for [`finish_move`].
struct Move<'a> {
    /// Both documents at the move's revisions.
    source: &'a DocumentRow,
    target: &'a DocumentRow,
    /// Its path in the source, and in the target, without `.md`.
    old: &'a str,
    new: &'a str,
    /// Its old and new vault paths.
    vaults: [&'a str; 2],
    /// The documents whose links to it were rewritten, at the revisions
    /// after the move's.
    rewritten: &'a [Written],
}

/// Commits a file's move between documents as one history commit naming
/// both, and the links it rewrote as a second, then records a revision of
/// each document in each, and commits the transaction. If a history commit
/// fails, neither is made, the vault files are restored and the transaction
/// rolls back.
fn finish_move(
    tx: Transaction<'_>,
    history: &dyn History,
    journal: Journal,
    moved: &Move<'_>,
    at: jiff::Timestamp,
    actor: &Actor,
) -> Result<(), Error> {
    let Move {
        source,
        target,
        old,
        new,
        vaults,
        rewritten,
    } = *moved;
    let subject = format!(
        "{} {} to {}: {old} → {new}",
        Action::MoveFile.verb(),
        source.id,
        target.id
    );
    let mut message = format!(
        "{subject}\n\nJoeDocs-Document: {}\nJoeDocs-Revision: {}\nJoeDocs-Action: {}\nJoeDocs-Client: {}\n",
        source.id,
        source.revision,
        Action::MoveFile.name(),
        actor.client(),
    );
    let _ = write!(
        message,
        "{FILE_TRAILER}: {old}.md\n{TARGET_DOCUMENT}: {}\n{TARGET_REVISION}: {}\n{TARGET_FILE}: {new}.md\n",
        target.id, target.revision
    );
    let mut commits = vec![Commit {
        paths: vaults.iter().map(|p| (*p).to_owned()).collect(),
        author: actor.name().to_owned(),
        at,
        message,
    }];
    let links = relink::moved_commit(&source.id, rewritten, actor, at);
    let summary = links.map(|(commit, summary)| {
        commits.push(commit);
        summary
    });
    let ids = history.commit_all(&commits)?;
    journal.complete();
    // One ID for each commit: the move's, and the links' when there are any.
    let (commit_id, last_id) = (&ids[0], &ids[ids.len() - 1]);
    for (row, path, change) in [
        (source, old, FileChange::Removed),
        (target, new, FileChange::Added),
    ] {
        db::insert_revision(
            &tx,
            &RevisionRow {
                document_id: row.id.clone(),
                revision: row.revision,
                commit_id: commit_id.clone(),
                path: row.path.clone(),
                action: Action::MoveFile.name().to_owned(),
                author: actor.name().to_owned(),
                client: actor.client().to_owned(),
                summary: subject.clone(),
                created_at: row.updated_at.clone(),
            },
        )?;
        db::insert_revision_file(
            &tx,
            &RevisionFileRow {
                document_id: row.id.clone(),
                revision: row.revision,
                path: path.to_owned(),
                main: false,
                change,
                from_path: None,
            },
        )?;
    }
    if let Some(summary) = summary {
        relink::record(&tx, rewritten, last_id, actor, &summary)?;
    }
    db::set_history_head(&tx, last_id)?;
    tx.commit()?;
    Ok(())
}
