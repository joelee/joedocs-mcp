//! Document use cases.

use std::fs;
use std::io;
use std::path::Path;

use rusqlite::Transaction;
use sha2::{Digest as _, Sha256};

use super::journal::Journal;
use super::stated::{following, stated};
use super::variables::{self, WriteContext};
use super::{Actor, Error, Settings, Store, begin_write};
use std::fmt::Write as _;

use crate::db::{self, Connection, DocumentRow, FileChange, ListAcrossQuery, RevisionRow, Sort};
use crate::document::front_matter::{self, Fields};
use crate::document::{DocumentId, Header, check_document_title, file_stem, questions};
use crate::history::{Commit, History};

/// Most items one listing page may return.
pub const MAX_LIST_LIMIT: u64 = 1000;

/// Longest commit summary kept, in characters.
const MAX_SUMMARY_CHARS: usize = 200;

/// A request to create a document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewDocument {
    /// Project name.
    pub project: String,
    /// Document type; `documents.default_type` when `None`.
    pub doc_type: Option<String>,
    /// Status; `documents.default_status` when `None`.
    pub status: Option<String>,
    /// Title.
    pub title: String,
    /// Markdown body, without front matter.
    pub content: String,
    /// Extra front matter: `tags`, `aliases` and custom keys.
    pub front_matter: Fields,
    /// Commit summary; the title when `None`.
    pub summary: Option<String>,
    /// Whether to create a multi-file document: a folder holding the main
    /// file `<title>/<title>.md` and, later, other files.
    pub multifile: bool,
}

/// A request to replace a document's body.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Update {
    /// Document ID.
    pub id: String,
    /// New Markdown body.
    pub content: String,
    /// The revision the client last read.
    pub expected_revision: u64,
    /// Front matter keys to set at the same time.
    pub front_matter: Fields,
    /// Commit summary.
    pub summary: Option<String>,
}

/// The result of a document change.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    /// Document ID.
    pub id: String,
    /// The new revision.
    pub revision: u64,
    /// Vault-relative path.
    pub path: String,
    /// The file changed, for a change to a sub-file of a multi-file
    /// document: its path inside the folder, without `.md`.
    pub file: Option<String>,
    /// The complete front matter now in the file.
    pub front_matter: Fields,
    /// Key list problems accepted in `warn` mode (JD-124 D-03).
    pub warnings: Vec<String>,
}

/// The result of archiving a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
    /// Document ID.
    pub id: String,
    /// The archive revision.
    pub revision: u64,
    /// When it was archived.
    pub archived_at: String,
}

/// A document's index entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentInfo {
    /// Document ID.
    pub id: String,
    /// Project name.
    pub project: String,
    /// Document type.
    pub doc_type: String,
    /// Title.
    pub title: String,
    /// Status.
    pub status: String,
    /// Latest revision.
    pub revision: u64,
    /// Vault-relative path.
    pub path: String,
    /// Creation time.
    pub created: String,
    /// Creating key name.
    pub created_by: String,
    /// Time of the latest revision.
    pub updated: String,
    /// Key name of the latest revision.
    pub updated_by: String,
    /// Client of the latest revision.
    pub client: String,
    /// Whether it is a multi-file document.
    pub multifile: bool,
    /// How many live sub-files it has (0 for a single-file document). Only
    /// [`Store::get`], [`Store::list`] and [`Store::search`] count them.
    pub files: u64,
}

impl From<&DocumentRow> for DocumentInfo {
    fn from(row: &DocumentRow) -> Self {
        Self {
            id: row.id.clone(),
            project: row.project.clone(),
            doc_type: row.doc_type.clone(),
            title: row.title.clone(),
            status: row.status.clone(),
            revision: row.revision,
            path: row.path.clone(),
            created: row.created_at.clone(),
            created_by: row.created_by.clone(),
            updated: row.updated_at.clone(),
            updated_by: row.updated_by.clone(),
            client: row.client.clone(),
            multifile: row.multifile,
            files: 0,
        }
    }
}

/// [`DocumentInfo`] for `row`, with its sub-files counted.
pub(super) fn document_info(conn: &Connection, row: &DocumentRow) -> Result<DocumentInfo, Error> {
    let mut info = DocumentInfo::from(row);
    if row.multifile {
        info.files = db::count_live_files(conn, &row.id)?;
    }
    Ok(info)
}

/// One revision's history entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionInfo {
    /// Revision number.
    pub revision: u64,
    /// What happened, e.g. `update`.
    pub action: String,
    /// Key name.
    pub author: String,
    /// Client name.
    pub client: String,
    /// Commit subject.
    pub summary: String,
    /// Time.
    pub at: String,
    /// History commit.
    pub commit: String,
    /// Vault-relative path at that revision.
    pub path: String,
    /// In a file's history, the file's path inside the folder at that
    /// revision.
    pub file: Option<String>,
    /// In a file's history, whether the file left the document in this
    /// revision, so that it cannot be read at it.
    pub left: bool,
    /// In a file's history, the revision to compare this one with: the
    /// newest earlier one that changed the file and has it.
    pub before: Option<u64>,
}

impl From<RevisionRow> for RevisionInfo {
    fn from(row: RevisionRow) -> Self {
        Self {
            revision: row.revision,
            action: row.action,
            author: row.author,
            client: row.client,
            summary: row.summary,
            at: row.created_at,
            commit: row.commit_id,
            path: row.path,
            file: None,
            left: false,
            before: None,
        }
    }
}

/// A document as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The document's current index entry.
    pub document: DocumentInfo,
    /// The revision returned.
    pub revision: RevisionInfo,
    /// The whole file: front matter and body.
    pub markdown: String,
    /// The file returned, for a sub-file of a multi-file document: its path
    /// inside the folder, without `.md`.
    pub file: Option<String>,
    /// For a multi-file document, its live sub-files at that revision.
    pub files: Vec<String>,
}

/// Which documents to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    /// Project name.
    pub project: String,
    /// Only this type; `None` or `"all"` for every type.
    pub doc_type: Option<String>,
    /// Only this status.
    pub status: Option<String>,
    /// Order.
    pub sort: Sort,
    /// 1-based position of the first item.
    pub start: u64,
    /// Most items to return, 1 to [`MAX_LIST_LIMIT`].
    pub limit: u64,
}

/// Which documents of several projects to list, for the web interface's
/// Documents page and `list_documents` with several projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListAcross {
    /// Project names; a name given twice counts once.
    pub projects: Vec<String>,
    /// Only these types; every type when empty.
    pub doc_types: Vec<String>,
    /// Only these statuses; every status when empty.
    pub statuses: Vec<String>,
    /// Only the documents a user put a mark on, as `(user ID, mark)`: the
    /// web interface's starred filter (JD-84). `None` for MCP.
    pub marked: Option<(String, String)>,
    /// Order. Ties break by project, then number.
    pub sort: Sort,
    /// 1-based position of the first item.
    pub start: u64,
    /// Most items to return, 1 to [`MAX_LIST_LIMIT`].
    pub limit: u64,
}

/// One page of documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The documents.
    pub items: Vec<DocumentInfo>,
    /// How many documents match in total.
    pub total: u64,
    /// `start` for the next page, if there is one.
    pub next_start: Option<u64>,
}

/// What a revision did, recorded as `JoeDocs-Action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Create,
    Update,
    Rename,
    FrontMatter,
    Archive,
    Move,
    Edit,
    Append,
    Restore,
    Unarchive,
    CreateFile,
    WriteFiles,
    ArchiveFile,
    Convert,
    MoveFile,
    RestoreFile,
    Relink,
}

impl Action {
    /// Every action, so a value can be looked up.
    const ALL: [Self; 17] = [
        Self::Create,
        Self::Update,
        Self::Rename,
        Self::FrontMatter,
        Self::Archive,
        Self::Move,
        Self::Edit,
        Self::Append,
        Self::Restore,
        Self::Unarchive,
        Self::CreateFile,
        Self::WriteFiles,
        Self::ArchiveFile,
        Self::Convert,
        Self::MoveFile,
        Self::RestoreFile,
        Self::Relink,
    ];

    /// Whether it changes a file with a text the client gives: one that
    /// brings back, moves or relinks a file does not (JD-179 D-06).
    pub(super) fn brings_text(self) -> bool {
        matches!(self, Self::Update | Self::Edit | Self::Append)
    }

    /// The action whose trailer value is `name`; no release has written
    /// another (JD-84 REQ-02).
    pub(super) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.name() == name)
    }

    /// The trailer value; `archive` is the only one without content.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Rename => "rename",
            Self::FrontMatter => "front_matter",
            Self::Archive => ARCHIVE,
            Self::Move => "move",
            Self::Edit => "edit",
            Self::Append => "append",
            Self::Restore => "restore",
            Self::Unarchive => "unarchive",
            Self::CreateFile => "create_file",
            Self::WriteFiles => "write_files",
            Self::ArchiveFile => "archive_file",
            Self::Convert => "convert",
            Self::MoveFile => "move_file",
            Self::RestoreFile => "restore_file",
            Self::Relink => "relink",
        }
    }

    pub(super) fn verb(self) -> &'static str {
        match self {
            Self::Create => "Create",
            Self::Update => "Update",
            Self::Rename => "Rename",
            Self::FrontMatter => "Change front matter of",
            Self::Archive => "Archive",
            Self::Move => "Move",
            Self::Edit => "Edit",
            Self::Append => "Append to",
            Self::Restore => "Restore",
            Self::Unarchive => "Unarchive",
            Self::CreateFile => "Add a file to",
            Self::WriteFiles => "Write files of",
            Self::ArchiveFile => "Archive a file of",
            Self::Convert => "Convert",
            Self::MoveFile => "Move a file of",
            Self::RestoreFile => "Restore a file of",
            Self::Relink => "Rewrite links in",
        }
    }
}

/// The action of a revision that archived its document (and so has no
/// content).
pub(super) const ARCHIVE: &str = "archive";

/// The editable parts of a document during a change.
#[derive(Clone, PartialEq)]
pub(super) struct Draft {
    pub(super) title: String,
    pub(super) doc_type: String,
    pub(super) status: String,
    pub(super) extra: Fields,
    pub(super) body: String,
}

impl Draft {
    /// Refuses a change that left the draft as it was, so that no empty
    /// revision is written.
    pub(super) fn changed_from(
        &self,
        before: &Self,
        field: &'static str,
        message: &'static str,
    ) -> Result<(), Error> {
        if self == before {
            Err(Error::invalid(field, message))
        } else {
            Ok(())
        }
    }
}

impl Store {
    /// Creates a document at revision 1.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a bad type,
    /// status, title or front matter, [`Error::TooLarge`], and storage
    /// errors.
    pub fn create(&mut self, actor: &Actor, request: NewDocument) -> Result<Changed, Error> {
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        // The key rules are read under the write lock, so a key file
        // another process commits first applies (JD-124 AMD01-REQ-06).
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let guard = self.key_guard(&request.project)?;
        let vars = WriteContext {
            actor,
            now: &now,
            keys: guard.as_ref(),
            restore_keys: None,
        };
        let (doc_type, status, title, mut extra) = self.check_new(&request, &vars)?;
        check_questions(None, &request.content)?;
        if let Some(key) = actor.key_id() {
            extra.insert("created_by_key".to_owned(), key.into());
        }
        let summary = tidy_line(request.summary.as_deref()).unwrap_or_else(|| title.clone());

        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let tx = conn.transaction()?;
        let Some(project) =
            db::find_project(&tx, &request.project)?.filter(|p| p.name == request.project)
        else {
            return Err(Error::ProjectNotFound(request.project));
        };
        let seq = db::allocate_seq(&tx, project.id)?;
        let id = DocumentId::new(&project.key, seq).to_string();
        let named = (project.name.as_str(), doc_type.as_str(), title.as_str());
        let path = first_path(&tx, &paths.home, named, &id, request.multifile)?;
        let row = DocumentRow {
            id: id.clone(),
            project_id: project.id,
            project: project.name,
            seq,
            doc_type,
            title,
            path,
            status,
            revision: 1,
            created_at: now.clone(),
            created_by: actor.name().to_owned(),
            updated_at: now.clone(),
            updated_by: actor.name().to_owned(),
            client: actor.client().to_owned(),
            content_sha256: Vec::new(),
            archived_at: None,
            archived_by: None,
            archive_reason: None,
            multifile: request.multifile,
            main_revision: 1,
            status_changed_at: Some(now),
            status_changed_by: Some(actor.name().to_owned()),
        };
        let (row, fields, journal) = write_revision(
            &tx,
            &paths.home,
            settings,
            row,
            &extra,
            &request.content,
            None,
            actor.key_id(),
        )?;
        let changed = Changed {
            id: row.id.clone(),
            revision: row.revision,
            path: row.path.clone(),
            file: None,
            front_matter: fields,
            warnings: super::key_files::warnings_of(guard.as_ref()),
        };
        let touched = main_touch(&row, FileChange::Added);
        let commit = Change {
            row: &row,
            at,
            action: Action::Create,
            summary: &summary,
            actor,
            paths: &[&row.path],
            files: &touched,
            stamped: true,
        };
        finish(tx, history.as_ref(), journal, &commit)?;
        let decided = stated(
            None,
            &request.front_matter,
            None,
            (Some(&row.status), &extra),
        );
        Ok(self.with_stated(actor, changed, &decided))
    }

    /// `changed`, once the approvals its write `stated` are recorded, with
    /// a warning for each that could not be. The caller holds the write
    /// lock.
    pub(super) fn with_stated(
        &mut self,
        actor: &Actor,
        mut changed: Changed,
        stated: &[super::stated::Stated],
    ) -> Changed {
        let written = (changed.id.as_str(), changed.revision);
        let warnings = self.record_stated(actor, written, stated);
        changed.warnings.extend(warnings);
        changed
    }

    /// Checks a new document's type, status, title and front matter, with
    /// the defaults filled in.
    fn check_new(
        &self,
        request: &NewDocument,
        vars: &WriteContext<'_>,
    ) -> Result<(String, String, String, Fields), Error> {
        let doc_type = request
            .doc_type
            .clone()
            .unwrap_or_else(|| self.settings.default_type.clone());
        check_member("type", &doc_type, &self.settings.types)?;
        let mut status = request
            .status
            .clone()
            .unwrap_or_else(|| self.settings.default_status.clone());
        check_member("status", &status, &self.settings.statuses)?;
        let title = check_document_title(&request.title).map_err(|m| Error::invalid("title", m))?;
        if request.front_matter.contains_key("status") {
            return Err(Error::invalid(
                "front_matter",
                "\"status\" has its own parameter",
            ));
        }
        let mut extra = Fields::new();
        front_matter::apply(
            &mut status,
            &mut extra,
            &variables::fill(&request.front_matter, vars)?,
            &[],
            &self.settings.statuses,
        )
        .map_err(|e| Error::invalid("front_matter", e.0))?;
        if let Some(guard) = vars.keys {
            guard.check(&doc_type, None, &Fields::new(), &extra, Some(vars.actor))?;
        }
        super::workflow::check_start(&self.settings, &doc_type, &status)?;
        Ok((doc_type, status, title, extra))
    }

    /// Replaces a document's body (and optionally sets front matter keys).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Conflict`] when `expected_revision` is stale,
    /// [`Error::Integrity`] when the file changed behind the store's back,
    /// [`Error::Invalid`] when neither the body nor the front matter would
    /// change, and the errors of [`Store::create`].
    pub fn update(&mut self, actor: &Actor, request: Update) -> Result<Changed, Error> {
        let revision = Revision {
            expected: Some(request.expected_revision),
            given: Some(&request.front_matter),
            ..Revision::of(
                &request.id,
                Action::Update,
                tidy_line(request.summary.as_deref()),
            )
        };
        self.revise_with(actor, &revision, |draft, settings, vars| {
            let before = draft.clone();
            apply_front_matter(draft, &request.front_matter, &[], settings, vars)?;
            draft.body = request.content;
            draft.changed_from(
                &before,
                "content",
                "the content and front matter are unchanged",
            )
        })
        .map(|(changed, _)| changed)
    }

    /// Changes a document's title, moving its file and keeping the old
    /// title in `aliases`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad or unchanged title, and the
    /// errors of [`Store::update`].
    pub fn rename(
        &mut self,
        actor: &Actor,
        id: &str,
        title: &str,
        expected_revision: Option<u64>,
    ) -> Result<Changed, Error> {
        self.rename_with(
            actor,
            id,
            title,
            expected_revision,
            super::RenameOptions::default(),
        )
        .map(|renamed| renamed.changed)
    }

    /// [`Store::rename`], and with `options.rewrite_links` the wiki links
    /// to the old title in the project's other live documents rewritten to
    /// the new one, in the same commit: each such document gets a `relink`
    /// revision. All or nothing.
    ///
    /// # Errors
    ///
    /// The errors of [`Store::rename`]; [`Error::Integrity`] when a file of
    /// a document with links to rewrite was changed by hand; and
    /// [`Error::Invalid`] on `rewrite_links` when a rewritten file would be
    /// over `server.max_document_bytes` or a link has a comment inside the
    /// old title.
    pub fn rename_with(
        &mut self,
        actor: &Actor,
        id: &str,
        title: &str,
        expected_revision: Option<u64>,
        options: super::RenameOptions,
    ) -> Result<super::Renamed, Error> {
        let title = check_document_title(title).map_err(|m| Error::invalid("title", m))?;
        let edit = |draft: &mut Draft, _: &Settings, _: &WriteContext<'_>| {
            if draft.title == title {
                return Err(Error::invalid("title", "is already the document's title"));
            }
            let old_title = std::mem::replace(&mut draft.title, title.clone());
            front_matter::add_alias(&mut draft.extra, &old_title);
            if let Some(serde_json::Value::Array(aliases)) = draft.extra.get_mut("aliases") {
                aliases.retain(|alias| alias.as_str() != Some(title.as_str()));
            }
            Ok(())
        };
        let request = Revision {
            expected: expected_revision,
            relink: options.rewrite_links,
            ..Revision::of(id, Action::Rename, None)
        };
        let (changed, relinked) = self.revise_with(actor, &request, edit)?;
        Ok(super::Renamed { changed, relinked })
    }

    /// Sets and removes front matter keys.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] when nothing would change or a front
    /// matter rule is broken, and the errors of [`Store::update`].
    pub fn change_front_matter(
        &mut self,
        actor: &Actor,
        id: &str,
        set: &Fields,
        remove: &[String],
        expected_revision: Option<u64>,
    ) -> Result<Changed, Error> {
        self.change_front_matter_with_summary(actor, id, set, remove, expected_revision, None)
    }

    /// [`Store::change_front_matter`] with a summary, the revision's
    /// summary in the history and, while the status workflow is on, the
    /// reason a status change needs (JD-128 REQ-03).
    ///
    /// # Errors
    ///
    /// As [`Store::change_front_matter`].
    pub fn change_front_matter_with_summary(
        &mut self,
        actor: &Actor,
        id: &str,
        set: &Fields,
        remove: &[String],
        expected_revision: Option<u64>,
        summary: Option<&str>,
    ) -> Result<Changed, Error> {
        let change = FrontMatterChange {
            document_id: id,
            file: None,
            set,
            remove,
            expected_revision,
            summary,
            approval: None,
        };
        self.change_front_matter_as(actor, &change)
    }

    /// [`Store::change_front_matter_with_summary`], or for one of its other
    /// files [`Store::change_file_front_matter`], for a write that may name
    /// the approval it acts on.
    ///
    /// # Errors
    ///
    /// As those; with [`FrontMatterChange::approval`],
    /// [`Error::ApprovalNotFound`] for a number the document has not given,
    /// and [`Error::Invalid`] on `approval` with why the write cannot act
    /// on it. Nothing is then written.
    pub fn change_front_matter_as(
        &mut self,
        actor: &Actor,
        change: &FrontMatterChange<'_>,
    ) -> Result<Changed, Error> {
        let FrontMatterChange { set, remove, .. } = *change;
        if set.is_empty() && remove.is_empty() {
            return Err(Error::invalid(
                "front_matter",
                "nothing to change; give keys to set or remove",
            ));
        }
        if let Some(file) = change.file {
            return self.change_file_front_matter_as(actor, file, change);
        }
        let revision = Revision {
            expected: change.expected_revision,
            given: Some(set),
            approval: change.approval,
            ..Revision::of(
                change.document_id,
                Action::FrontMatter,
                tidy_line(change.summary),
            )
        };
        self.revise_with(actor, &revision, |draft, settings, vars| {
            let before = draft.clone();
            apply_front_matter(draft, set, remove, settings, vars)?;
            draft.changed_from(
                &before,
                "front_matter",
                "nothing would change; the keys already have these values",
            )
        })
        .map(|(changed, _)| changed)
    }

    /// The web interface's Change status (JD-128 D-05): sets the main
    /// file's `status`, with `reason` as the summary, as
    /// [`Store::change_front_matter_with_summary`] does, with the status
    /// workflow on or off (JD-156 REQ-04), but only while the document is
    /// still at `expected_revision`: a change to any of its files since
    /// conflicts (AMD01-REQ-05), where MCP's rule is file-local. The page
    /// asks for the reason; here it is only recorded.
    ///
    /// # Errors
    ///
    /// [`Error::Conflict`] when the document changed, and the errors of
    /// [`Store::change_front_matter_with_summary`].
    pub fn change_status_as_shown(
        &mut self,
        actor: &Actor,
        id: &str,
        status: &str,
        expected_revision: u64,
        reason: &str,
    ) -> Result<Changed, Error> {
        let mut set = Fields::new();
        set.insert("status".to_owned(), status.into());
        let request = Revision {
            expected: Some(expected_revision),
            whole_document: true,
            ..Revision::of(id, Action::FrontMatter, tidy_line(Some(reason)))
        };
        self.revise_with(actor, &request, |draft, settings, vars| {
            let before = draft.clone();
            apply_front_matter(draft, &set, &[], settings, vars)?;
            draft.changed_from(
                &before,
                "front_matter",
                "nothing would change; the keys already have these values",
            )
        })
        .map(|(changed, _)| changed)
    }

    /// Removes a document from the vault and from listings. The history
    /// keeps every revision.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] without a reason, and the errors of
    /// [`Store::update`].
    pub fn archive(&mut self, actor: &Actor, id: &str, reason: &str) -> Result<Archived, Error> {
        let reason =
            tidy_line(Some(reason)).ok_or_else(|| Error::invalid("reason", "must not be empty"))?;
        let id = parse_id(id)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let Self {
            paths,
            conn,
            history,
            ..
        } = self;
        let _lock = begin_write(paths, conn, history.as_ref())?;
        let tx = conn.transaction()?;
        let mut row = live_row(&tx, &id)?;
        let text = read_verified(&paths.home, &row)?;
        let parsed = front_matter::parse(&text).map_err(|_| integrity(&row))?;
        super::legacy_keys::refuse_main(&row, &parsed.fields)?;
        if row.multifile {
            super::files::verify_files(&tx, &paths.home, &row)?;
            super::beside::verify(&tx, &paths.home, &row)?;
        }

        row.revision += 1;
        row.main_revision = row.revision;
        row.updated_at.clone_from(&now);
        actor.name().clone_into(&mut row.updated_by);
        actor.client().clone_into(&mut row.client);
        row.archived_at = Some(now.clone());
        row.archived_by = Some(actor.name().to_owned());
        row.archive_reason = Some(reason.clone());
        db::save_document(&tx, &row)?;
        db::unindex_document(&tx, &row)?;
        // The answers nobody has sent yet go with it (JD-179 D-13).
        db::clear_unsent_of_document(&tx, &row.id)?;

        let file = paths.home.join(&row.path);
        let mut journal = Journal::default();
        journal.remove(&file)?;
        let mut touched = main_touch(&row, FileChange::Removed);
        let removed = super::folders::archive_files(
            &tx,
            &paths.home,
            &row,
            actor,
            &mut journal,
            &mut touched,
        )?;
        let mut changed: Vec<&str> = vec![&row.path];
        changed.extend(removed.iter().map(String::as_str));
        let commit = Change {
            row: &row,
            at,
            action: Action::Archive,
            summary: &reason,
            actor,
            paths: &changed,
            files: &touched,
            stamped: false,
        };
        finish(tx, history.as_ref(), journal, &commit)?;
        super::folders::clean_after_move(&paths.home, &row.path, None);
        Ok(Archived {
            id: row.id,
            revision: row.revision,
            archived_at: now,
        })
    }

    /// Reads a document: the latest revision, or `version`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Archived`], [`Error::Invalid`]
    /// for a revision that does not exist, and storage errors.
    pub fn get(&self, id: &str, version: Option<u64>) -> Result<Fetched, Error> {
        let id = parse_id(id)?;
        let row = live_row(&self.conn, &id)?;
        let wanted = version.unwrap_or(row.revision);
        let revision = revision_with_content(&self.conn, &row, wanted, "version")?;

        let current = (wanted == row.revision)
            .then(|| read_verified(&self.paths.home, &row))
            .transpose();
        let markdown = match current {
            Ok(Some(text)) => text,
            Ok(None) => self.committed_text(&row, &revision)?,
            Err(error) => {
                tracing::warn!(%error, "serving the committed revision instead of the file");
                self.committed_text(&row, &revision)?
            }
        };
        let files = if row.multifile {
            super::files::live_paths_at(&self.conn, &row, wanted)?
        } else {
            Vec::new()
        };
        Ok(Fetched {
            document: document_info(&self.conn, &row)?,
            revision: revision.into(),
            markdown,
            file: None,
            files,
        })
    }

    /// The file as committed at `revision`.
    pub(super) fn committed_text(
        &self,
        row: &DocumentRow,
        revision: &RevisionRow,
    ) -> Result<String, Error> {
        let bytes = self.history.show(&revision.commit_id, &revision.path)?;
        String::from_utf8(bytes).map_err(|_| integrity(row))
    }

    /// Lists a project's live documents.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a bad type,
    /// status, start or limit, and database errors.
    pub fn list(&self, request: &ListRequest) -> Result<Listing, Error> {
        self.list_across(&ListAcross {
            projects: vec![request.project.clone()],
            doc_types: request
                .doc_type
                .iter()
                .filter(|t| *t != "all")
                .cloned()
                .collect(),
            statuses: request.status.iter().cloned().collect(),
            marked: None,
            sort: request.sort,
            start: request.start,
            limit: request.limit,
        })
    }

    /// One page of the live documents of several projects, filtered by
    /// several types and statuses. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`] naming the first unknown project,
    /// [`Error::Invalid`] for no project, a bad type, status, start or
    /// limit, and database errors.
    pub fn list_across(&self, request: &ListAcross) -> Result<Listing, Error> {
        for doc_type in &request.doc_types {
            check_member("type", doc_type, &self.settings.types)?;
        }
        for status in &request.statuses {
            check_member("status", status, &self.settings.statuses)?;
        }
        if request.start == 0 {
            return Err(Error::invalid("start", "must be 1 or more"));
        }
        if request.limit == 0 || request.limit > MAX_LIST_LIMIT {
            return Err(Error::invalid(
                "limit",
                format!("must be 1 to {MAX_LIST_LIMIT}"),
            ));
        }
        if request.projects.is_empty() {
            return Err(Error::invalid("project", "names no project"));
        }
        let mut project_ids: Vec<i64> = Vec::with_capacity(request.projects.len());
        for name in &request.projects {
            let project = db::find_project(&self.conn, name)?
                .filter(|p| p.name == *name)
                .ok_or_else(|| Error::ProjectNotFound(name.clone()))?;
            if !project_ids.contains(&project.id) {
                project_ids.push(project.id);
            }
        }
        let doc_types: Vec<&str> = request.doc_types.iter().map(String::as_str).collect();
        let statuses: Vec<&str> = request.statuses.iter().map(String::as_str).collect();
        let offset = request.start - 1;
        let (rows, total) = db::list_documents_across(
            &self.conn,
            &ListAcrossQuery {
                project_ids: &project_ids,
                doc_types: &doc_types,
                statuses: &statuses,
                marked: request
                    .marked
                    .as_ref()
                    .map(|(user, mark)| (user.as_str(), mark.as_str())),
                sort: request.sort,
                offset,
                limit: request.limit,
            },
        )?;
        let shown = offset + rows.len() as u64;
        Ok(Listing {
            items: rows
                .iter()
                .map(|row| document_info(&self.conn, row))
                .collect::<Result<_, _>>()?,
            total,
            next_start: (shown < total).then_some(shown + 1),
        })
    }

    /// Writes a new revision of an existing document: `edit` changes the
    /// draft, then the file is rewritten (and moved if the title or type
    /// changed).
    pub(super) fn revise(
        &mut self,
        actor: &Actor,
        id: &str,
        expected: Option<u64>,
        action: Action,
        summary: Option<String>,
        edit: impl FnOnce(&mut Draft, &Settings, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<Changed, Error> {
        let request = Revision {
            expected,
            ..Revision::of(id, action, summary)
        };
        self.revise_with(actor, &request, edit)
            .map(|(changed, _)| changed)
    }

    /// [`Store::revise`] for a restore: `summary` is the commit's, with a
    /// default filled in; `reason` is the one the client gave, which a
    /// status change needs while the workflow is on.
    pub(super) fn revise_restoring(
        &mut self,
        actor: &Actor,
        (id, expected): (&str, Option<u64>),
        (summary, reason): (String, Option<String>),
        edit: impl FnOnce(&mut Draft, &Settings, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<Changed, Error> {
        let request = Revision {
            expected,
            reason,
            ..Revision::of(id, Action::Restore, Some(summary))
        };
        self.revise_with(actor, &request, edit)
            .map(|(changed, _)| changed)
    }

    /// The key list check for a revision of `id`. Restoring brings back
    /// what the history holds, so it is not checked (JD-124 D-07).
    fn revision_guard(
        &self,
        id: &str,
        action: Action,
    ) -> Result<Option<super::key_files::KeyGuard>, Error> {
        if action == Action::Restore {
            Ok(None)
        } else {
            self.key_guard_for(id)
        }
    }

    /// The key list a restore names legacy keys by, read under the write
    /// lock (JD-131); none for any other write.
    fn restore_key_list(
        &self,
        id: &str,
        action: Action,
    ) -> Result<Option<std::sync::Arc<crate::document::keys::KeyList>>, Error> {
        if action == Action::Restore {
            self.document_key_list(id).map(Some)
        } else {
            Ok(None)
        }
    }

    /// [`Store::revise`], rewriting the links to the document's old title
    /// in the same commit when `request.relink` (a rename).
    fn revise_with(
        &mut self,
        actor: &Actor,
        request: &Revision<'_>,
        edit: impl FnOnce(&mut Draft, &Settings, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<(Changed, Vec<super::Relinked>), Error> {
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        self.revise_locked(actor, request, edit)
    }

    /// [`Store::revise_with`] while the caller holds the write lock.
    fn revise_locked(
        &mut self,
        actor: &Actor,
        request: &Revision<'_>,
        edit: impl FnOnce(&mut Draft, &Settings, &WriteContext<'_>) -> Result<(), Error>,
    ) -> Result<(Changed, Vec<super::Relinked>), Error> {
        let Revision {
            id,
            action,
            ref summary,
            relink,
            ..
        } = *request;
        // Under the write lock (JD-124 AMD01-REQ-06), as is a restore's
        // key list (JD-131).
        let guard = self.revision_guard(id, action)?;
        let restore_keys = self.restore_key_list(&parse_id(id)?.to_string(), action)?;
        let named = self.named_approval(id, request.approval)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let tx = conn.transaction()?;
        let vars = (actor, now.as_str(), guard.as_ref(), restore_keys.as_deref());
        let mut before = None;
        let edit = |draft: &mut Draft, settings: &Settings, vars: &WriteContext<'_>| {
            before = Some((draft.status.clone(), draft.extra.clone()));
            edit(draft, settings, vars)
        };
        let (mut row, draft) = checked_draft(&tx, &paths.home, settings, request, vars, edit)?;
        let decided = request.given.map_or_else(Vec::new, |given| {
            let before = before
                .as_ref()
                .map(|(status, extra)| (Some(status.as_str()), extra));
            stated(None, given, before, (Some(&draft.status), &draft.extra))
        });
        let decided = following(named.as_ref(), None, decided)?;
        let plans = if relink {
            super::relink::plan(&tx, &paths.home, &row, &draft.title)?
        } else {
            Vec::new()
        };

        let old_path = row.path.clone();
        let old_title = std::mem::replace(&mut row.title, draft.title);
        let old_type = std::mem::replace(&mut row.doc_type, draft.doc_type);
        if row.title != old_title || row.doc_type != old_type {
            row.path = moved_path(&tx, &paths.home, &row, &old_path)?;
        }
        let stamped = next_main_revision(&mut row, draft.status, &now, actor);
        let (row, fields, journal, moved) = super::folders::write_main(
            &tx,
            &paths.home,
            settings,
            row,
            &draft.extra,
            &draft.body,
            &old_path,
            actor.key_id(),
        )?;
        let (relinked_journal, relinked) =
            super::relink::write(&tx, &paths.home, settings, actor, &now, plans)?;
        let journal = journal.then(relinked_journal);
        let summary = summary.clone().unwrap_or_else(|| match action {
            Action::Rename => format!("{old_title} → {}", row.title),
            Action::Move => format!("{old_type} → {}", row.doc_type),
            _ => String::new(),
        });
        let changed = Changed {
            id: row.id.clone(),
            revision: row.revision,
            path: row.path.clone(),
            file: None,
            front_matter: fields,
            warnings: super::key_files::warnings_of(guard.as_ref()),
        };
        let touched = super::folders::main_moved(&row, &old_path);
        let mut changed_paths: Vec<&str> = vec![&old_path, &row.path];
        changed_paths.extend(moved.iter().map(String::as_str));
        let commit = Change {
            row: &row,
            at,
            action,
            summary: &summary,
            actor,
            paths: &changed_paths,
            files: &touched,
            stamped,
        };
        finish_with(tx, history.as_ref(), journal, &commit, &relinked)?;
        if old_path != row.path {
            super::folders::clean_after_move(&paths.home, &old_path, Some(&row.path));
        }
        let relinked = super::relink::refreshed(relinked);
        Ok((self.with_stated(actor, changed, &decided), relinked))
    }

    /// Whether [`Store::remove_key_locked`] with these would be refused:
    /// every check it makes, writing nothing. The caller holds the write
    /// lock.
    pub(super) fn check_key_removal(
        &self,
        actor: &Actor,
        id: &str,
        key: &str,
    ) -> Result<(), Error> {
        let guard = self.revision_guard(id, Action::FrontMatter)?;
        let now = self.now();
        let vars = (actor, now.as_str(), guard.as_ref(), None);
        let request = Revision::of(id, Action::FrontMatter, None);
        let (mut row, draft) = checked_draft(
            &self.conn,
            &self.paths.home,
            &self.settings,
            &request,
            vars,
            |draft, settings, vars| {
                apply_front_matter(draft, &Fields::new(), &[key.to_owned()], settings, vars)
            },
        )?;
        next_main_revision(&mut row, draft.status, &now, actor);
        render_main(
            &self.settings,
            &row,
            &draft.extra,
            &draft.body,
            actor.key_id(),
        )?;
        Ok(())
    }

    /// Removes `key` from the main file's front matter in one revision,
    /// whatever revision the document is at. The caller holds the write
    /// lock.
    pub(super) fn remove_key_locked(
        &mut self,
        actor: &Actor,
        id: &str,
        key: &str,
        summary: &str,
    ) -> Result<Changed, Error> {
        let request = Revision::of(id, Action::FrontMatter, tidy_line(Some(summary)));
        self.revise_locked(actor, &request, |draft, settings, vars| {
            apply_front_matter(draft, &Fields::new(), &[key.to_owned()], settings, vars)
        })
        .map(|(changed, _)| changed)
    }
}

/// The live document `request` revises and its next text: read, checked
/// against the index with every other file of it, then changed by `edit`
/// under the key list and the status workflow. Writes nothing.
fn checked_draft(
    conn: &Connection,
    home: &Path,
    settings: &Settings,
    request: &Revision<'_>,
    vars: (
        &Actor,
        &str,
        Option<&super::key_files::KeyGuard>,
        Option<&crate::document::keys::KeyList>,
    ),
    edit: impl FnOnce(&mut Draft, &Settings, &WriteContext<'_>) -> Result<(), Error>,
) -> Result<(DocumentRow, Draft), Error> {
    let row = live_row(conn, &parse_id(request.id)?)?;
    if let Some(expected) = request.expected {
        check_revision(&row, expected, request.action, request.whole_document)?;
    }
    let text = read_verified(home, &row)?;
    if row.multifile {
        super::files::verify_files(conn, home, &row)?;
        super::beside::verify(conn, home, &row)?;
    }
    let parsed = front_matter::parse(&text).map_err(|_| integrity(&row))?;
    super::legacy_keys::refuse_main(&row, &parsed.fields)?;
    let mut draft = Draft {
        title: row.title.clone(),
        doc_type: row.doc_type.clone(),
        status: row.status.clone(),
        extra: front_matter::extras(&parsed.fields),
        body: parsed.body.to_owned(),
    };
    edit_checked(&mut draft, settings, vars, request.reason.as_deref(), edit)?;
    if request.action.brings_text() {
        check_questions(Some(parsed.body), &draft.body)?;
    }
    Ok((row, draft))
}

/// Refuses a mistake in the marker of a question (JD-179 D-06) that a write
/// makes, which turns the body `before`, if there was one, into `after`.
pub(super) fn check_questions(before: Option<&str>, after: &str) -> Result<(), Error> {
    questions::check(before, after)
        .map_err(|refusal| Error::invalid("content", format!("{refusal}. Nothing was written")))
}

/// Where the new document `id` goes, with its project, type and title.
fn first_path(
    conn: &Connection,
    home: &Path,
    (project, doc_type, title): (&str, &str, &str),
    id: &str,
    multifile: bool,
) -> Result<String, Error> {
    let layout = if multifile {
        Layout::Folder(&[])
    } else {
        Layout::Single
    };
    choose_path(conn, home, project, doc_type, title, id, None, &layout)
}

/// Where `row` goes after its title or type changed from `old_path`.
fn moved_path(
    conn: &Connection,
    home: &Path,
    row: &DocumentRow,
    old_path: &str,
) -> Result<String, Error> {
    let own = if row.multifile {
        let live = db::live_files(conn, &row.id)?;
        top_level_stems(live.iter().map(|f| f.path.as_str()))
    } else {
        Vec::new()
    };
    let layout = if row.multifile {
        Layout::Folder(&own)
    } else {
        Layout::Single
    };
    choose_path(
        conn,
        home,
        &row.project,
        &row.doc_type,
        &row.title,
        &row.id,
        Some(old_path),
        &layout,
    )
}

/// A change of one file's front matter, for
/// [`Store::change_front_matter_as`].
#[derive(Debug, Clone, Copy)]
pub struct FrontMatterChange<'a> {
    /// The document's ID.
    pub document_id: &'a str,
    /// The file, when it is not the main file.
    pub file: Option<&'a str>,
    /// The keys to set.
    pub set: &'a Fields,
    /// The keys to remove.
    pub remove: &'a [String],
    /// Refuse the change unless the file is as it was at this revision.
    pub expected_revision: Option<u64>,
    /// A summary for the history.
    pub summary: Option<&'a str>,
    /// The ID of the user's approval that the change acts on, such as
    /// `JD-42-A3`: it must stand and be for this file, its present text and
    /// the one decision that `set` states (JD-173 AMD01-D-04).
    pub approval: Option<&'a str>,
}

/// A revision for [`Store::revise_with`] to write.
struct Revision<'a> {
    id: &'a str,
    expected: Option<u64>,
    action: Action,
    summary: Option<String>,
    /// The summary the client gave, which a status change needs while the
    /// status workflow is on (JD-128 REQ-03).
    reason: Option<String>,
    /// Rewrite the links to the old title (a rename with `rewrite_links`).
    relink: bool,
    /// Conflict on a change to any file of the document since `expected`,
    /// not only to the main file: the web interface's Change status, so a
    /// user approves only what they saw (JD-128 AMD01-REQ-05).
    whole_document: bool,
    /// The front matter the client gave, which may state an approval
    /// (JD-173 D-16); none for a write that takes none.
    given: Option<&'a Fields>,
    /// The ID of the approval the client says it acts on
    /// ([`FrontMatterChange::approval`]).
    approval: Option<&'a str>,
}

impl<'a> Revision<'a> {
    /// A write of `id` at any revision, `summary` also its reason.
    fn of(id: &'a str, action: Action, summary: Option<String>) -> Self {
        Self {
            id,
            expected: None,
            action,
            reason: summary.clone(),
            summary,
            relink: false,
            whole_document: false,
            given: None,
            approval: None,
        }
    }
}

/// `row`'s main file with `extra` and `body`, written with `key`
/// ([`write_revision`]), its size checked.
fn render_main(
    settings: &Settings,
    row: &DocumentRow,
    extra: &Fields,
    body: &str,
    key: Option<&str>,
) -> Result<String, Error> {
    // The key writing this revision, or none (JD-108 D-07).
    let mut extra = extra.clone();
    match key {
        Some(key) => {
            extra.insert("updated_by_key".to_owned(), key.into());
        }
        None => {
            extra.shift_remove("updated_by_key");
        }
    }
    let text = front_matter::render(&header(row), &extra, body)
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

/// Renders `row` with `extra` and `body` (`updated_by_key` set to `key`, the
/// writing API key's ID, or removed when there is none), checks the size, saves and
/// indexes the row (inserting it when there is no `old_path`), and writes
/// the file (moving it from `old_path` if given and different). The returned journal undoes the file changes if it is
/// dropped before [`finish`] completes it.
#[expect(
    clippy::too_many_arguments,
    reason = "the revision's row, its parts, where it was and who writes it"
)]
pub(super) fn write_revision(
    conn: &Connection,
    home: &Path,
    settings: &Settings,
    mut row: DocumentRow,
    extra: &Fields,
    body: &str,
    old_path: Option<&str>,
    key: Option<&str>,
) -> Result<(DocumentRow, Fields, Journal), Error> {
    let text = render_main(settings, &row, extra, body, key)?;
    row.content_sha256 = sha256(text.as_bytes());
    if old_path.is_some() {
        db::save_document(conn, &row)?;
    } else {
        db::insert_document(conn, &row)?;
    }
    let parsed = front_matter::parse(&text).map_err(|e| Error::invalid("front_matter", e.0))?;
    db::index_document(conn, &row, &parsed.fields, parsed.body)?;
    let fields = parsed.fields;

    let new_file = home.join(&row.path);
    let mut journal = Journal::default();
    match old_path {
        Some(old) if old != row.path => {
            let old_file = home.join(old);
            if old.eq_ignore_ascii_case(&row.path) {
                super::vault::refuse_occupied(home, old, &row.path)?;
                journal.rename(&old_file, &new_file)?;
                journal.write(&new_file, text.as_bytes())?;
            } else {
                journal.write(&new_file, text.as_bytes())?;
                journal.remove(&old_file)?;
            }
        }
        _ => journal.write(&new_file, text.as_bytes())?,
    }
    Ok((row, fields, journal))
}

/// One revision about to be committed.
pub(super) struct Change<'a> {
    pub(super) row: &'a DocumentRow,
    /// Commit time: the revision's `updated` time.
    pub(super) at: jiff::Timestamp,
    pub(super) action: Action,
    pub(super) summary: &'a str,
    pub(super) actor: &'a Actor,
    pub(super) paths: &'a [&'a str],
    /// For a multi-file document, the files the revision changes, recorded
    /// as `JoeDocs-File` trailers and in `revision_files`; empty otherwise.
    pub(super) files: &'a [FileTouch],
    /// Whether the revision stamps `status_changed` and
    /// `status_changed_by` (creation, or a status change), recorded as a
    /// [`STATUS_CHANGED_TRAILER`] so `reindex` takes the stamp only from
    /// revisions the server stamped (JD-128 AMD01-D-01).
    pub(super) stamped: bool,
}

/// One file of a multi-file document changed by a revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileTouch {
    /// Path inside the folder, without `.md`; the main file's stem for the
    /// main file.
    pub(super) path: String,
    pub(super) main: bool,
    pub(super) change: FileChange,
    /// The path before a rename.
    pub(super) from: Option<String>,
}

/// The main file's touch for a revision of `row`, when it is multi-file.
pub(super) fn main_touch(row: &DocumentRow, change: FileChange) -> Vec<FileTouch> {
    if !row.multifile {
        return Vec::new();
    }
    vec![FileTouch {
        path: super::files::main_stem(row).to_owned(),
        main: true,
        change,
        from: None,
    }]
}

/// [`check_expected`], or for a `whole_document` request (the web
/// interface's Change status) `expected` must be the document's current
/// revision, whichever file changed since (JD-128 AMD01-REQ-05).
fn check_revision(
    row: &DocumentRow,
    expected: u64,
    action: Action,
    whole_document: bool,
) -> Result<(), Error> {
    if whole_document && expected != row.revision {
        return Err(Error::Conflict {
            id: row.id.clone(),
            expected,
            current: row.revision,
        });
    }
    check_expected(row, expected, action)
}

/// Checks `expected` against `row` for `action`. A change to the content or
/// front matter of a multi-file document's main file conflicts only when
/// the main file changed after `expected` (or `expected` is ahead of the
/// document), so changes to its other files do not get in the way. Every
/// other change needs the current revision.
pub(super) fn check_expected(
    row: &DocumentRow,
    expected: u64,
    action: Action,
) -> Result<(), Error> {
    let file_change = matches!(
        action,
        Action::Update | Action::Edit | Action::Append | Action::FrontMatter
    );
    if row.multifile && file_change {
        if row.main_revision > expected || expected > row.revision {
            return Err(Error::FileConflict {
                id: row.id.clone(),
                file: super::files::main_stem(row).to_owned(),
                expected,
                file_revision: row.main_revision,
                current: row.revision,
            });
        }
    } else if expected != row.revision {
        return Err(Error::Conflict {
            id: row.id.clone(),
            expected,
            current: row.revision,
        });
    }
    Ok(())
}

/// Commits the change to history, then records the revision and the new
/// history head and commits the transaction. If the history commit fails,
/// the vault files are restored and the transaction rolls back.
pub(super) fn finish(
    tx: Transaction<'_>,
    history: &dyn History,
    journal: Journal,
    change: &Change<'_>,
) -> Result<(), Error> {
    finish_with(tx, history, journal, change, &[])
}

/// [`finish`], with the documents a rename rewrote links in: each is named
/// by a `JoeDocs-Relinked` trailer (and its files by
/// `JoeDocs-Relinked-File`) and gets a `relink` revision in the same
/// commit.
pub(super) fn finish_with(
    tx: Transaction<'_>,
    history: &dyn History,
    journal: Journal,
    change: &Change<'_>,
    relinked: &[super::relink::Written],
) -> Result<(), Error> {
    let Change {
        row,
        at,
        action,
        summary,
        actor,
        paths,
        files,
        stamped,
    } = *change;
    let subject = if summary.is_empty() {
        format!("{} {}", action.verb(), row.id)
    } else {
        format!("{} {}: {summary}", action.verb(), row.id)
    };
    let mut message = format!(
        "{subject}\n\nJoeDocs-Document: {}\nJoeDocs-Revision: {}\nJoeDocs-Action: {}\nJoeDocs-Client: {}\n",
        row.id,
        row.revision,
        action.name(),
        actor.client(),
    );
    for touch in files {
        let _ = writeln!(message, "{FILE_TRAILER}: {}.md", touch.path);
        if let Some(from) = &touch.from {
            let _ = writeln!(message, "{FILE_FROM_TRAILER}: {from}.md");
        }
    }
    // Every sub-file a revision adds is a new row, which records the
    // writer's key ID (`file_changes::save`).
    if actor.key_id().is_some() {
        for touch in files
            .iter()
            .filter(|t| !t.main && t.change == FileChange::Added)
        {
            let _ = writeln!(message, "{FILE_CREATED_KEY_TRAILER}: {}.md", touch.path);
        }
    }
    if stamped {
        let _ = writeln!(message, "{STATUS_CHANGED_TRAILER}: {}", row.id);
    }
    super::relink::write_trailers(&mut message, relinked);
    let mut changed: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
    changed.dedup();
    changed.extend(relinked.iter().flat_map(|w| w.vaults.iter().cloned()));
    let commit_id = history.commit(&Commit {
        paths: changed,
        author: actor.name().to_owned(),
        at,
        message,
    })?;
    journal.complete();
    db::insert_revision(
        &tx,
        &RevisionRow {
            document_id: row.id.clone(),
            revision: row.revision,
            commit_id: commit_id.clone(),
            path: row.path.clone(),
            action: action.name().to_owned(),
            author: actor.name().to_owned(),
            client: actor.client().to_owned(),
            summary: subject,
            created_at: row.updated_at.clone(),
        },
    )?;
    for touch in files {
        db::insert_revision_file(
            &tx,
            &db::RevisionFileRow {
                document_id: row.id.clone(),
                revision: row.revision,
                path: touch.path.clone(),
                main: touch.main,
                change: touch.change,
                from_path: touch.from.clone(),
            },
        )?;
    }
    let relinking = super::relink::relink_summary(&row.id);
    super::relink::record(&tx, relinked, &commit_id, actor, &relinking)?;
    db::set_history_head(&tx, &commit_id)?;
    tx.commit()?;
    Ok(())
}

/// The trailer naming each file a multi-file revision changes.
pub(super) const FILE_TRAILER: &str = "JoeDocs-File";

/// The trailer naming the document whose approval provenance a commit
/// stamps: `JoeDocs-Status-Changed: JD-7` (JD-128 AMD01-D-01).
pub(super) const STATUS_CHANGED_TRAILER: &str = "JoeDocs-Status-Changed";

/// The trailer after a [`FILE_TRAILER`] giving a renamed file's old path.
pub(super) const FILE_FROM_TRAILER: &str = "JoeDocs-File-From";

/// The trailer naming each sub-file a commit creates with an API key:
/// `JoeDocs-File-Created-Key: notes.md`. `reindex` takes a file's
/// `created_by_key` only from its text at such a commit (JD-153
/// AMD01-D-03).
pub(super) const FILE_CREATED_KEY_TRAILER: &str = "JoeDocs-File-Created-Key";

fn header(row: &DocumentRow) -> Header {
    Header {
        id: row.id.clone(),
        title: row.title.clone(),
        project: row.project.clone(),
        doc_type: row.doc_type.clone(),
        status: row.status.clone(),
        revision: row.revision,
        created: row.created_at.clone(),
        created_by: row.created_by.clone(),
        updated: row.updated_at.clone(),
        updated_by: row.updated_by.clone(),
        client: row.client.clone(),
        status_changed: row.status_changed_at.clone(),
        status_changed_by: row.status_changed_by.clone(),
    }
}

/// Moves `row` to a new revision of its main file with `status`, written
/// by `actor` at `now`. A status change stamps approval provenance, the
/// write's time and who made it, whether the status workflow is on or off
/// (JD-128 D-04); a write that keeps the status keeps the stamp. Returns
/// whether it stamped, for the commit's [`STATUS_CHANGED_TRAILER`].
pub(super) fn next_main_revision(
    row: &mut DocumentRow,
    status: String,
    now: &str,
    actor: &Actor,
) -> bool {
    let stamped = row.status != status;
    if stamped {
        row.status = status;
        row.status_changed_at = Some(now.to_owned());
        row.status_changed_by = Some(actor.name().to_owned());
    }
    row.revision += 1;
    row.main_revision = row.revision;
    now.clone_into(&mut row.updated_at);
    actor.name().clone_into(&mut row.updated_by);
    actor.client().clone_into(&mut row.client);
    stamped
}

/// Sets `set` (its variables filled for the write `vars`) and removes
/// `remove` in `draft`'s front matter.
pub(super) fn apply_front_matter(
    draft: &mut Draft,
    set: &Fields,
    remove: &[String],
    settings: &Settings,
    vars: &WriteContext<'_>,
) -> Result<(), Error> {
    front_matter::apply(
        &mut draft.status,
        &mut draft.extra,
        &variables::fill(set, vars)?,
        remove,
        &settings.statuses,
    )
    .map_err(|e| Error::invalid("front_matter", e.0))
}

pub(super) fn parse_id(id: &str) -> Result<DocumentId, Error> {
    id.parse()
        .map_err(|e: crate::document::InvalidId| Error::invalid("document_id", e.to_string()))
}

pub(super) fn live_row(conn: &Connection, id: &DocumentId) -> Result<DocumentRow, Error> {
    let id = id.to_string();
    let row = db::get_document(conn, &id)?.ok_or_else(|| Error::NotFound(id.clone()))?;
    if row.archived_at.is_some() {
        return Err(Error::Archived(id));
    }
    Ok(row)
}

/// Revision `wanted` of `row`, which must exist and have content.
pub(super) fn revision_with_content(
    conn: &Connection,
    row: &DocumentRow,
    wanted: u64,
    field: &'static str,
) -> Result<RevisionRow, Error> {
    if wanted == 0 || wanted > row.revision {
        return Err(Error::invalid(
            field,
            format!("{} has revisions 1 to {}", row.id, row.revision),
        ));
    }
    let revision = db::get_revision(conn, &row.id, wanted)?
        .ok_or_else(|| Error::invalid(field, format!("revision {wanted} is not indexed")))?;
    if revision.action == ARCHIVE {
        return Err(Error::invalid(
            field,
            format!(
                "revision {wanted} archived {} and has no content; use revision {}",
                row.id,
                wanted - 1
            ),
        ));
    }
    Ok(revision)
}

pub(super) fn integrity(row: &DocumentRow) -> Error {
    Error::Integrity {
        id: row.id.clone(),
        path: row.path.clone(),
    }
}

/// Reads the document's file and checks it is the one the index recorded.
pub(super) fn read_verified(home: &Path, row: &DocumentRow) -> Result<String, Error> {
    let file = home.join(&row.path);
    let bytes = match fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(integrity(row)),
        Err(error) => return Err(Error::io("read", &file)(error)),
    };
    if sha256(&bytes) != row.content_sha256 {
        return Err(integrity(row));
    }
    String::from_utf8(bytes).map_err(|_| integrity(row))
}

/// Picks `<project>/<type>/<stem>.md`, or `<stem> (<id>).md` when that is
/// taken by another document or by a file the index does not know. For a
/// multi-file document it picks the main file of a folder,
/// `<project>/<type>/<stem>/<stem>.md` or `<stem> (<id>)/<stem> (<id>).md`,
/// and a folder named `INDEX` (in any case) always takes the second, since
/// its main file would be the folder's generated `INDEX.md`.
///
/// A folder whose name equals, ignoring case, one of the document's own
/// top-level files (`Layout::Folder`) is taken too: its main file would be
/// that file's path.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a distinct part of the path"
)]
pub(super) fn choose_path(
    conn: &Connection,
    home: &Path,
    project: &str,
    doc_type: &str,
    title: &str,
    id: &str,
    current: Option<&str>,
    layout: &Layout<'_>,
) -> Result<String, Error> {
    let multifile = matches!(layout, Layout::Folder(_));
    let stem = file_stem(title);
    let stems = [stem.clone(), format!("{stem} ({id})")];
    for (index, stem) in stems.iter().enumerate() {
        let candidate = if let Layout::Folder(own) = layout {
            if index == 0 && stem.eq_ignore_ascii_case(crate::document::INDEX_STEM) {
                continue;
            }
            if own.contains(&stem.to_lowercase()) {
                continue;
            }
            format!("{project}/{doc_type}/{stem}/{stem}.md")
        } else {
            format!("{project}/{doc_type}/{stem}.md")
        };
        // What must be free: the folder for a multi-file document, else the file.
        let parent = |path: &str| path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned();
        let (taken, mine) = if multifile {
            (parent(&candidate), current.map(parent))
        } else {
            (candidate.clone(), current.map(str::to_owned))
        };
        let target = home.join(&taken);
        // Ours only when it is the document's own entry, not just a name
        // that differs in case (another file, on a case-sensitive file system).
        let ours = match mine {
            Some(mine) if mine.eq_ignore_ascii_case(&taken) => {
                super::vault::same_entry(&home.join(mine), &target)?
            }
            _ => false,
        };
        let on_disk = super::vault::occupied(&target)?;
        if !db::path_taken(conn, &candidate, Some(id))? && (ours || !on_disk) {
            return Ok(candidate);
        }
    }
    Err(Error::AlreadyExists(format!(
        "a file for \"{title}\" in {project}/{doc_type}"
    )))
}

/// Where a document's main file goes, for [`choose_path`].
pub(super) enum Layout<'a> {
    /// `<project>/<type>/<stem>.md`.
    Single,
    /// `<project>/<type>/<stem>/<stem>.md`, with the case-folded names of
    /// the document's own top-level files, which the folder name must not
    /// equal.
    Folder(&'a [String]),
}

/// The case-folded names of the top-level files among `paths` (paths inside
/// a document folder, without `.md`).
pub(super) fn top_level_stems<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|path| !path.contains('/'))
        .map(str::to_lowercase)
        .collect()
}

pub(super) fn check_member(
    field: &'static str,
    value: &str,
    allowed: &[String],
) -> Result<(), Error> {
    if allowed.iter().any(|a| a == value) {
        Ok(())
    } else {
        Err(Error::invalid(
            field,
            format!("\"{value}\" is not one of: {}", allowed.join(", ")),
        ))
    }
}

/// One line of at most [`MAX_SUMMARY_CHARS`], or `None` when empty.
pub(super) fn tidy_line(text: Option<&str>) -> Option<String> {
    let line: String = text?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_SUMMARY_CHARS)
        .collect();
    (!line.is_empty()).then_some(line)
}

/// The file name of a vault path without its directories and `.md`.
pub(super) fn stem_of(path: &str) -> &str {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    name.strip_suffix(".md").unwrap_or(name)
}

pub(super) fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

/// Removes the type directory, then the project directory, if empty.
pub(super) fn remove_empty_parent(file: &Path) {
    let mut dir = file.parent();
    for _ in 0..2 {
        let Some(path) = dir else { return };
        if fs::remove_dir(path).is_err() {
            return;
        }
        dir = path.parent();
    }
}

/// Runs `edit` on `draft` as `actor` at `now`, then checks the keys it
/// set or removed against the key list `keys` (JD-124 REQ-05), and a
/// status change against the status workflow, with `reason` the summary
/// the client gave (JD-128 REQ-02, REQ-03).
fn edit_checked(
    draft: &mut Draft,
    settings: &Settings,
    (actor, now, keys, restore_keys): (
        &Actor,
        &str,
        Option<&super::key_files::KeyGuard>,
        Option<&crate::document::keys::KeyList>,
    ),
    reason: Option<&str>,
    edit: impl FnOnce(&mut Draft, &Settings, &WriteContext<'_>) -> Result<(), Error>,
) -> Result<(), Error> {
    let before = draft.extra.clone();
    let (doc_type, status) = (draft.doc_type.clone(), draft.status.clone());
    let ctx = WriteContext {
        actor,
        now,
        keys,
        restore_keys,
    };
    edit(draft, settings, &ctx)?;
    if let Some(guard) = keys {
        guard.check(&draft.doc_type, None, &before, &draft.extra, None)?;
    }
    super::workflow::check_change(settings, &doc_type, &status, &draft.status, reason)
}
