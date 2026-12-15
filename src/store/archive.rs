//! Archived documents: listing them and bringing them back (admin only).

use super::documents::{
    Action, Change, Changed, DocumentInfo, check_member, choose_path, finish, integrity, parse_id,
    revision_with_content, write_revision,
};
use super::{Actor, Error, Store, begin_write};
use crate::clock::format_timestamp;
use crate::db;
use crate::document::front_matter;

/// An archived document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedInfo {
    /// The document as it was archived.
    pub document: DocumentInfo,
    /// When it was archived.
    pub archived_at: String,
    /// Key name that archived it.
    pub archived_by: String,
    /// Why.
    pub reason: String,
}

impl Store {
    /// Archived documents, most recently archived first, of one project or
    /// all, and of one type or all.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a type that
    /// is not configured, and database errors.
    pub fn archived(
        &self,
        project: Option<&str>,
        doc_type: Option<&str>,
    ) -> Result<Vec<ArchivedInfo>, Error> {
        if let Some(doc_type) = doc_type {
            check_member("type", doc_type, &self.settings.types)?;
        }
        let project_id = project
            .map(|name| {
                db::find_project(&self.conn, name)?
                    .filter(|p| p.name == name)
                    .map(|p| p.id)
                    .ok_or_else(|| Error::ProjectNotFound(name.to_owned()))
            })
            .transpose()?;
        Ok(db::archived_documents(&self.conn, project_id, doc_type)?
            .into_iter()
            .map(|row| ArchivedInfo {
                document: DocumentInfo::from(&row),
                archived_at: row.archived_at.unwrap_or_default(),
                archived_by: row.archived_by.unwrap_or_default(),
                reason: row.archive_reason.unwrap_or_default(),
            })
            .collect())
    }

    /// Archived documents of the `projects` named, exactly (none lists
    /// none), and of any of `doc_types` (none: every type), most recently
    /// archived first, as [`Store::archived`] lists them (JD-100 REQ-16).
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a type
    /// that is not configured, and database errors.
    pub fn archived_in(
        &self,
        projects: &[String],
        doc_types: &[String],
    ) -> Result<Vec<ArchivedInfo>, Error> {
        for doc_type in doc_types {
            check_member("type", doc_type, &self.settings.types)?;
        }
        for name in projects {
            if db::find_project(&self.conn, name)?.is_none_or(|p| p.name != *name) {
                return Err(Error::ProjectNotFound(name.clone()));
            }
        }
        if projects.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .archived(None, None)?
            .into_iter()
            .filter(|a| projects.contains(&a.document.project))
            .filter(|a| doc_types.is_empty() || doc_types.contains(&a.document.doc_type))
            .collect())
    }

    /// Brings an archived document back as it was before it was archived,
    /// at its old path or, if that is taken, with its ID appended.
    /// A single-file document then converts to multi-file, in a second
    /// revision (`convert`), so the result is its folder's main file.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotFound`], [`Error::Invalid`] when the document is
    /// not archived, and storage errors.
    pub fn unarchive(&mut self, actor: &Actor, id: &str) -> Result<Changed, Error> {
        let id = parse_id(id)?.to_string();
        let at = self.clock.now();
        let now = format_timestamp(at);
        // The key list is read under the write lock (JD-131).
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let list = self.document_key_list(&id)?;
        let Self {
            paths,
            settings,
            conn,
            history,
            ..
        } = self;
        let tx = conn.transaction()?;
        let mut row = db::get_document(&tx, &id)?.ok_or_else(|| Error::NotFound(id.clone()))?;
        if row.archived_at.is_none() {
            return Err(Error::invalid(
                "document_id",
                format!("{id} is not archived"),
            ));
        }
        let before = revision_with_content(&tx, &row, row.revision - 1, "document_id")?;
        let archived = row.clone();
        let (extra, body) = main_then((&tx, history.as_ref()), &row, &before, &list)?;

        let (path, files) = place(&tx, &paths.home, history.as_ref(), &row, (&before, &list))?;
        super::folders::check_file_limit(&row, files.len(), settings.max_files)?;
        row.path = path;
        row.revision += 1;
        row.main_revision = row.revision;
        row.updated_at = now;
        actor.name().clone_into(&mut row.updated_by);
        actor.client().clone_into(&mut row.client);
        row.archived_at = None;
        row.archived_by = None;
        row.archive_reason = None;
        let path = row.path.clone();
        let (row, fields, journal) = write_revision(
            &tx,
            &paths.home,
            settings,
            row,
            &extra,
            &body,
            Some(&path),
            actor.key_id(),
        )?;
        let mut pending = super::folders::Pending {
            journal,
            touched: super::documents::main_touch(&row, crate::db::FileChange::Added),
            paths: vec![row.path.clone()],
        };
        let scope = super::folders::Scope {
            conn: &tx,
            home: &paths.home,
            settings,
            row: &row,
            actor,
        };
        super::folders::add_files(&scope, files.into_values().collect(), &mut pending)?;
        super::comments::bring_back(&scope, history.as_ref(), &archived, &mut pending)?;
        let super::folders::Pending {
            journal,
            touched,
            paths: changed,
        } = pending;
        let changed_paths: Vec<&str> = changed.iter().map(String::as_str).collect();
        let changed = Changed {
            id: row.id.clone(),
            revision: row.revision,
            path: row.path.clone(),
            file: None,
            front_matter: fields,
            warnings: Vec::new(),
        };
        let commit = Change {
            row: &row,
            at,
            action: Action::Unarchive,
            summary: "",
            actor,
            paths: &changed_paths,
            files: &touched,
            stamped: false,
        };
        finish(tx, history.as_ref(), journal, &commit)?;
        if row.multifile {
            return Ok(changed);
        }
        // Every document is multi-file since 0.7.0 (JD-124 REQ-12): a
        // single-file one comes back, then converts, in a second revision.
        // The restore is committed by then, so a conversion that fails (no
        // free folder name) leaves it single-file, with a warning, and
        // `check` reports it (AMD01-REQ-02).
        let id = parse_id(&row.id)?;
        let converted = super::admin_files::convert_locked(
            conn,
            paths,
            settings,
            history.as_ref(),
            actor,
            at,
            &id,
        );
        Ok(converted_or_warned(changed, converted))
    }
}

/// The restored document `changed` after its conversion: the conversion's
/// result, or, when it failed, `changed` with a warning.
fn converted_or_warned(changed: Changed, converted: Result<Changed, Error>) -> Changed {
    converted.unwrap_or_else(|error| {
        tracing::warn!(document = %changed.id, %error, "restored, but not converted to multi-file");
        Changed {
            warnings: vec![format!(
                "{} was restored as a single-file document, but not converted to multi-file: {error}. `joedocs check` lists it; rename it, then run `joedocs document convert --all`.",
                changed.id
            )],
            ..changed
        }
    })
}

/// The custom keys and body of the main file of `row` at revision
/// `before`, its legacy keys under their `x_` names, named as `list`
/// allows (JD-128 AMD02-D-02).
fn main_then(
    (tx, history): (&crate::db::Connection, &dyn crate::history::History),
    row: &crate::db::DocumentRow,
    before: &crate::db::RevisionRow,
    list: &crate::document::keys::KeyList,
) -> Result<(front_matter::Fields, String), Error> {
    let bytes = history.show(&before.commit_id, &before.path)?;
    let text = String::from_utf8(bytes).map_err(|_| integrity(row))?;
    let parsed = front_matter::parse(&text).map_err(|_| integrity(row))?;
    let stamp = super::legacy_keys::stamp_at(tx, history, row, before.revision)?;
    let rules = list.rules_for(&row.doc_type, None);
    let extra = super::legacy_keys::restored_main(&rules, &parsed.fields, &stamp)?;
    Ok((extra, parsed.body.to_owned()))
}

/// Where an archived document comes back (as `choose_path` picks it, never
/// a folder named like one of its returning files), and, for a multi-file
/// document, the files that come back with it.
fn place(
    tx: &crate::db::Connection,
    home: &std::path::Path,
    history: &dyn crate::history::History,
    row: &crate::db::DocumentRow,
    (before, list): (&crate::db::RevisionRow, &crate::document::keys::KeyList),
) -> Result<(String, super::folders::FilesThen), Error> {
    let files = if row.multifile {
        super::folders::files_then(tx, history, row, before, list)?
    } else {
        std::collections::BTreeMap::new()
    };
    let own = super::documents::top_level_stems(files.values().map(|(p, _)| p.as_str()));
    let layout = if row.multifile {
        super::documents::Layout::Folder(&own)
    } else {
        super::documents::Layout::Single
    };
    let path = choose_path(
        tx,
        home,
        &row.project,
        &row.doc_type,
        &row.title,
        &row.id,
        None,
        &layout,
    )?;
    Ok((path, files))
}
