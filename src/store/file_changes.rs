//! Changing the sub-files of multi-file documents: replacing, editing,
//! appending to, changing the front matter of and renaming one file, and
//! writing several files in one revision.
//!
//! A change to a file is refused with [`Error::FileConflict`] when that file
//! changed after the revision the client read (or the client's revision is
//! ahead of the document), so agents changing different files of one
//! document do not conflict. Every change checks every file of the
//! document against the index first, and changes nothing on any error.

use std::fs;
use std::path::Path;

use super::admin_files::{convert_locked, converted_row};
use super::documents::{
    Action, Change, Changed, FileTouch, FrontMatterChange, check_questions, finish, finish_with,
    live_row, parse_id, read_verified, sha256, tidy_line,
};
use super::editing::{MAX_EDITS, Replacement, appended, apply_edits};
use super::files::{folder, is_main_name, main_stem, read_verified_file, vault_path};
use super::journal::Journal;
use super::relink::{self, Plan, RenameOptions, Renamed, RenamedFile};
use super::stated::{Named, Stated, following, stated_in_file};
use super::variables::{self, WriteContext};
use super::{Actor, Error, Settings, Store, begin_write};
use crate::db::{self, Connection, DocumentRow, FileChange, FileRow};
use crate::document::front_matter::{self, Fields, FileHeader};
use crate::document::{DocumentId, FilePath, questions};

/// One file to create or replace with [`Store::write_files`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileWrite {
    /// Path inside the document folder, with or without `.md`.
    pub file: String,
    /// The file's new Markdown body.
    pub content: String,
    /// Front matter keys to set: for a new file its keys, for an existing
    /// one keys merged into its front matter (as `update_document` does).
    pub front_matter: Fields,
}

/// A request to write several files of a multi-file document at once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WriteFiles {
    /// Document ID.
    pub document_id: String,
    /// The files, each path at most once.
    pub files: Vec<FileWrite>,
    /// The document revision the client last read, if it gives one.
    pub expected_revision: Option<u64>,
    /// Commit summary.
    pub summary: Option<String>,
}

/// One file [`Store::write_files`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenFile {
    /// Path inside the document folder, without `.md`.
    pub file: String,
    /// Vault-relative path.
    pub path: String,
    /// Whether the file is new.
    pub created: bool,
}

/// The result of [`Store::write_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenFiles {
    /// Document ID.
    pub id: String,
    /// The new revision.
    pub revision: u64,
    /// The files that changed, in the order given; files whose content was
    /// already the same are left out.
    pub files: Vec<WrittenFile>,
    /// Key list problems accepted in `warn` mode (JD-124 D-03).
    pub warnings: Vec<String>,
}

/// The editable parts of a sub-file during a change.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FileDraft {
    pub(super) extra: Fields,
    pub(super) body: String,
}

impl FileDraft {
    pub(super) fn of(text: &str) -> Option<Self> {
        let parsed = front_matter::parse(text).ok()?;
        Some(Self {
            extra: front_matter::file_extras(&parsed.fields),
            body: parsed.body.to_owned(),
        })
    }

    /// Whether `self` and `other` hold the same text and keys, leaving
    /// out the key IDs, which only say who wrote the file (JD-152).
    pub(super) fn same_as(&self, other: &Self) -> bool {
        let own = |draft: &Self| -> Fields {
            draft
                .extra
                .iter()
                .filter(|(key, _)| !front_matter::KEY_IDS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        };
        self.body == other.body && own(self) == own(other)
    }

    /// Sets `set` (its variables filled for the write `vars`) and removes
    /// `remove` in the file's front matter.
    fn set(
        &mut self,
        set: &Fields,
        remove: &[String],
        field: &'static str,
        vars: &WriteContext<'_>,
    ) -> Result<(), Error> {
        super::legacy_keys::refuse_file_input(set, "")?;
        front_matter::apply_file(&mut self.extra, &variables::fill(set, vars)?, remove)
            .map_err(|e| Error::invalid(field, e.0))
    }
}

/// Refuses a file change against `expected` when the file changed after it
/// or it is ahead of the document.
pub(super) fn check_file_revision(
    row: &DocumentRow,
    file: &FileRow,
    expected: Option<u64>,
) -> Result<(), Error> {
    match expected {
        Some(expected) if file.revision > expected || expected > row.revision => {
            Err(Error::FileConflict {
                id: row.id.clone(),
                file: file.path.clone(),
                expected,
                file_revision: file.revision,
                current: row.revision,
            })
        }
        _ => Ok(()),
    }
}

/// Requires a multi-file document, naming `field` when it is not.
pub(super) fn require_multifile(row: &DocumentRow, field: &'static str) -> Result<(), Error> {
    if row.multifile {
        Ok(())
    } else {
        Err(Error::invalid(
            field,
            format!(
                "{} is a single-file document; leave out file, or ask an administrator to make it multi-file with `joedocs document convert {}`",
                row.id, row.id
            ),
        ))
    }
}

/// A sub-file path a client gives for `row`, refused on `field`; names
/// starting with `~` are refused (JD-137 D-04).
pub(super) fn parse_path(
    row: &DocumentRow,
    file: &str,
    field: &'static str,
) -> Result<FilePath, Error> {
    FilePath::parse_client(file, main_stem(row)).map_err(|message| Error::invalid(field, message))
}

/// Checks the main file, every live sub-file, every live comment and every
/// approval of `row` against the index, so a revision never commits a file
/// changed by hand (JD-137 AMD01-REQ-01).
pub(super) fn verify_all(
    conn: &Connection,
    home: &Path,
    row: &DocumentRow,
    live: &[FileRow],
) -> Result<(), Error> {
    read_verified(home, row)?;
    for file in live {
        read_verified_file(home, row, file)?;
    }
    super::beside::verify(conn, home, row)
}

/// Sets `key` in `extra` to `value`, or removes it when there is none.
pub(super) fn stamp_key(extra: &mut Fields, key: &str, value: Option<serde_json::Value>) {
    match value {
        Some(value) => {
            extra.insert(key.to_owned(), value);
        }
        None => {
            extra.shift_remove(key);
        }
    }
}

/// The text of sub-file `file` of `row`, written by `actor` at `row`'s
/// revision and `now`, with its size checked. The provenance keys follow
/// the main file's (JD-152): a new `file` (no row yet) is created now by
/// `actor`, with its key ID; an existing one keeps its creation, all from
/// its row. A `created_by_key` in `draft` the row does not hold is never
/// kept: 0.7.3 let a client write one (JD-154 MED-01, JD-153 AMD01-D-03).
pub(super) fn render(
    row: &DocumentRow,
    file: &FileRow,
    actor: &Actor,
    now: &str,
    draft: &FileDraft,
    settings: &Settings,
) -> Result<String, Error> {
    let new = file.id == 0;
    let mut extra = draft.extra.clone();
    let key = actor
        .key_id()
        .map(|key| serde_json::Value::from(key.to_owned()));
    let created_key = if new {
        key.clone()
    } else {
        file.created_by_key.clone().map(serde_json::Value::from)
    };
    stamp_key(&mut extra, "created_by_key", created_key);
    stamp_key(&mut extra, "updated_by_key", key);
    let (created, created_by) = if new {
        (now, actor.name())
    } else {
        (file.created_at.as_str(), file.created_by.as_str())
    };
    let header = FileHeader {
        document: row.id.clone(),
        revision: row.revision,
        updated: now.to_owned(),
        created: created.to_owned(),
        created_by: created_by.to_owned(),
        updated_by: actor.name().to_owned(),
        client: actor.client().to_owned(),
    };
    let text = front_matter::render_file(&header, &extra, &draft.body)
        .map_err(|e| Error::invalid("front_matter", e.0))?;
    let size = text.len() as u64;
    if size > settings.max_document_bytes {
        return Err(Error::TooLarge {
            size,
            limit: settings.max_document_bytes,
        });
    }
    Ok(text)
}

/// Records `file` as written at `row`'s revision with `text`, and replaces
/// its search entries. Inserts it when its `id` is 0.
pub(super) fn save(
    conn: &Connection,
    row: &DocumentRow,
    actor: &Actor,
    file: &mut FileRow,
    text: &str,
) -> Result<Fields, Error> {
    file.revision = row.revision;
    file.updated_at.clone_from(&row.updated_at);
    actor.name().clone_into(&mut file.updated_by);
    actor.client().clone_into(&mut file.client);
    file.content_sha256 = sha256(text.as_bytes());
    if file.id == 0 {
        // Created now: the writer's key ID is the server's record of it
        // (JD-153 AMD01-D-03), as [`render`] writes it.
        file.created_by_key = actor.key_id().map(str::to_owned);
        file.id = db::insert_file(conn, file)?;
    } else {
        db::save_file(conn, file)?;
    }
    let parsed = front_matter::parse(text).map_err(|e| Error::invalid("front_matter", e.0))?;
    db::index_file(conn, file, &parsed.fields, parsed.body)?;
    Ok(parsed.fields)
}

/// Raises `row` to a new revision by `actor` at `now`, without touching its
/// main file.
pub(super) fn bump(
    conn: &Connection,
    row: &mut DocumentRow,
    actor: &Actor,
    now: &str,
) -> Result<(), Error> {
    row.revision += 1;
    now.clone_into(&mut row.updated_at);
    actor.name().clone_into(&mut row.updated_by);
    actor.client().clone_into(&mut row.client);
    db::save_document(conn, row)?;
    Ok(())
}

/// Removes the empty directories left above `file` (vault-relative), up to
/// the document folder.
pub(super) fn remove_empty_dirs(home: &Path, row: &DocumentRow, file: &str) {
    let top = home.join(folder(row));
    let mut dir = home.join(file).parent().map(Path::to_path_buf);
    while let Some(path) = dir {
        if path == top || !path.starts_with(&top) || fs::remove_dir(&path).is_err() {
            return;
        }
        dir = path.parent().map(Path::to_path_buf);
    }
}

/// A one-file change for [`Store::revise_file`].
struct FileEdit<'a> {
    id: &'a str,
    file: &'a str,
    expected: Option<u64>,
    action: Action,
    summary: Option<String>,
    /// The new path, for a rename.
    new_file: Option<&'a str>,
    /// With `new_file`: rewrite the quick links to the file.
    relink: bool,
    /// The front matter the client gave, which may state an approval
    /// (JD-173 D-16); none for a write that takes none.
    given: Option<&'a Fields>,
    /// The ID of the approval the client says it acts on
    /// ([`FrontMatterChange::approval`]).
    approval: Option<&'a str>,
}

impl<'a> FileEdit<'a> {
    /// The removal of a front matter key of `file`, at any revision.
    fn key_removal((id, file): (&'a str, &'a str), summary: Option<String>) -> Self {
        Self {
            id,
            file,
            expected: None,
            action: Action::FrontMatter,
            summary,
            new_file: None,
            relink: false,
            given: None,
            approval: None,
        }
    }

    /// Makes `edit` to `draft`, with the text it brings checked, and gives
    /// the draft as it was.
    fn edited(
        &self,
        draft: &mut FileDraft,
        vars: &WriteContext<'_>,
        edit: impl FnOnce(&mut FileDraft, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<FileDraft, Error> {
        let before = draft.clone();
        edit(draft, vars)?;
        if self.action.brings_text() {
            check_questions(Some(&before.body), &draft.body)?;
        }
        Ok(before)
    }

    /// The approvals the change states, for `file` whose keys were
    /// `before` and are `after`, following the one it `named`, if it did.
    fn stated(
        &self,
        named: Option<&Named>,
        file: &str,
        before: &Fields,
        after: &Fields,
    ) -> Result<Vec<Stated>, Error> {
        let decided = self.given.map_or_else(Vec::new, |given| {
            stated_in_file(file, given, Some(before), after)
        });
        following(named, Some(file), decided)
    }
}

impl Store {
    /// Whether `file` names the main file of multi-file document `id`, so a
    /// tool given `file` acts on the main file.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a single-file document, and the errors
    /// of [`Store::get`].
    pub fn names_main_file(&self, id: &str, file: &str) -> Result<bool, Error> {
        let row = live_row(&self.conn, &parse_id(id)?)?;
        require_multifile(&row, "file")?;
        Ok(is_main_name(&row, file))
    }

    /// Replaces a sub-file's body and sets front matter keys.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] when neither would change,
    /// [`Error::FileConflict`], [`Error::FileNotFound`], and the errors of
    /// [`Store::update`].
    #[expect(
        clippy::too_many_arguments,
        reason = "the arguments of update_document"
    )]
    pub fn update_file(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        content: &str,
        front_matter: &Fields,
        expected_revision: Option<u64>,
        summary: Option<&str>,
    ) -> Result<Changed, Error> {
        let edit = FileEdit {
            id,
            file,
            expected: expected_revision,
            action: Action::Update,
            summary: tidy_line(summary),
            new_file: None,
            relink: false,
            given: Some(front_matter),
            approval: None,
        };
        self.revise_file(actor, &edit, |draft, vars| {
            let before = draft.clone();
            draft.set(front_matter, &[], "front_matter", vars)?;
            content.clone_into(&mut draft.body);
            unchanged(
                draft,
                &before,
                "content",
                "the content and front matter are unchanged",
            )
        })
    }

    /// Applies exact replacements to a sub-file's body, as
    /// [`Store::edit`] does to a document's.
    ///
    /// # Errors
    ///
    /// As [`Store::edit`] and [`Store::update_file`].
    pub fn edit_file(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        edits: &[Replacement],
        expected_revision: Option<u64>,
        summary: Option<&str>,
    ) -> Result<Changed, Error> {
        if edits.is_empty() || edits.len() > MAX_EDITS {
            return Err(Error::invalid(
                "edits",
                format!("give 1 to {MAX_EDITS} edits"),
            ));
        }
        let edit = FileEdit {
            id,
            file,
            expected: expected_revision,
            action: Action::Edit,
            summary: tidy_line(summary),
            new_file: None,
            relink: false,
            given: None,
            approval: None,
        };
        self.revise_file(actor, &edit, |draft, _| {
            let body = apply_edits(&draft.body, edits)?;
            if body == draft.body {
                return Err(Error::invalid(
                    "edits",
                    "the edits leave the body unchanged",
                ));
            }
            draft.body = body;
            Ok(())
        })
    }

    /// Adds `content` to the end of a sub-file's body, after a blank line.
    ///
    /// # Errors
    ///
    /// As [`Store::append`] and [`Store::update_file`].
    pub fn append_file(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        content: &str,
        expected_revision: Option<u64>,
        summary: Option<&str>,
    ) -> Result<Changed, Error> {
        if content.trim().is_empty() {
            return Err(Error::invalid("content", "must not be empty"));
        }
        let edit = FileEdit {
            id,
            file,
            expected: expected_revision,
            action: Action::Append,
            summary: tidy_line(summary),
            new_file: None,
            relink: false,
            given: None,
            approval: None,
        };
        self.revise_file(actor, &edit, |draft, _| {
            draft.body = appended(&draft.body, content);
            Ok(())
        })
    }

    /// Sets and removes a sub-file's front matter keys.
    ///
    /// # Errors
    ///
    /// As [`Store::change_front_matter`] and [`Store::update_file`].
    pub fn change_file_front_matter(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        set: &Fields,
        remove: &[String],
        expected_revision: Option<u64>,
    ) -> Result<Changed, Error> {
        let change = FrontMatterChange {
            document_id: id,
            file: Some(file),
            set,
            remove,
            expected_revision,
            summary: None,
            approval: None,
        };
        self.change_front_matter_as(actor, &change)
    }

    /// [`Store::change_front_matter_as`] for the sub-file `file`. Its
    /// `status` is a custom key: the status workflow does not check it
    /// (JD-128 REQ-02).
    pub(super) fn change_file_front_matter_as(
        &mut self,
        actor: &Actor,
        file: &str,
        change: &FrontMatterChange<'_>,
    ) -> Result<Changed, Error> {
        let FrontMatterChange { set, remove, .. } = *change;
        let edit = FileEdit {
            id: change.document_id,
            file,
            expected: change.expected_revision,
            action: Action::FrontMatter,
            summary: tidy_line(change.summary),
            new_file: None,
            relink: false,
            given: Some(set),
            approval: change.approval,
        };
        self.revise_file(actor, &edit, |draft, vars| {
            let before = draft.clone();
            draft.set(set, remove, "front_matter", vars)?;
            unchanged(
                draft,
                &before,
                "front_matter",
                "nothing would change; the keys already have these values",
            )
        })
    }

    /// Moves a sub-file to `new_file` within its document.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad or unchanged path,
    /// [`Error::AlreadyExists`] when it is taken, and the errors of
    /// [`Store::update_file`].
    pub fn rename_file(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        new_file: &str,
        expected_revision: Option<u64>,
    ) -> Result<Changed, Error> {
        let options = RenameOptions::default();
        self.rename_file_with(actor, id, file, new_file, expected_revision, options)
            .map(|renamed| renamed.changed)
    }

    /// [`Store::rename_file`], and with `options.rewrite_links` the quick
    /// links to the file (`((JD-1/items/old))`) in every live document of
    /// its project, its own included, are rewritten to the new path in the
    /// same commit (JD-164 D-19). A heading in a link stays, a link to an
    /// older revision or in a comment is left alone, and so is a short form
    /// that still names the file. Each other document rewritten gets one
    /// `relink` revision; the file's own document has one, the rename's.
    ///
    /// # Errors
    ///
    /// As [`Store::rename_file`]; with `rewrite_links`, also
    /// [`Error::Invalid`] on `rewrite_links` when a rewritten file would be
    /// too large, no quick link can write the new path or one has a comment
    /// inside the old path, and
    /// [`Error::Integrity`] naming a linking document with a file changed
    /// outside the server. Nothing changes on any error.
    pub fn rename_file_with(
        &mut self,
        actor: &Actor,
        id: &str,
        file: &str,
        new_file: &str,
        expected_revision: Option<u64>,
        options: RenameOptions,
    ) -> Result<Renamed, Error> {
        let edit = FileEdit {
            id,
            file,
            expected: expected_revision,
            action: Action::Rename,
            summary: None,
            new_file: Some(new_file),
            relink: options.rewrite_links,
            given: None,
            approval: None,
        };
        self.revise_file_with(actor, &edit, |_, _| Ok(()))
    }

    /// Writes a new revision of one sub-file: `edit` changes its draft (and
    /// `request.new_file` moves it), then the file is rewritten with its new
    /// revision in its front matter.
    fn revise_file(
        &mut self,
        actor: &Actor,
        request: &FileEdit<'_>,
        edit: impl FnOnce(&mut FileDraft, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<Changed, Error> {
        self.revise_file_with(actor, request, edit)
            .map(|renamed| renamed.changed)
    }

    /// [`Store::revise_file`], with the documents whose links to the file a
    /// `request.relink` rewrote.
    fn revise_file_with(
        &mut self,
        actor: &Actor,
        request: &FileEdit<'_>,
        edit: impl FnOnce(&mut FileDraft, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<Renamed, Error> {
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        self.revise_file_locked(actor, request, edit)
    }

    /// Whether [`Store::remove_file_key_locked`] with these would be
    /// refused: every check it makes, writing nothing. The caller holds the
    /// write lock.
    pub(super) fn check_file_key_removal(
        &self,
        actor: &Actor,
        (id, file): (&str, &str),
        key: &str,
    ) -> Result<(), Error> {
        let guard = self.key_guard_for(id)?;
        let now = self.now();
        let request = FileEdit::key_removal((id, file), None);
        let (mut row, _, file, mut draft) =
            checked_file(&self.conn, &self.paths.home, &request, &parse_id(id)?)?;
        let before = draft.extra.clone();
        let vars = WriteContext {
            actor,
            now: &now,
            keys: guard.as_ref(),
            restore_keys: None,
        };
        draft.set(&Fields::new(), &[key.to_owned()], "front_matter", &vars)?;
        if let Some(guard) = &guard {
            guard.check(&row.doc_type, Some(&file.path), &before, &draft.extra, None)?;
        }
        row.revision += 1;
        render(&row, &file, actor, &now, &draft, &self.settings)?;
        Ok(())
    }

    /// Removes `key` from the front matter of sub-file `file` in one
    /// revision, whatever revision it is at. The caller holds the write
    /// lock.
    pub(super) fn remove_file_key_locked(
        &mut self,
        actor: &Actor,
        (id, file): (&str, &str),
        key: &str,
        summary: &str,
    ) -> Result<Changed, Error> {
        let request = FileEdit::key_removal((id, file), tidy_line(Some(summary)));
        self.revise_file_locked(actor, &request, |draft, vars| {
            draft.set(&Fields::new(), &[key.to_owned()], "front_matter", vars)
        })
        .map(|renamed| renamed.changed)
    }

    /// [`Store::revise_file_with`] while the caller holds the write lock.
    fn revise_file_locked(
        &mut self,
        actor: &Actor,
        request: &FileEdit<'_>,
        edit: impl FnOnce(&mut FileDraft, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<Renamed, Error> {
        // Under the write lock (JD-124 AMD01-REQ-06).
        let guard = self.key_guard_for(request.id)?;
        let id = parse_id(request.id)?;
        let named = self.named_approval(request.id, request.approval)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let short_forms = request
            .relink
            .then(|| self.short_form_list(request.id))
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
        let (row, live, mut file, mut draft) = checked_file(&tx, home, request, &id)?;
        let old_vault = vault_path(&row, &file.path);
        let vars = WriteContext {
            actor,
            now: &now,
            keys: guard.as_ref(),
            restore_keys: None,
        };
        let before = request.edited(&mut draft, &vars, edit)?.extra;
        let from = match request.new_file {
            Some(new_file) => Some(rename_to(home, &row, &live, &mut file, new_file)?),
            None => None,
        };
        if let Some(guard) = &guard {
            guard.check(&row.doc_type, Some(&file.path), &before, &draft.extra, None)?;
        }
        let decided = request.stated(named.as_ref(), &file.path, &before, &draft.extra)?;
        let (own, others) = match &from {
            Some(old) if request.relink => {
                let renamed = RenamedFile::new(&row, &live, (old, &file.path), short_forms);
                let holder = format!("{}/{old}", row.id);
                if let Some(body) = renamed.rewrite(&holder, &draft.body)? {
                    draft.body = body;
                }
                let mut plans = relink::plan_file(&tx, home, row.project_id, &renamed)?;
                (relink::own_plan(&mut plans, row), plans)
            }
            _ => (Plan::nothing(row), Vec::new()),
        };

        let by = (actor, now.as_str());
        let (mut journal, own) =
            relink::write_plan(&tx, home, settings, by, own, relink::REWRITING)?;
        let row = own.row;
        let text = render(&row, &file, actor, &now, &draft, settings).map_err(|error| {
            if request.relink {
                relink::too_large(&row.id, relink::REWRITING, error)
            } else {
                error
            }
        })?;
        let fields = save(&tx, &row, actor, &mut file, &text)?;
        let new_vault = vault_path(&row, &file.path);
        write_moved(&mut journal, home, &old_vault, &new_vault, &text)?;
        let (others_journal, relinked) = relink::write(&tx, home, settings, actor, &now, others)?;
        let journal = journal.then(others_journal);
        let mut touched = vec![file_touch(&file, from.as_deref())];
        touched.extend(own.files);
        let summary = request.summary.clone().unwrap_or_else(|| match &from {
            Some(from) => format!("{from} → {}", file.path),
            None => file.path.clone(),
        });
        let mut changed_paths = vec![old_vault.as_str(), new_vault.as_str()];
        changed_paths.extend(own.vaults.iter().map(String::as_str));
        let commit = Change {
            row: &row,
            at,
            action: request.action,
            summary: &summary,
            actor,
            paths: &changed_paths,
            files: &touched,
            stamped: false,
        };
        finish_with(tx, history.as_ref(), journal, &commit, &relinked)?;
        if old_vault != new_vault {
            remove_empty_dirs(home, &row, &old_vault);
        }
        let changed = Changed {
            id: row.id,
            revision: row.revision,
            path: new_vault,
            file: Some(file.path),
            front_matter: fields,
            warnings: super::key_files::warnings_of(guard.as_ref()),
        };
        Ok(Renamed {
            changed: self.with_stated(actor, changed, &decided),
            relinked: relink::refreshed(relinked),
        })
    }

    /// Creates or replaces several sub-files of a multi-file document in
    /// one revision and one commit. Every path, limit, size and conflict is
    /// checked before anything is written; on any error nothing changes. A
    /// single-file document is first converted, as [`Store::convert`] does,
    /// under the same write lock once every entry has passed: two
    /// revisions, `convert` then `write_files`. A
    /// file given with the content and front matter it already has is not a
    /// change, and a call that changes no file is refused.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] (naming the entry) for a bad path, the
    /// main file, a path given twice, bad front matter, too many files or no
    /// change; [`Error::FileConflict`] and [`Error::Conflict`] for a stale
    /// or future `expected_revision`; [`Error::AlreadyExists`] for a path
    /// taken by a file the index does not know; and the errors of
    /// [`Store::update`].
    pub fn write_files(
        &mut self,
        actor: &Actor,
        request: &WriteFiles,
    ) -> Result<WrittenFiles, Error> {
        let id = parse_id(&request.document_id)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        // Under the write lock (JD-124 AMD01-REQ-06).
        let guard = self.key_guard_for(&request.document_id)?;
        let vars = WriteContext {
            actor,
            now: &now,
            keys: guard.as_ref(),
            restore_keys: None,
        };
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let mut tx = conn.transaction()?;
        let mut row = live_row(&tx, &id)?;
        if !row.multifile {
            // Every entry is checked first, against the row it would have
            // once converted; then the convert revision, then the files'.
            let mut future = converted_row(&tx, &paths.home, &row)?;
            let planned = plan_writes(&paths.home, settings, &future, &[], request, &vars)?;
            future.revision += 2;
            for Planned { file, draft, .. } in &planned {
                render(&future, file, actor, &now, draft, settings)?;
            }
            drop(tx);
            convert_locked(conn, paths, settings, history.as_ref(), actor, at, &id)?;
            tx = conn.transaction()?;
            row = live_row(&tx, &id)?;
        }
        let live = db::live_files(&tx, &row.id)?;
        let planned = plan_writes(&paths.home, settings, &row, &live, request, &vars)?;
        verify_all(&tx, &paths.home, &row, &live)?;

        bump(&tx, &mut row, actor, &now)?;
        let mut rendered = Vec::with_capacity(planned.len());
        let mut decided = Vec::new();
        for Planned {
            file,
            draft,
            stated,
        } in planned
        {
            decided.extend(stated);
            let text = render(&row, &file, actor, &now, &draft, settings)?;
            rendered.push((file, text));
        }
        let mut journal = Journal::default();
        let mut written = Vec::with_capacity(rendered.len());
        let mut touched = Vec::with_capacity(rendered.len());
        let mut vaults = Vec::with_capacity(rendered.len());
        for (mut file, text) in rendered {
            let created = file.id == 0;
            if created {
                now.clone_into(&mut file.created_at);
                actor.name().clone_into(&mut file.created_by);
            }
            save(&tx, &row, actor, &mut file, &text)?;
            let vault = vault_path(&row, &file.path);
            journal.write(&paths.home.join(&vault), text.as_bytes())?;
            touched.push(FileTouch {
                path: file.path.clone(),
                main: false,
                change: if created {
                    FileChange::Added
                } else {
                    FileChange::Modified
                },
                from: None,
            });
            written.push(WrittenFile {
                file: file.path,
                path: vault.clone(),
                created,
            });
            vaults.push(vault);
        }
        let summary =
            tidy_line(request.summary.as_deref()).unwrap_or_else(|| files_summary(written.len()));
        let changed: Vec<&str> = vaults.iter().map(String::as_str).collect();
        let commit = Change {
            row: &row,
            at,
            action: Action::WriteFiles,
            summary: &summary,
            actor,
            paths: &changed,
            files: &touched,
            stamped: false,
        };
        finish(tx, history.as_ref(), journal, &commit)?;
        let mut warnings = super::key_files::warnings_of(guard.as_ref());
        warnings.extend(self.record_stated(actor, (&row.id, row.revision), &decided));
        Ok(WrittenFiles {
            id: row.id,
            revision: row.revision,
            files: written,
            warnings,
        })
    }
}

/// The sub-file `request` changes, of the live document `id`: the
/// document's row, its live files, the file's row and its text, with every
/// file of the document checked against the index.
fn checked_file(
    conn: &Connection,
    home: &Path,
    request: &FileEdit<'_>,
    id: &DocumentId,
) -> Result<(DocumentRow, Vec<FileRow>, FileRow, FileDraft), Error> {
    let row = live_row(conn, id)?;
    require_multifile(&row, "file")?;
    let path = parse_path(&row, request.file, "file")?;
    let live = db::live_files(conn, &row.id)?;
    let file = live
        .iter()
        .find(|f| f.path.to_lowercase() == path.key())
        .cloned()
        .ok_or_else(|| Error::FileNotFound {
            id: row.id.clone(),
            file: path.as_str(),
            at: String::new(),
        })?;
    check_file_revision(&row, &file, request.expected)?;
    verify_all(conn, home, &row, &live)?;
    let text = read_verified_file(home, &row, &file)?;
    let draft = FileDraft::of(&text).ok_or_else(|| Error::Integrity {
        id: row.id.clone(),
        path: vault_path(&row, &file.path),
    })?;
    super::legacy_keys::refuse_file(&row, &file.path, &draft.extra)?;
    Ok((row, live, file, draft))
}

/// The touch of a sub-file changed, or renamed from `from`.
fn file_touch(file: &FileRow, from: Option<&str>) -> FileTouch {
    FileTouch {
        path: file.path.clone(),
        main: false,
        change: if from.is_some() {
            FileChange::Renamed
        } else {
            FileChange::Modified
        },
        from: from.map(str::to_owned),
    }
}

/// Refuses a draft that did not change.
fn unchanged(
    draft: &FileDraft,
    before: &FileDraft,
    field: &'static str,
    message: &'static str,
) -> Result<(), Error> {
    if draft == before {
        Err(Error::invalid(field, message))
    } else {
        Ok(())
    }
}

/// Checks `new_file` as `file`'s new path and moves `file` to it, returning
/// the old path.
fn rename_to(
    home: &Path,
    row: &DocumentRow,
    live: &[FileRow],
    file: &mut FileRow,
    new_file: &str,
) -> Result<String, Error> {
    let path = parse_path(row, new_file, "new_file")?;
    if path.as_str() == file.path {
        return Err(Error::invalid("new_file", "is already the file's path"));
    }
    if live
        .iter()
        .any(|f| f.id != file.id && f.path.to_lowercase() == path.key())
    {
        return Err(Error::AlreadyExists(format!("file {path} in {}", row.id)));
    }
    super::files::refuse_folder_case(
        "new_file",
        row,
        &path.as_str(),
        super::files::live_paths(live),
    )?;
    let case_only = path.key() == file.path.to_lowercase();
    let vault = vault_path(row, &path.as_str());
    if case_only {
        super::vault::refuse_occupied(home, &vault_path(row, &file.path), &vault)?;
    } else {
        super::vault::refuse_unknown(home, &vault)?;
    }
    Ok(std::mem::replace(&mut file.path, path.as_str()))
}

/// Writes `text` at `new` (vault-relative), moving it from `old` when they
/// differ, as `write_revision` does for main files.
fn write_moved(
    journal: &mut Journal,
    home: &Path,
    old: &str,
    new: &str,
    text: &str,
) -> Result<(), Error> {
    let new_file = home.join(new);
    if old == new {
        return journal.write(&new_file, text.as_bytes());
    }
    let old_file = home.join(old);
    if old.eq_ignore_ascii_case(new) {
        super::vault::refuse_occupied(home, old, new)?;
        journal.rename(&old_file, &new_file)?;
        journal.write(&new_file, text.as_bytes())
    } else {
        journal.write(&new_file, text.as_bytes())?;
        journal.remove(&old_file)
    }
}

/// The commit summary of `count` files written together without one.
fn files_summary(count: usize) -> String {
    match count {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    }
}

/// One file [`Store::write_files`] will write.
struct Planned {
    file: FileRow,
    draft: FileDraft,
    /// The approvals its front matter states (JD-173 D-16).
    stated: Vec<Stated>,
}

/// Checks every entry of a [`Store::write_files`] request and returns the
/// files that change with their new drafts, in the order given. New files
/// have row ID 0.
fn plan_writes(
    home: &Path,
    settings: &Settings,
    row: &DocumentRow,
    live: &[FileRow],
    request: &WriteFiles,
    vars: &WriteContext<'_>,
) -> Result<Vec<Planned>, Error> {
    if request.files.is_empty() || request.files.len() as u64 > settings.max_files {
        return Err(Error::invalid(
            "files",
            format!("give 1 to {} files", settings.max_files),
        ));
    }
    if let Some(expected) = request.expected_revision
        && expected > row.revision
    {
        return Err(Error::Conflict {
            id: row.id.clone(),
            expected,
            current: row.revision,
        });
    }
    let mut seen = std::collections::HashSet::new();
    let mut new_paths: Vec<String> = Vec::new();
    let mut planned = Vec::new();
    let mut new_files = 0_u64;
    for (index, entry) in request.files.iter().enumerate() {
        let n = index + 1;
        let entry_error = |message: String| Error::invalid("files", format!("file {n}: {message}"));
        if is_main_name(row, &entry.file) {
            return Err(entry_error(
                "is the main file; change it with update_document".into(),
            ));
        }
        let path = FilePath::parse_client(&entry.file, main_stem(row)).map_err(entry_error)?;
        if !seen.insert(path.key()) {
            return Err(entry_error(format!("{path} is given twice")));
        }
        let existing = live.iter().find(|f| f.path.to_lowercase() == path.key());
        let (file, mut draft) = if let Some(existing) = existing {
            check_file_revision(row, existing, request.expected_revision)?;
            let text = read_verified_file(home, row, existing)?;
            let draft = FileDraft::of(&text).ok_or_else(|| Error::Integrity {
                id: row.id.clone(),
                path: vault_path(row, &existing.path),
            })?;
            super::legacy_keys::refuse_file(row, &existing.path, &draft.extra)?;
            (existing.clone(), draft)
        } else {
            let used = super::files::live_paths(live).chain(new_paths.iter().map(String::as_str));
            if let Some((ours, theirs)) = crate::document::folder_case_clash(&path.as_str(), used) {
                return Err(entry_error(super::files::folder_case_message(
                    &ours, &theirs, &row.id,
                )));
            }
            super::vault::refuse_unknown(home, &vault_path(row, &path.as_str()))?;
            new_paths.push(path.as_str());
            new_files += 1;
            let draft = FileDraft {
                extra: Fields::new(),
                body: String::new(),
            };
            (new_row(row, &path), draft)
        };
        let before = (file.id != 0).then(|| draft.clone());
        super::legacy_keys::refuse_file_input(&entry.front_matter, &format!("file {n}: "))?;
        let set = variables::fill(&entry.front_matter, vars).map_err(|e| match e {
            Error::Invalid { message, .. } => entry_error(message),
            other => other,
        })?;
        let before_keys = draft.extra.clone();
        front_matter::apply_file(&mut draft.extra, &set, &[]).map_err(|e| entry_error(e.0))?;
        if let Some(guard) = vars.keys {
            guard.check(
                &row.doc_type,
                Some(&file.path),
                &before_keys,
                &draft.extra,
                (file.id == 0).then_some(vars.actor),
            )?;
        }
        let old_body = before.as_ref().map(|before| before.body.as_str());
        questions::check(old_body, &entry.content).map_err(|refusal| {
            let message = format!("file {n}: {refusal}. Nothing was written");
            Error::invalid("content", message)
        })?;
        entry.content.clone_into(&mut draft.body);
        if before.as_ref() != Some(&draft) {
            let was = (file.id != 0).then_some(&before_keys);
            planned.push(Planned {
                stated: stated_in_file(&file.path, &entry.front_matter, was, &draft.extra),
                file,
                draft,
            });
        }
    }
    check_file_count(row, live, new_files, settings)?;
    if planned.is_empty() {
        return Err(Error::invalid(
            "files",
            "nothing would change; every file already has this content and front matter",
        ));
    }
    Ok(planned)
}

/// Refuses `new_files` more files than `row` may have.
fn check_file_count(
    row: &DocumentRow,
    live: &[FileRow],
    new_files: u64,
    settings: &Settings,
) -> Result<(), Error> {
    if live.len() as u64 + new_files <= settings.max_files {
        return Ok(());
    }
    Err(Error::invalid(
        "documents.max_files",
        format!(
            "{} has {} files besides its main file; {new_files} more would pass the limit of {}",
            row.id,
            live.len(),
            settings.max_files
        ),
    ))
}

/// A row for a new sub-file of `row` at `path`, filled in by [`save`].
pub(super) fn new_row(row: &DocumentRow, path: &FilePath) -> FileRow {
    FileRow {
        id: 0,
        document_id: row.id.clone(),
        path: path.as_str(),
        revision: 0,
        created_at: String::new(),
        created_by: String::new(),
        created_by_key: None,
        updated_at: String::new(),
        updated_by: String::new(),
        client: String::new(),
        content_sha256: Vec::new(),
        archived_at: None,
        archived_by: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_only_move_never_replaces_a_different_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::write(home.join("Notes.md"), "indexed").unwrap();
        let folds = home.join("NOTES.md").exists();
        if !folds {
            fs::write(home.join("notes.md"), "mine").unwrap();
        }
        let mut journal = Journal::default();
        let result = write_moved(&mut journal, home, "Notes.md", "notes.md", "new");
        if folds {
            result.unwrap();
            journal.complete();
            assert_eq!(fs::read_to_string(home.join("notes.md")).unwrap(), "new");
        } else {
            let err = result.unwrap_err();
            assert!(matches!(err, Error::AlreadyExists(_)), "{err}");
            drop(journal);
            assert_eq!(fs::read_to_string(home.join("notes.md")).unwrap(), "mine");
            assert_eq!(
                fs::read_to_string(home.join("Notes.md")).unwrap(),
                "indexed"
            );
        }
    }
}
