//! Filesystem access behind a trait so config lookup (and the `PATH`
//! lookup of the `PlantUML` command, the themes directory and the skills
//! override directory) is unit-testable.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read as _};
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

    /// Reads `path` as UTF-8 when it holds at most `limit` bytes, reading
    /// no more than `limit + 1` of them.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::FileTooLarge`] when it holds more than `limit`
    /// bytes, or any I/O or encoding error from the underlying store.
    fn read_to_string_limited(&self, path: &Path, limit: usize) -> io::Result<String>;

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

    /// Lists the entries of the directory `path`, sorted by name, as
    /// [`read_dir`](Self::read_dir) does but without following a link: a
    /// symbolic link is listed as itself, neither a file nor a folder, of
    /// length 0, and its target is never looked up (JD-153 AMD03-REQ-03).
    /// By default, [`read_dir`](Self::read_dir), for a store without links.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from the underlying store.
    fn read_dir_no_follow(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        self.read_dir(path)
    }

    /// Returns `true` when `path` itself is a symbolic link (it is not
    /// followed). `false` by default.
    fn is_symlink(&self, path: &Path) -> bool {
        let _ = path;
        false
    }

    /// The permission bits of `path` (after following symlinks), such as
    /// `0o644`.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from the underlying store; by default, the
    /// store keeps no permissions.
    fn mode(&self, path: &Path) -> io::Result<u32> {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no permissions are kept",
        ))
    }

    /// `path` made absolute, with every symlink resolved. By default,
    /// `path` as given.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from the underlying store, such as a path that
    /// does not exist.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_path_buf())
    }
}

/// One entry of a directory, from [`FileSystem::read_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// The entry's name, with any bytes that are not UTF-8 replaced.
    pub name: String,
    /// Whether it is a regular file. From [`FileSystem::read_dir`], after
    /// following a symlink: a symlink that leads nowhere counts as a file,
    /// so reading it reports the fault. From
    /// [`FileSystem::read_dir_no_follow`], a symlink is never a file.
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

    fn read_to_string_limited(&self, path: &Path, limit: usize) -> io::Result<String> {
        read_limited(std::fs::File::open(path)?, limit)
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

    fn read_dir_no_follow(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            // Neither `file_type` nor `metadata` of a directory entry
            // follows a link.
            let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
            let len = if is_file {
                entry.metadata().map_or(0, |meta| meta.len())
            } else {
                0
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

    fn is_symlink(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    }

    fn mode(&self, path: &Path) -> io::Result<u32> {
        use std::os::unix::fs::PermissionsExt as _;
        Ok(std::fs::metadata(path)?.permissions().mode() & 0o7777)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }
}

/// Reads `reader` as UTF-8 when it holds at most `limit` bytes, taking no
/// more than `limit + 1` of them from it.
fn read_limited(reader: impl io::Read, limit: usize) -> io::Result<String> {
    let mut bytes = Vec::new();
    let most = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    reader.take(most).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(too_large(limit));
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn too_large(limit: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("larger than {limit} bytes"),
    )
}

/// In-memory filesystem for tests.
#[derive(Debug, Default, Clone)]
pub struct MemFs {
    files: BTreeMap<PathBuf, String>,
    executables: BTreeSet<PathBuf>,
    dirs: BTreeSet<PathBuf>,
    symlinks: BTreeSet<PathBuf>,
    modes: BTreeMap<PathBuf, u32>,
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

    /// Returns the filesystem with `path` marked as a symbolic link. Add
    /// the file or directory it leads to at the same path.
    #[must_use]
    pub fn with_symlink(mut self, path: impl Into<PathBuf>) -> Self {
        self.symlinks.insert(path.into());
        self
    }

    /// Returns the filesystem with `path`'s permission bits set to `mode`.
    /// Without one, a directory is `0o755` and a file `0o644`.
    #[must_use]
    pub fn with_mode(mut self, path: impl Into<PathBuf>, mode: u32) -> Self {
        self.modes.insert(path.into(), mode);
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

    fn read_to_string_limited(&self, path: &Path, limit: usize) -> io::Result<String> {
        let text = self.read_to_string(path)?;
        if text.len() > limit {
            return Err(too_large(limit));
        }
        Ok(text)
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

    fn is_symlink(&self, path: &Path) -> bool {
        self.symlinks.contains(path)
    }

    fn mode(&self, path: &Path) -> io::Result<u32> {
        if let Some(mode) = self.modes.get(path) {
            Ok(*mode)
        } else if self.dirs.contains(path) {
            Ok(0o755)
        } else if self.files.contains_key(path) {
            Ok(0o644)
        } else {
            Err(io::Error::new(io::ErrorKind::NotFound, "no such file"))
        }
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

    #[test]
    fn real_fs_lists_a_directory_without_following_symlinks() {
        // JD-154 R2-LOW-03, JD-153 AMD03-REQ-03: a link is listed as
        // itself, so its target is never looked up.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.css"), "12345").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("b.css"), dir.path().join("a.css")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("sub"), dir.path().join("d")).unwrap();
        let entries = RealFs.read_dir_no_follow(dir.path()).unwrap();
        let listed: Vec<_> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_file, e.len))
            .collect();
        assert_eq!(
            listed,
            [
                ("a.css", false, 0),
                ("b.css", true, 5),
                ("d", false, 0),
                ("sub", false, 0)
            ]
        );
        assert!(
            RealFs
                .read_dir_no_follow(&dir.path().join("missing"))
                .is_err()
        );
        // Elsewhere, a store with no links lists as `read_dir` does.
        let fs = MemFs::new().with_dir("/t").with("/t/b.css", "12345");
        assert_eq!(
            fs.read_dir_no_follow(Path::new("/t")).unwrap(),
            fs.read_dir(Path::new("/t")).unwrap()
        );
        assert!(MemFsWithoutDirs.read_dir_no_follow(dir.path()).is_err());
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
        fn read_to_string_limited(&self, _: &Path, _: usize) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    /// A reader that never ends, counting what is taken from it.
    struct Endless<'a>(&'a std::cell::Cell<usize>);

    impl io::Read for Endless<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            buf.fill(b' ');
            self.0.set(self.0.get() + buf.len());
            Ok(buf.len())
        }
    }

    #[test]
    fn a_limited_read_takes_at_most_one_byte_past_the_limit() {
        let taken = std::cell::Cell::new(0);
        let error = read_limited(Endless(&taken), 65_536).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(error.to_string(), "larger than 65536 bytes");
        assert_eq!(taken.get(), 65_537);
        assert_eq!(read_limited(&b"abc"[..], 3).unwrap(), "abc");
        let bad = read_limited(&[0xff_u8][..], 3).unwrap_err();
        assert_eq!(bad.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn real_fs_reads_a_file_only_to_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.css");
        std::fs::write(&path, vec![b' '; 70_000]).unwrap();
        let error = RealFs.read_to_string_limited(&path, 65_536).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        std::fs::write(&path, vec![b' '; 65_536]).unwrap();
        assert_eq!(
            RealFs.read_to_string_limited(&path, 65_536).unwrap().len(),
            65_536
        );
        let missing = RealFs.read_to_string_limited(&dir.path().join("none"), 1);
        assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn mem_fs_reads_a_file_only_to_the_limit() {
        let fs = MemFs::new().with("/a.css", "12345");
        assert_eq!(
            fs.read_to_string_limited(Path::new("/a.css"), 5).unwrap(),
            "12345"
        );
        let error = fs
            .read_to_string_limited(Path::new("/a.css"), 4)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn mem_fs_keeps_links_and_modes() {
        let fs = MemFs::new()
            .with_dir("/d")
            .with("/d/f", "x")
            .with("/d/l", "x")
            .with_symlink("/d/l")
            .with_mode("/d/w", 0o666)
            .with("/d/w", "x");
        assert!(fs.is_symlink(Path::new("/d/l")));
        assert!(!fs.is_symlink(Path::new("/d/f")));
        assert_eq!(fs.mode(Path::new("/d")).unwrap(), 0o755);
        assert_eq!(fs.mode(Path::new("/d/f")).unwrap(), 0o644);
        assert_eq!(fs.mode(Path::new("/d/w")).unwrap(), 0o666);
        assert!(fs.mode(Path::new("/nope")).is_err());
        assert_eq!(
            fs.canonicalize(Path::new("/d/f")).unwrap(),
            PathBuf::from("/d/f")
        );
    }

    #[test]
    fn real_fs_knows_links_modes_and_canonical_paths() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join("l");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(RealFs.is_symlink(&link));
        assert!(!RealFs.is_symlink(&file));
        assert!(!RealFs.is_symlink(&dir.path().join("missing")));
        assert_eq!(RealFs.mode(&file).unwrap(), 0o640);
        assert_eq!(
            RealFs.canonicalize(&link).unwrap(),
            std::fs::canonicalize(&file).unwrap()
        );
        assert!(RealFs.canonicalize(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn a_minimal_store_keeps_no_links_modes_or_canonical_forms() {
        let fs = MemFsWithoutDirs;
        assert!(!fs.is_symlink(Path::new("/x")));
        assert_eq!(
            fs.mode(Path::new("/x")).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(fs.canonicalize(Path::new("x")).unwrap(), PathBuf::from("x"));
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
