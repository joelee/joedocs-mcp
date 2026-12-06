//! Vault file changes that undo themselves unless the change completes.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::Error;

enum Undo {
    /// Put these bytes back.
    Restore(PathBuf, Vec<u8>),
    /// Delete the file (it did not exist before).
    Remove(PathBuf),
    /// Rename `.0` back to `.1`.
    Rename(PathBuf, PathBuf),
    /// Remove the directory if it is empty (the journal created it).
    RemoveDir(PathBuf),
}

/// Records each file change so it can be undone. Dropping a journal that
/// was not [`Journal::complete`]d undoes every change, newest first.
#[derive(Default)]
pub(super) struct Journal {
    undo: Vec<Undo>,
}

impl Journal {
    /// Writes `bytes` to `path` atomically (temporary file and rename),
    /// creating parent directories.
    pub(super) fn write(&mut self, path: &Path, bytes: &[u8]) -> Result<(), Error> {
        let previous = fs::read(path).ok();
        if let Some(parent) = path.parent() {
            self.create_dirs(parent)?;
        }
        write_atomic(path, bytes)?;
        self.undo.push(match previous {
            Some(bytes) => Undo::Restore(path.to_owned(), bytes),
            None => Undo::Remove(path.to_owned()),
        });
        Ok(())
    }

    /// Deletes `path`.
    pub(super) fn remove(&mut self, path: &Path) -> Result<(), Error> {
        let previous = fs::read(path).map_err(Error::io("read", path))?;
        fs::remove_file(path).map_err(Error::io("remove", path))?;
        self.undo.push(Undo::Restore(path.to_owned(), previous));
        Ok(())
    }

    /// Renames `from` (a file or a directory) to `to`, creating `to`'s
    /// parent directories.
    pub(super) fn rename(&mut self, from: &Path, to: &Path) -> Result<(), Error> {
        if let Some(parent) = to.parent() {
            self.create_dirs(parent)?;
        }
        fs::rename(from, to).map_err(Error::io("rename", from))?;
        self.undo.push(Undo::Rename(to.to_owned(), from.to_owned()));
        Ok(())
    }

    /// Creates `dir` and its missing parents, remembering each directory it
    /// created so an undo removes it again (when empty), deepest first.
    fn create_dirs(&mut self, dir: &Path) -> Result<(), Error> {
        let mut missing = Vec::new();
        let mut next = Some(dir);
        while let Some(path) = next {
            if path.as_os_str().is_empty() || path.exists() {
                break;
            }
            missing.push(path.to_owned());
            next = path.parent();
        }
        fs::create_dir_all(dir).map_err(Error::io("create", dir))?;
        // Outermost first, so the undo, which runs newest first, removes
        // the deepest directory first.
        for created in missing.into_iter().rev() {
            self.undo.push(Undo::RemoveDir(created));
        }
        Ok(())
    }

    /// This journal followed by `later`'s changes, undone newest first.
    pub(super) fn then(mut self, mut later: Self) -> Self {
        self.undo.append(&mut later.undo);
        self
    }

    /// Keeps every change.
    pub(super) fn complete(mut self) {
        self.undo.clear();
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        while let Some(undo) = self.undo.pop() {
            let result = match &undo {
                Undo::Restore(path, bytes) => {
                    if let Some(parent) = path.parent() {
                        drop(fs::create_dir_all(parent));
                    }
                    write_atomic(path, bytes)
                }
                Undo::Remove(path) => fs::remove_file(path).map_err(Error::io("remove", path)),
                Undo::Rename(from, to) => fs::rename(from, to).map_err(Error::io("rename", from)),
                // Left in place when something else has been put there.
                Undo::RemoveDir(path) => {
                    let _ = fs::remove_dir(path);
                    Ok(())
                }
            };
            if let Err(error) = result {
                tracing::error!(%error, "cannot undo a vault change");
            }
        }
    }
}

/// Writes `bytes` to `path` through a temporary file beside it, renamed
/// into place. The temporary file has a random name and is created new
/// (`O_CREAT|O_EXCL`), so an entry already there, a symlink included, is
/// never opened, followed or truncated; on failure only the file made here
/// is removed (JD-85, JD-84 D-A02). A new file gets the mode
/// `File::create` gives (`0o666` less the umask), as before.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let io = |source| Error::Io {
        action: "write",
        path: path.to_owned(),
        source,
    };
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|e| io(std::io::Error::other(e.to_string())))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = path.with_file_name(format!(".{name}.{}.joedocs-tmp", crate::auth::hex(&random)));
    write_via(path, bytes, &temp).map_err(io)
}

/// [`write_atomic`] through the temporary file `temp`.
fn write_via(path: &Path, bytes: &[u8], temp: &Path) -> std::io::Result<()> {
    // `create_new` fails on any existing entry without following it, and
    // then there is nothing of ours to remove.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            fs::rename(temp, path)
        });
    if written.is_err() {
        drop(fs::remove_file(temp));
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_an_incomplete_journal_undoes_everything() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("kept.md");
        let moved = dir.path().join("moved.md");
        let new = dir.path().join("sub/new.md");
        fs::write(&kept, "old").unwrap();
        fs::write(&moved, "m").unwrap();

        let mut journal = Journal::default();
        journal.write(&kept, b"new").unwrap();
        journal.write(&new, b"n").unwrap();
        journal
            .rename(&moved, &dir.path().join("renamed.md"))
            .unwrap();
        journal.remove(&kept).unwrap();
        assert!(!kept.exists());
        drop(journal);

        assert_eq!(fs::read_to_string(&kept).unwrap(), "old");
        assert_eq!(fs::read_to_string(&moved).unwrap(), "m");
        assert!(!new.exists());
        assert!(!dir.path().join("renamed.md").exists());
    }

    #[test]
    fn undo_removes_only_the_directories_the_journal_created() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("a");
        fs::create_dir(&existing).unwrap();
        fs::create_dir(dir.path().join("empty-before")).unwrap();
        let moved = dir.path().join("m.md");
        fs::write(&moved, "m").unwrap();

        let mut journal = Journal::default();
        journal.write(&existing.join("b/c/x.md"), b"x").unwrap();
        journal
            .rename(&moved, &dir.path().join("d/e/m.md"))
            .unwrap();
        journal
            .write(&dir.path().join("empty-before/y.md"), b"y")
            .unwrap();
        drop(journal);
        assert!(existing.is_dir(), "a existed before");
        assert!(!existing.join("b").exists(), "a/b was created");
        assert!(!dir.path().join("d").exists(), "d was created");
        assert!(dir.path().join("empty-before").is_dir());
        assert_eq!(fs::read_to_string(&moved).unwrap(), "m");

        let mut journal = Journal::default();
        journal.write(&existing.join("b/c/x.md"), b"x").unwrap();
        journal.complete();
        assert!(existing.join("b/c/x.md").is_file());
    }

    #[test]
    fn completed_journals_keep_changes_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        let mut journal = Journal::default();
        journal.write(&path, b"x").unwrap();
        journal.complete();
        assert_eq!(fs::read_to_string(&path).unwrap(), "x");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn entries_at_the_old_temporary_name_are_left_alone() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, "precious").unwrap();
        let doc = dir.path().join("a.md");
        let link = dir.path().join(".a.md.joedocs-tmp");
        symlink(&target, &link).unwrap();
        let other = dir.path().join("b.md");
        let planted = dir.path().join(".b.md.joedocs-tmp");
        fs::write(&planted, "planted").unwrap();

        let mut journal = Journal::default();
        journal.write(&doc, b"doc").unwrap();
        journal.write(&other, b"other").unwrap();
        journal.complete();

        assert_eq!(fs::read_to_string(&doc).unwrap(), "doc");
        assert!(!fs::symlink_metadata(&doc).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&other).unwrap(), "other");
        assert_eq!(fs::read_to_string(&target).unwrap(), "precious");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&planted).unwrap(), "planted");
    }

    #[test]
    fn a_failed_write_removes_only_its_own_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        // Renaming a file over a directory fails, after the temporary file
        // was written.
        let doc = dir.path().join("d.md");
        fs::create_dir(&doc).unwrap();
        let planted = dir.path().join(".d.md.joedocs-tmp");
        fs::write(&planted, "planted").unwrap();
        let err = write_atomic(&doc, b"x").unwrap_err();
        assert!(err.to_string().starts_with("cannot write "), "{err}");
        assert_eq!(fs::read_to_string(&planted).unwrap(), "planted");
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn an_existing_temporary_entry_is_never_opened() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, "precious").unwrap();
        let temp = dir.path().join(".a.md.fixed.tmp");
        symlink(&target, &temp).unwrap();
        let doc = dir.path().join("a.md");
        assert!(write_via(&doc, b"x", &temp).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "precious");
        assert!(fs::symlink_metadata(&temp).unwrap().is_symlink());
        assert!(!doc.exists());
    }

    #[test]
    fn new_files_get_the_mode_file_create_gives() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference");
        fs::File::create(&reference).unwrap();
        let doc = dir.path().join("a.md");
        write_atomic(&doc, b"x").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&doc), mode(&reference));
    }

    #[test]
    fn failures_are_reported_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::default();
        let missing = dir.path().join("missing.md");
        let err = journal.remove(&missing).unwrap_err();
        assert!(err.to_string().starts_with("cannot read "), "{err}");
        let err = journal
            .rename(&missing, &dir.path().join("b.md"))
            .unwrap_err();
        assert!(err.to_string().starts_with("cannot rename "), "{err}");

        let blocker = dir.path().join("file");
        fs::write(&blocker, "").unwrap();
        let err = journal.write(&blocker.join("a.md"), b"x").unwrap_err();
        assert!(err.to_string().starts_with("cannot create "), "{err}");
        let err = journal.write(dir.path(), b"x").unwrap_err();
        assert!(err.to_string().starts_with("cannot write "), "{err}");
    }
}
