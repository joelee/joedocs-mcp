//! Filesystem access behind a trait so config lookup (and the `PATH`
//! lookup of the `PlantUML` command, and the themes directory) is
//! unit-testable.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// The filesystem operations config resolution needs.
pub trait FileSystem {
    /// Returns `true` when `path` exists and is a regular file.
    fn is_file(&self, path: &Path) -> bool;

    /// Returns `true` when `path` is a regular file (after following
    /// symlinks) that someone may execute. `false` by default.
    fn is_executable(&self, path: &Path) -> bool {
        let _ = path;
        false
    }

    /// Reads `path` as UTF-8.
    ///
    /// # Errors
    ///
    /// Returns any I/O or encoding error from the underlying store.
    fn read_to_string(&self, path: &Path) -> io::Result<String>;

    /// Returns `true` when `path` is a directory (after following
    /// symlinks). `false` by default.
    fn is_dir(&self, path: &Path) -> bool {
        let _ = path;
        false
    }

    /// Lists the entries of the directory `path`, sorted by name.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from the underlying store; by default, the
    /// store has no directories.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let _ = path;
        Err(io::Error::new(io::ErrorKind::NotFound, "no directories"))
    }
}

/// One entry of a directory, from [`FileSystem::read_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// The entry's name, with any bytes that are not UTF-8 replaced.
    pub name: String,
    /// Whether it is a regular file, after following a symlink. A symlink
    /// that leads nowhere counts as a file, so reading it reports the fault.
    pub is_file: bool,
    /// Its size in bytes, for a file (0 otherwise, or when unknown).
    pub len: u64,
}

/// The real filesystem.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

impl FileSystem for RealFs {
    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn is_executable(&self, path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let (is_file, len) = match std::fs::metadata(entry.path()) {
                Ok(meta) if meta.is_file() => (true, meta.len()),
                Ok(_) => (false, 0),
                Err(_) => (true, 0),
            };
            entries.push(DirEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_file,
                len,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }
}

/// In-memory filesystem for tests.
#[derive(Debug, Default, Clone)]
pub struct MemFs {
    files: BTreeMap<PathBuf, String>,
    executables: BTreeSet<PathBuf>,
    dirs: BTreeSet<PathBuf>,
}

impl MemFs {
    /// Creates an empty filesystem.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the filesystem with a file at `path`.
    #[must_use]
    pub fn with(mut self, path: impl Into<PathBuf>, contents: impl Into<String>) -> Self {
        self.files.insert(path.into(), contents.into());
        self
    }

    /// Returns the filesystem with a directory at `path`. Files added at
    /// paths inside it are its entries.
    #[must_use]
    pub fn with_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.dirs.insert(path.into());
        self
    }

    /// Returns the filesystem with an empty executable file at `path`.
    #[must_use]
    pub fn with_executable(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        self.files.insert(path.clone(), String::new());
        self.executables.insert(path);
        self
    }
}

impl FileSystem for MemFs {
    fn is_file(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }

    fn is_executable(&self, path: &Path) -> bool {
        self.executables.contains(path)
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file"))
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.dirs.contains(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        if !self.dirs.contains(path) {
            let kind = if self.files.contains_key(path) {
                io::ErrorKind::NotADirectory
            } else {
                io::ErrorKind::NotFound
            };
            return Err(io::Error::new(kind, "not a directory"));
        }
        let inside = |p: &&PathBuf| p.parent() == Some(path);
        let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned());
        let files = self
            .files
            .iter()
            .filter(|(p, _)| inside(p))
            .filter_map(|(p, text)| {
                Some(DirEntry {
                    name: name(p)?,
                    is_file: true,
                    len: u64::try_from(text.len()).unwrap_or(u64::MAX),
                })
            });
        let dirs = self.dirs.iter().filter(inside).filter_map(|p| {
            Some(DirEntry {
                name: name(p)?,
                is_file: false,
                len: 0,
            })
        });
        let mut entries: Vec<DirEntry> = files.chain(dirs).collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_fs_reports_files_it_holds() {
        let fs = MemFs::new().with("/a.toml", "x = 1");
        assert!(fs.is_file(Path::new("/a.toml")));
        assert!(!fs.is_file(Path::new("/b.toml")));
        assert_eq!(fs.read_to_string(Path::new("/a.toml")).unwrap(), "x = 1");
        assert_eq!(
            fs.read_to_string(Path::new("/b.toml")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn real_fs_reads_files_and_ignores_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.toml");
        std::fs::write(&path, "y = 2").unwrap();
        assert!(RealFs.is_file(&path));
        assert!(!RealFs.is_file(dir.path()));
        assert_eq!(RealFs.read_to_string(&path).unwrap(), "y = 2");
    }

    #[test]
    fn mem_fs_lists_a_directory() {
        let fs = MemFs::new()
            .with_dir("/t")
            .with_dir("/t/sub")
            .with("/t/b.css", "12345")
            .with("/t/a.css", "")
            .with("/t/sub/c.css", "x")
            .with("/u.css", "x");
        assert!(fs.is_dir(Path::new("/t")));
        assert!(!fs.is_dir(Path::new("/t/a.css")));
        let entries = fs.read_dir(Path::new("/t")).unwrap();
        let listed: Vec<_> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_file, e.len))
            .collect();
        assert_eq!(
            listed,
            [("a.css", true, 0), ("b.css", true, 5), ("sub", false, 0)]
        );
        assert_eq!(
            fs.read_dir(Path::new("/v")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            fs.read_dir(Path::new("/u.css")).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
    }

    #[test]
    fn real_fs_lists_a_directory_following_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.css"), "12345").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("b.css"), dir.path().join("a.css")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join("c.css")).unwrap();
        assert!(RealFs.is_dir(dir.path()));
        assert!(!RealFs.is_dir(&dir.path().join("b.css")));
        let entries = RealFs.read_dir(dir.path()).unwrap();
        let listed: Vec<_> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_file, e.len))
            .collect();
        assert_eq!(
            listed,
            [
                ("a.css", true, 5),
                ("b.css", true, 5),
                ("c.css", true, 0),
                ("sub", false, 0)
            ]
        );
        assert!(RealFs.read_dir(&dir.path().join("missing")).is_err());
        let defaults = MemFsWithoutDirs;
        assert!(!defaults.is_dir(dir.path()));
        assert!(defaults.read_dir(dir.path()).is_err());
    }

    /// A store with only the trait's required methods.
    struct MemFsWithoutDirs;

    impl FileSystem for MemFsWithoutDirs {
        fn is_file(&self, _: &Path) -> bool {
            false
        }
        fn read_to_string(&self, _: &Path) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    #[test]
    fn real_fs_knows_executable_files() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tool");
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        assert!(!RealFs.is_executable(&path));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(RealFs.is_executable(&path));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!RealFs.is_executable(dir.path()), "a directory is not");
        assert!(!RealFs.is_executable(&dir.path().join("missing")));
    }
}
