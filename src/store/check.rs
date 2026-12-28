//! `joedocs check`: drift between the vault, the history and the index.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use super::project_files::is_project_file;
use super::reindex::{drifted, newer_history};
use super::{Error, Store, index_file};
use crate::db;

/// What [`Store::check`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// The index is behind the history or from an older build (`serve` or
    /// `reindex` fixes it).
    pub index_behind: bool,
    /// Live documents whose vault file is missing or differs from the
    /// history, as `(id, path)`.
    pub drifted: Vec<(String, String)>,
    /// Vault files that belong to no live document, vault-relative.
    pub unknown_files: Vec<String>,
    /// History commits a newer release wrote (a trailer or action this
    /// version does not know), as `<commit>: <why>`; `reindex` refuses
    /// them (JD-84 REQ-02).
    pub unknown_history: Vec<String>,
    /// Problems with projects' own files (`AGENTS.md`, `ABOUT.md`): missing,
    /// differing from the history, never committed, or a revision out of
    /// sequence, as `<path>: <why>` (JD-89).
    pub project_files: Vec<String>,
    /// Front matter that breaks the key list, per document and file, as
    /// `<ID>: <problem>` or `<ID> file <path>: <problem>` (JD-124
    /// REQ-07); empty when the check is off.
    pub key_problems: Vec<String>,
    /// Problems with the server key file (as with project files) and
    /// committed key files the key list leaves out, as `<path>: <why>`.
    pub key_files: Vec<String>,
    /// Live single-file documents, as `<ID> <path>`: since 0.7.0 every
    /// document is multi-file, and the upgrade converts the rest (JD-124
    /// REQ-12), so one left had its file changed by hand.
    pub single_file: Vec<String>,
    /// Live sub-files and titles a client can no longer give, as `<ID>
    /// file <path>` or `<ID> title <title>`: names starting with `~` are
    /// the server's own since 0.7.2 (JD-137 D-04), so rename them.
    pub reserved_names: Vec<String>,
    /// Vault directories and files the group or others may write, on Unix
    /// (JD-141 D-11), vault-relative (`.` for the vault itself): the
    /// server refuses to write over a change made by hand, so only its own
    /// account should write the vault.
    pub writable_by_others: Vec<String>,
    /// Notes, not problems: live sub-files whose text holds a
    /// `created_by_key` the server did not record, as `<ID> file <path>`.
    /// 0.7.3 let a client write one; the file's next change removes it
    /// (JD-153 AMD01-D-04).
    pub unrecorded_key_ids: Vec<String>,
}

impl CheckReport {
    /// How many problems were found.
    #[must_use]
    pub fn problems(&self) -> usize {
        usize::from(self.index_behind)
            + self.drifted.len()
            + self.unknown_files.len()
            + self.unknown_history.len()
            + self.project_files.len()
            + self.key_problems.len()
            + self.key_files.len()
            + self.single_file.len()
            + self.reserved_names.len()
            + self.writable_by_others.len()
    }
}

impl Store {
    /// Compares the vault with the history and the index. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns storage errors.
    pub fn check(&self) -> Result<CheckReport, Error> {
        let index_behind = self.needs_reindex()?;
        let drifted = drifted(&self.conn, &self.paths.home)?;
        let unknown_history = self
            .history
            .log()?
            .iter()
            .filter_map(|commit| newer_history(commit).map(|why| format!("{}: {why}", commit.id)))
            .collect();
        let mut known = HashSet::new();
        let mut unrecorded_key_ids = Vec::new();
        let mut single_file = Vec::new();
        let mut reserved_names = Vec::new();
        let reserved = |name: &str| name.starts_with(crate::document::RESERVED_MARK);
        for row in db::live_documents(&self.conn)? {
            if !row.multifile {
                single_file.push(format!("{} {}", row.id, row.path));
            }
            if reserved(&row.title) {
                reserved_names.push(format!("{} title {}", row.id, row.title));
            }
            if row.multifile {
                // Never unknown, like a project's INDEX.md: one left from
                // before 0.6.0 stays (JD-84 REQ-03).
                known.insert(index_file::folder_index_path(&row));
                for file in db::live_files(&self.conn, &row.id)? {
                    if file.path.split('/').any(reserved) {
                        reserved_names.push(format!("{} file {}", row.id, file.path));
                    }
                    let vault = super::files::vault_path(&row, &file.path);
                    if unrecorded_key_id(&self.paths.home.join(&vault), &file) {
                        unrecorded_key_ids.push(format!("{} file {}", row.id, file.path));
                    }
                    known.insert(vault);
                }
                for file in super::beside::all(&self.conn, &row)? {
                    known.insert(file.path(&row));
                }
            }
            known.insert(row.path);
        }
        let projects: HashSet<String> = db::list_projects(&self.conn)?
            .into_iter()
            .map(|project| project.name)
            .collect();
        let mut files = Vec::new();
        walk(&self.paths.home, "", &mut files)?;
        files.sort();
        Ok(CheckReport {
            index_behind,
            drifted,
            unknown_files: files
                .into_iter()
                .filter(|f| {
                    !known.contains(f)
                        && !is_index_file(f, &projects)
                        && !is_project_file(f, &projects)
                })
                .collect(),
            unknown_history,
            project_files: self.project_file_problems()?,
            key_problems: self.document_key_problems()?,
            key_files: self.key_file_problems()?,
            single_file,
            reserved_names,
            writable_by_others: writable_by_others(&self.paths.home)?,
            unrecorded_key_ids,
        })
    }
}

/// Whether the sub-file at `path` holds a `created_by_key` its row does not
/// record (JD-153 AMD01-D-04): any value but a string equal to the row's,
/// so a number, a boolean or a list is always noted (AMD03-REQ-01). A file
/// that cannot be read or parsed is left to the drift check.
fn unrecorded_key_id(path: &Path, file: &db::FileRow) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(parsed) = crate::document::front_matter::parse(&text) else {
        return false;
    };
    parsed.fields.get("created_by_key").is_some_and(|value| {
        value.as_str().is_none() || value.as_str() != file.created_by_key.as_deref()
    })
}

/// Whether `path` (vault-relative) is a registered project's `INDEX.md`, a
/// reserved path that is never reported as unknown.
fn is_index_file(path: &str, projects: &HashSet<String>) -> bool {
    path.split_once('/')
        .is_some_and(|(project, rest)| rest == index_file::FILE_NAME && projects.contains(project))
}

/// The paths under `home`, `home` itself included as `.`, whose mode lets
/// the group or others write them (`g+w` or `o+w`, JD-141 D-11),
/// vault-relative and sorted. Names starting with a dot are skipped, as
/// [`walk`] skips them, except a project's key file; a symbolic link's own
/// mode means nothing and is skipped.
#[cfg(unix)]
fn writable_by_others(home: &Path) -> Result<Vec<String>, Error> {
    let mut found = Vec::new();
    if open_mode(home)? {
        found.push(".".to_owned());
    }
    open_under(home, "", &mut found)?;
    found.sort();
    Ok(found)
}

/// Whether `path` (not followed if a link) lets the group or others write.
#[cfg(unix)]
fn open_mode(path: &Path) -> Result<bool, Error> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = fs::symlink_metadata(path).map_err(Error::io("read", path))?;
    Ok(!meta.file_type().is_symlink() && meta.permissions().mode() & 0o022 != 0)
}

#[cfg(unix)]
fn open_under(dir: &Path, prefix: &str, found: &mut Vec<String>) -> Result<(), Error> {
    for entry in fs::read_dir(dir).map_err(Error::io("read", dir))? {
        let entry = entry.map_err(Error::io("read", dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && name != crate::document::keys::FILE_NAME {
            continue;
        }
        let path = entry.path();
        let relative = format!("{prefix}{name}");
        if open_mode(&path)? {
            found.push(relative.clone());
        }
        if entry
            .file_type()
            .map_err(Error::io("read", &path))?
            .is_dir()
        {
            open_under(&path, &format!("{relative}/"), found)?;
        }
    }
    Ok(())
}

/// On other systems the modes mean something else: nothing is checked.
#[cfg(not(unix))]
fn writable_by_others(_home: &Path) -> Result<Vec<String>, Error> {
    Ok(Vec::new())
}

/// Collects the files under `dir`, skipping names that start with a dot.
pub(super) fn walk(dir: &Path, prefix: &str, files: &mut Vec<String>) -> Result<(), Error> {
    for entry in fs::read_dir(dir).map_err(Error::io("read", dir))? {
        let entry = entry.map_err(Error::io("read", dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{prefix}{name}");
        let kind = entry
            .file_type()
            .map_err(Error::io("read", &entry.path()))?;
        if kind.is_dir() {
            walk(&entry.path(), &format!("{path}/"), files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}
