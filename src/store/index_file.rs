//! `INDEX.md`: until 0.5.7 a generated table of a project's live documents
//! in each project folder, and of a multi-file document's files in its
//! folder. Release 0.6.0 stopped maintaining them, as the web interface
//! replaced browsing the vault for them (JD-84 REQ-03): `serve` and
//! `reindex` replace each one left in a vault with [`RETIRED`], once, and
//! never create one. The paths stay reserved, so `check` does not report
//! them as unknown, and the history still ignores them.

use std::fs;
use std::path::Path;

use super::{Error, Store, lock};
use crate::db::{self, Connection, DocumentRow};

/// The file name, in each project folder.
pub(crate) const FILE_NAME: &str = "INDEX.md";

/// The rules in the history's `info/exclude` that keep every project's
/// `INDEX.md`, and every multi-file document folder's, out of `git status`
/// (they are never staged either way).
const EXCLUDE_RULES: [&str; 2] = ["/*/INDEX.md", "/*/*/*/INDEX.md"];

/// Adds the [`EXCLUDE_RULES`] to `<git_dir>/info/exclude` unless they are
/// there, keeping the file's other lines.
///
/// # Errors
///
/// Returns I/O errors.
pub(super) fn exclude_from_history(git_dir: &Path) -> Result<(), Error> {
    let dir = git_dir.join("info");
    let path = dir.join("exclude");
    let current = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(Error::io("read", &path)(error)),
    };
    let missing: Vec<&str> = EXCLUDE_RULES
        .into_iter()
        .filter(|rule| !current.lines().any(|line| line.trim() == *rule))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut text = current;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for rule in missing {
        text.push_str(rule);
        text.push('\n');
    }
    fs::create_dir_all(&dir).map_err(Error::io("create", &dir))?;
    fs::write(&path, text).map_err(Error::io("write", &path))
}

/// The vault path of a multi-file document's folder `INDEX.md`.
pub(super) fn folder_index_path(row: &DocumentRow) -> String {
    format!("{}/{FILE_NAME}", super::files::folder(row))
}

/// What an `INDEX.md` left in a vault becomes (JD-83 Q-10).
pub(crate) const RETIRED: &str = "# INDEX.md is no longer maintained\n\n\
JoeDocs stopped updating this file in 0.6.0. Find documents in the web \
interface (`/admin/documents`), or with `joedocs list` and `joedocs search`.\n\n\
You can delete this file: JoeDocs never creates it again.\n";

/// The reserved `INDEX.md` paths, vault-relative: each project folder's,
/// and each live multi-file document folder's.
///
/// # Errors
///
/// Returns database errors.
fn reserved_paths(conn: &Connection) -> Result<Vec<String>, Error> {
    let mut paths: Vec<String> = db::list_projects(conn)?
        .into_iter()
        .map(|project| format!("{}/{FILE_NAME}", project.name))
        .collect();
    for row in db::live_documents(conn)?.iter().filter(|row| row.multifile) {
        paths.push(folder_index_path(row));
    }
    Ok(paths)
}

/// Replaces each `INDEX.md` at a reserved path with [`RETIRED`], unless it
/// holds it already; a missing one is not created. The caller holds the
/// write lock. Failures are logged, not returned: nothing depends on the
/// files.
pub(super) fn retire_all(conn: &Connection, home: &Path) {
    let paths = match reserved_paths(conn) {
        Ok(paths) => paths,
        Err(error) => {
            tracing::warn!(%error, "could not list the {FILE_NAME} files to retire");
            return;
        }
    };
    for path in paths {
        let full = home.join(&path);
        if !full.is_file() || fs::read_to_string(&full).is_ok_and(|text| text == RETIRED) {
            continue;
        }
        if let Err(error) = write_retired(&full) {
            tracing::warn!(%error, "could not mark {path} as no longer maintained");
        }
    }
}

/// The temporary file the notice is written to in `dir`: a dot name, so
/// `check` and Obsidian skip it if a crash leaves it, with this process's
/// ID, as `backup` names its own (JD-84 amendment 01).
pub(super) fn temp_name(dir: &Path) -> std::path::PathBuf {
    dir.join(format!(".{FILE_NAME}.{}.tmp", std::process::id()))
}

/// Writes [`RETIRED`] to `path` through a temporary file renamed into
/// place. The temporary file is created new, so a file or link already at
/// its name is never opened or removed; on failure only the file made here
/// is removed.
fn write_retired(path: &Path) -> Result<(), Error> {
    use std::io::Write as _;
    let dir = path.parent().unwrap_or(path);
    let temp = temp_name(dir);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(Error::io("write", &temp))?;
    let written = file
        .write_all(RETIRED.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(Error::io("write", &temp))
        .and_then(|()| fs::rename(&temp, path).map_err(Error::io("write", path)));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

impl Store {
    /// Marks every `INDEX.md` left in the vault as no longer maintained
    /// (each existing one at a reserved path, once) under the write lock, as `serve` does when it
    /// starts. Failures are logged, not returned.
    pub fn retire_index_files(&self) {
        match lock(&self.paths) {
            Ok(_lock) => retire_all(&self.conn, &self.paths.home),
            Err(error) => {
                tracing::warn!(%error, "could not take the write lock to retire {FILE_NAME} files");
            }
        }
    }
}
