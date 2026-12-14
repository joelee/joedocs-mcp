//! Renaming a front matter key across a project (JD-124 REQ-08): every
//! live document and file of the project that has the old key gets the
//! new one, in one history commit. Each document changed gets a
//! `front_matter` revision, named by a [`KEY_RENAMED_TRAILER`]; for a
//! multi-file document, the commit's paths under its folder are its files.
//! Every file is read and checked before anything is written, so a
//! refusal changes nothing.

use std::fmt::Write as _;

use super::documents::{Action, integrity, read_verified};
use super::file_changes::{FileDraft, verify_all};
use super::files::read_verified_file;
use super::project_files::CLIENT;
use super::relink::{self, Plan, Written};
use super::{Actor, Error, Store, begin_write};
use crate::db::{self, RevisionFileRow, RevisionRow};
use crate::document::front_matter::{
    self, FILE_SERVER_OWNED, Fields, KEY_IDS, SERVER_OWNED, VALIDATED,
};
use crate::document::keys::{self, KeyList, ValueKind};
use crate::history::Commit;

/// The trailer naming each document a key rename changed, with its new
/// revision: `JoeDocs-Key-Renamed: JD-7 3`.
pub(super) const KEY_RENAMED_TRAILER: &str = "JoeDocs-Key-Renamed";

/// A document a key rename changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRenamedDocument {
    /// Its ID.
    pub document_id: String,
    /// Its new revision.
    pub revision: u64,
}

/// What [`Store::rename_front_matter_key`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRenamed {
    /// The documents changed, in document order.
    pub documents: Vec<KeyRenamedDocument>,
    /// The time of the commit.
    pub updated: String,
}

/// The commit subject, which is also each revision's summary.
fn subject(old: &str, new: &str, project: &str) -> String {
    format!("Rename front matter key {old} to {new} in project {project}")
}

/// `fields` with `old` renamed to `new` in its place, if it has `old`.
fn renamed(fields: &Fields, old: &str, new: &str) -> Option<Fields> {
    fields.contains_key(old).then(|| {
        fields
            .iter()
            .map(|(key, value)| {
                let key = if key == old { new } else { key.as_str() };
                (key.to_owned(), value.clone())
            })
            .collect()
    })
}

/// Refuses an empty name, or one the server writes or validates itself.
fn check_name(field: &'static str, name: &str) -> Result<(), Error> {
    if name.is_empty() {
        return Err(Error::invalid(field, "must not be empty"));
    }
    let reserved = SERVER_OWNED
        .iter()
        .chain(&VALIDATED)
        .chain(&FILE_SERVER_OWNED)
        .chain(&KEY_IDS)
        .any(|key| *key == name);
    if reserved {
        return Err(Error::invalid(
            field,
            format!(
                "\"{name}\" is a key JoeDocs writes or validates itself, so it cannot be renamed"
            ),
        ));
    }
    Ok(())
}

/// The renamed front matter of one file, after checking it: refused when
/// the file has both keys, or the new key is not allowed there. A single
/// value moving to a list key (`ids` or `list`) becomes a one-item list,
/// as the 0.6.9 review skill's `related_plan: JD-31` needs (JD-124
/// AMD01-REQ-03); it is then checked like any other value.
fn checked(
    list: &KeyList,
    (id, doc_type, file): (&str, &str, Option<&str>),
    before: &Fields,
    (old, new): (&str, &str),
) -> Result<Option<Fields>, Error> {
    let Some(mut after) = renamed(before, old, new) else {
        return Ok(None);
    };
    let rules = list.rules_for(doc_type, file);
    let to_list = rules
        .get(new)
        .is_some_and(|rule| matches!(rule.value, Some(ValueKind::Ids | ValueKind::List)));
    if to_list
        && let Some(value) = after.get_mut(new)
        && !value.is_array()
    {
        *value = serde_json::Value::Array(vec![value.take()]);
    }
    let place = match file {
        None => id.to_owned(),
        Some(path) => format!("file {path} of {id}"),
    };
    if before.contains_key(new) {
        return Err(Error::invalid(
            "new",
            format!("{place} has both \"{old}\" and \"{new}\"; remove one first"),
        ));
    }
    let problems = keys::check_change(
        &rules,
        &keys::place(doc_type, file),
        before,
        &after,
        false,
        file.is_none(),
    );
    if problems.is_empty() {
        Ok(Some(after))
    } else {
        let text: Vec<String> = problems.iter().map(ToString::to_string).collect();
        Err(Error::invalid(
            "new",
            format!("cannot rename in {place}: {}", text.join("; ")),
        ))
    }
}

impl Store {
    /// Renames the front matter key `old` to `new` in every live document
    /// and file of `project` that has it, in one commit by `actor`. The
    /// new key must be allowed (or custom) where each file uses the old
    /// one, whatever `documents.front_matter_keys` says.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] (field `old` or `new`) for an empty,
    /// equal or reserved name, an old key no live document has, a file
    /// with both keys, or a new key not allowed where the old one is
    /// used; [`Error::ProjectNotFound`]; [`Error::Integrity`] for a file
    /// changed by hand; and storage errors. A refusal changes nothing.
    pub fn rename_front_matter_key(
        &mut self,
        actor: &Actor,
        project: &str,
        old: &str,
        new: &str,
    ) -> Result<KeyRenamed, Error> {
        check_name("old", old)?;
        check_name("new", new)?;
        if old == new {
            return Err(Error::invalid("new", "is the same as the old key"));
        }
        let project_row = self
            .project(project)?
            .ok_or_else(|| Error::ProjectNotFound(project.to_owned()))?;
        // The rules are read under the write lock, so a key file committed
        // first decides the wrapping and the checks (JD-124 AMD02-REQ-02).
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let list = self.key_list(Some(project))?;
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
        let mut plans = Vec::new();
        for row in db::live_documents_in(&tx, project_row.id)? {
            let text = read_verified(&paths.home, &row)?;
            let parsed = front_matter::parse(&text).map_err(|_| integrity(&row))?;
            let main_before = front_matter::extras(&parsed.fields);
            let place = (row.id.as_str(), row.doc_type.as_str(), None);
            let main = checked(&list, place, &main_before, (old, new))?
                .map(|after| (after, parsed.body.to_owned()));
            if main.is_some() {
                super::legacy_keys::refuse_main(&row, &parsed.fields)?;
            }
            let mut files = Vec::new();
            if row.multifile {
                let live = db::live_files(&tx, &row.id)?;
                verify_all(&tx, &paths.home, &row, &live)?;
                for file in live {
                    let text = read_verified_file(&paths.home, &row, &file)?;
                    let mut draft = FileDraft::of(&text).ok_or_else(|| integrity(&row))?;
                    let place = (
                        row.id.as_str(),
                        row.doc_type.as_str(),
                        Some(file.path.as_str()),
                    );
                    if let Some(after) = checked(&list, place, &draft.extra, (old, new))? {
                        super::legacy_keys::refuse_file(&row, &file.path, &after)?;
                        draft.extra = after;
                        files.push((file, draft));
                    }
                }
            }
            if main.is_some() || !files.is_empty() {
                plans.push(Plan { row, main, files });
            }
        }
        if plans.is_empty() {
            return Err(Error::invalid(
                "old",
                format!("no live document in project {project} has \"{old}\""),
            ));
        }
        let (journal, written) = relink::write_for(
            &tx,
            &paths.home,
            settings,
            (actor, &now),
            plans,
            ("new", "renaming the key in"),
        )?;
        let subject = subject(old, new, project);
        let mut message = format!("{subject}\n\n{CLIENT}: {}\n", actor.client());
        for item in &written {
            let _ = writeln!(
                message,
                "{KEY_RENAMED_TRAILER}: {} {}",
                item.row.id, item.row.revision
            );
        }
        let commit_id = history.commit(&Commit {
            paths: written
                .iter()
                .flat_map(|w| w.vaults.iter().cloned())
                .collect(),
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        record(&tx, &written, &commit_id, actor, &subject)?;
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(KeyRenamed {
            documents: written
                .into_iter()
                .map(|w| KeyRenamedDocument {
                    document_id: w.row.id,
                    revision: w.row.revision,
                })
                .collect(),
            updated: now,
        })
    }
}

/// Records the `front_matter` revision of each changed document, in
/// commit `commit_id`.
pub(super) fn record(
    conn: &db::Connection,
    written: &[Written],
    commit_id: &str,
    actor: &Actor,
    subject: &str,
) -> Result<(), Error> {
    for item in written {
        let row = &item.row;
        db::insert_revision(
            conn,
            &RevisionRow {
                document_id: row.id.clone(),
                revision: row.revision,
                commit_id: commit_id.to_owned(),
                path: row.path.clone(),
                action: Action::FrontMatter.name().to_owned(),
                author: actor.name().to_owned(),
                client: actor.client().to_owned(),
                summary: subject.to_owned(),
                created_at: row.updated_at.clone(),
            },
        )?;
        for touch in &item.files {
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
