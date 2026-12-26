//! Version history: the [`History`] trait (one commit per revision) and
//! [`GitCli`], its implementation over the `git` command line, using a git
//! directory kept outside the vault.
//!
//! See `docs/plan.md` section 6.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use jiff::Timestamp;

/// A history operation failed.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// `git` could not be started (for example, it is not installed).
    #[error("cannot run git: {0}")]
    Spawn(#[source] io::Error),
    /// A `git` command exited with an error.
    #[error("git {command} failed: {stderr}")]
    Failed {
        /// The git subcommand, e.g. `commit`.
        command: String,
        /// The first line of git's error output.
        stderr: String,
    },
    /// A requested revision or path does not exist in the history.
    #[error("{0} is not in the history")]
    Missing(String),
}

/// One commit: the changed vault paths and who made the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Paths relative to the vault, with `/` separators. Deleted files are
    /// listed too.
    pub paths: Vec<String>,
    /// Author name (an API key name).
    pub author: String,
    /// Commit time.
    pub at: Timestamp,
    /// Full commit message, including trailers.
    pub message: String,
}

/// How a commit changed one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The file was added.
    Added,
    /// The file was modified.
    Modified,
    /// The file was deleted.
    Deleted,
}

/// A commit read back from the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    /// Commit ID.
    pub id: String,
    /// Author name.
    pub author: String,
    /// Author time.
    pub at: Timestamp,
    /// First line of the message.
    pub subject: String,
    /// Message trailers (`Key: value`), in order.
    pub trailers: Vec<(String, String)>,
    /// Changed paths, relative to the vault. Renames are a deletion and an
    /// addition.
    pub changes: Vec<(Change, String)>,
}

impl Logged {
    /// The value of the first trailer named `key`.
    #[must_use]
    pub fn trailer(&self, key: &str) -> Option<&str> {
        self.trailers
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Version history of the vault.
pub trait History: Send {
    /// Whether the history store exists.
    fn exists(&self) -> bool;

    /// Creates an empty history store. Does nothing if it exists.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot be created.
    fn init(&self) -> Result<(), HistoryError>;

    /// The latest commit, or `None` before the first commit.
    ///
    /// # Errors
    ///
    /// Returns an error when the history cannot be read.
    fn head(&self) -> Result<Option<String>, HistoryError>;

    /// Records the current state of `commit.paths` as one commit and returns
    /// its ID. On failure nothing is recorded or left staged.
    ///
    /// # Errors
    ///
    /// Returns an error when staging or committing fails.
    fn commit(&self, commit: &Commit) -> Result<String, HistoryError>;

    /// Records several commits as one act and returns their IDs. Each, in
    /// order, holds the current state of its own `paths`, so no two may name
    /// the same path. On failure none is recorded and nothing is left staged.
    ///
    /// # Errors
    ///
    /// Returns an error when staging or committing any of them fails.
    fn commit_all(&self, commits: &[Commit]) -> Result<Vec<String>, HistoryError>;

    /// The contents of `path` as of commit `id`.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError::Missing`] when the commit or path does not
    /// exist.
    fn show(&self, id: &str, path: &str) -> Result<Vec<u8>, HistoryError>;

    /// Every commit, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the history cannot be read.
    fn log(&self) -> Result<Vec<Logged>, HistoryError>;

    /// The commits that changed any of `paths` (exact vault paths), oldest
    /// first, each with all of its changed paths. Empty when `paths` is.
    ///
    /// # Errors
    ///
    /// Returns an error when the history cannot be read.
    fn log_paths(&self, paths: &[String]) -> Result<Vec<Logged>, HistoryError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .log()?
            .into_iter()
            .filter(|commit| commit.changes.iter().any(|(_, path)| paths.contains(path)))
            .collect())
    }

    /// The unified diff hunks (from the first `@@` line on) between two
    /// files, each given as `(commit, path)`, with `context` lines around
    /// each change. Empty when they are the same.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError::Missing`] when either file does not exist.
    fn diff(
        &self,
        from: (&str, &str),
        to: (&str, &str),
        context: u32,
    ) -> Result<String, HistoryError>;
}

/// [`History`] over the `git` command line, with the git directory outside
/// the work tree (the vault).
///
/// Every command runs with the user's and system's git configuration
/// ignored, so hooks, signing and aliases cannot interfere, and with
/// literal pathspecs, so file names are never treated as patterns.
#[derive(Debug, Clone)]
pub struct GitCli {
    program: PathBuf,
    git_dir: PathBuf,
    work_tree: PathBuf,
}

/// Domain used for commit e-mail addresses (reserved, never routable).
const EMAIL_DOMAIN: &str = "joedocs.invalid";

impl GitCli {
    /// Uses `git` from `PATH` with the given git directory and work tree.
    #[must_use]
    pub fn new(git_dir: impl Into<PathBuf>, work_tree: impl Into<PathBuf>) -> Self {
        Self::with_program("git", git_dir, work_tree)
    }

    /// Uses a specific `git` executable.
    #[must_use]
    pub fn with_program(
        program: impl Into<PathBuf>,
        git_dir: impl Into<PathBuf>,
        work_tree: impl Into<PathBuf>,
    ) -> Self {
        Self {
            program: program.into(),
            git_dir: git_dir.into(),
            work_tree: work_tree.into(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.work_tree)
            .args(["-c", "core.quotepath=false", "-c", "commit.gpgsign=false"])
            // Paths are exact, even on case-insensitive file systems, where
            // `git init` would otherwise turn this on.
            .args(["-c", "core.ignorecase=false"])
            .args(args)
            .current_dir(&self.work_tree)
            .env("GIT_CONFIG_GLOBAL", null_device())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
        ] {
            cmd.env_remove(var);
        }
        cmd
    }

    fn run(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Output, HistoryError> {
        Self::output(self.command(args), stdin)
    }

    fn output(mut cmd: Command, stdin: Option<&[u8]>) -> Result<Output, HistoryError> {
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(HistoryError::Spawn)?;
        if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(input).map_err(HistoryError::Spawn)?;
        }
        child.wait_with_output().map_err(HistoryError::Spawn)
    }

    fn checked(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Output, HistoryError> {
        let output = self.run(args, stdin)?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(failure(args, &output))
        }
    }

    /// Runs a command that writes a commit, as `commit`'s author at its
    /// time, with `message` on its standard input.
    fn authored(
        &self,
        args: &[&str],
        commit: &Commit,
        message: &[u8],
    ) -> Result<Output, HistoryError> {
        let email = format!("{}@{EMAIL_DOMAIN}", commit.author);
        let date = format!("@{} +0000", commit.at.as_second());
        let mut cmd = self.command(args);
        cmd.env("GIT_AUTHOR_NAME", &commit.author)
            .env("GIT_AUTHOR_EMAIL", &email)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_NAME", &commit.author)
            .env("GIT_COMMITTER_EMAIL", &email)
            .env("GIT_COMMITTER_DATE", &date);
        let output = Self::output(cmd, Some(message))?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(failure(&["commit"], &output))
        }
    }

    /// Stages the current state of `commit`'s paths.
    fn stage(&self, commit: &Commit) -> Result<(), HistoryError> {
        // A path is staged if a file has exactly that name, folders
        // included, and unstaged otherwise. Asking the file system instead
        // would see a file that a case-only rename replaced ("Plan.md"
        // after renaming it to "plan.md", or "Roadmap/notes.md" after the
        // folder became "roadmap") on macOS, where names are
        // case-insensitive.
        let (present, gone): (Vec<&str>, Vec<&str>) = commit
            .paths
            .iter()
            .map(String::as_str)
            .partition(|path| exists_exactly(&self.work_tree, path));
        for part in in_parts(&gone) {
            let mut rm = vec!["rm", "--cached", "--quiet", "--ignore-unmatch", "--"];
            rm.extend(part);
            self.checked(&rm, None)?;
        }
        for part in in_parts(&present) {
            let mut add = vec!["add", "--"];
            add.extend(part);
            self.checked(&add, None)?;
        }
        Ok(())
    }

    /// Takes `commit`'s paths out of the index after a failure.
    fn unstage(&self, commit: &Commit) {
        let paths: Vec<&str> = commit.paths.iter().map(String::as_str).collect();
        for part in in_parts(&paths) {
            let mut reset = vec!["reset", "--quiet", "--"];
            reset.extend(part);
            if let Err(reset_error) = self.checked(&reset, None) {
                tracing::warn!(%reset_error, "cannot unstage after a failed commit");
            }
        }
    }

    fn stage_and_commit(&self, commit: &Commit) -> Result<(), HistoryError> {
        self.stage(commit)?;
        let args = ["commit", "--quiet", "--no-verify", "--file", "-"];
        self.authored(&args, commit, commit.message.as_bytes())?;
        Ok(())
    }

    /// Makes `commits` on top of each other without moving the branch, as
    /// `git commit` would make them, then moves it to the last of them.
    fn stage_and_commit_all(&self, commits: &[Commit]) -> Result<Vec<String>, HistoryError> {
        let refused = |reason: &str| HistoryError::Failed {
            command: "commit".to_owned(),
            stderr: reason.to_owned(),
        };
        let head = self.head()?;
        let mut ids: Vec<String> = Vec::new();
        for commit in commits {
            self.stage(commit)?;
            let parent = ids.last().or(head.as_ref());
            // `git commit` refuses a commit that changes nothing or says
            // nothing, and tidies its message; `git commit-tree` does not.
            let mut diff = vec!["diff", "--cached", "--quiet"];
            diff.extend(parent.map(String::as_str));
            let changed = self.run(&diff, None)?;
            match changed.status.code() {
                Some(0) => return Err(refused("nothing to commit")),
                Some(1) => {}
                _ => return Err(failure(&diff, &changed)),
            }
            let message = self.checked(&["stripspace"], Some(commit.message.as_bytes()))?;
            if message.stdout.is_empty() {
                return Err(refused("empty commit message"));
            }
            let tree = stdout_line(&self.checked(&["write-tree"], None)?);
            let mut args = vec!["commit-tree", &tree, "-F", "-"];
            if let Some(parent) = parent {
                args.extend(["-p", parent]);
            }
            let made = self.authored(&args, commit, &message.stdout)?;
            ids.push(stdout_line(&made));
        }
        if let Some(last) = ids.last() {
            // Only from where it was, which for an empty history is nowhere.
            let from = head.as_deref().unwrap_or_default();
            self.checked(&["update-ref", "HEAD", last, from], None)?;
        }
        Ok(ids)
    }
}

/// Whether a directory entry has exactly the name of `path`, compared
/// case-sensitively whatever the file system does.
/// Whether `path` (relative to `root`, `/`-separated) exists with exactly
/// this spelling at every level: each name must be in its parent folder's
/// listing. `root` itself is not compared. A folder that is a symlink is
/// listed through, as before, so `git add` refuses the path loudly rather
/// than the file silently leaving the history.
fn exists_exactly(root: &Path, path: &str) -> bool {
    let mut dir = root.to_path_buf();
    for name in path.split('/') {
        let listed = !name.is_empty()
            && std::fs::read_dir(&dir).is_ok_and(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| entry.file_name() == name)
            });
        if !listed {
            return false;
        }
        dir.push(name);
    }
    true
}

fn null_device() -> &'static Path {
    Path::new("/dev/null")
}

fn failure(args: &[&str], output: &Output) -> HistoryError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = stderr
        .lines()
        .chain(stdout.lines())
        .find(|line| !line.trim().is_empty())
        .unwrap_or("no output")
        .trim()
        .to_owned();
    HistoryError::Failed {
        command: args.first().copied().unwrap_or_default().to_owned(),
        stderr: message,
    }
}

fn stdout_line(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

impl History for GitCli {
    fn exists(&self) -> bool {
        self.git_dir.join("HEAD").is_file()
    }

    fn init(&self) -> Result<(), HistoryError> {
        if self.exists() {
            return Ok(());
        }
        let output = Command::new(&self.program)
            .arg("--git-dir")
            .arg(&self.git_dir)
            .args(["init", "--quiet", "--initial-branch", "main"])
            .env("GIT_CONFIG_GLOBAL", null_device())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("LC_ALL", "C")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdin(Stdio::null())
            .output()
            .map_err(HistoryError::Spawn)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(failure(&["init"], &output))
        }
    }

    fn head(&self) -> Result<Option<String>, HistoryError> {
        let output = self.run(&["rev-parse", "--quiet", "--verify", "HEAD^{commit}"], None)?;
        if output.status.success() {
            Ok(Some(stdout_line(&output)))
        } else if output.status.code() == Some(1) && self.exists() {
            Ok(None)
        } else {
            Err(failure(&["rev-parse"], &output))
        }
    }

    fn commit(&self, commit: &Commit) -> Result<String, HistoryError> {
        if let Err(error) = self.stage_and_commit(commit) {
            self.unstage(commit);
            return Err(error);
        }
        let output = self.checked(&["rev-parse", "--verify", "HEAD^{commit}"], None)?;
        Ok(stdout_line(&output))
    }

    fn commit_all(&self, commits: &[Commit]) -> Result<Vec<String>, HistoryError> {
        let made = self.stage_and_commit_all(commits);
        if made.is_err() {
            for commit in commits {
                self.unstage(commit);
            }
        }
        made
    }

    fn show(&self, id: &str, path: &str) -> Result<Vec<u8>, HistoryError> {
        let object = format!("{id}:{path}");
        let exists = self.run(&["cat-file", "-e", &object], None)?;
        if !exists.status.success() {
            return Err(HistoryError::Missing(object));
        }
        Ok(self.checked(&["cat-file", "blob", &object], None)?.stdout)
    }

    fn log(&self) -> Result<Vec<Logged>, HistoryError> {
        if self.head()?.is_none() {
            return Ok(Vec::new());
        }
        let output = self.checked(
            &[
                "log",
                "--reverse",
                "--no-renames",
                "--name-status",
                "-z",
                LOG_FORMAT,
            ],
            None,
        )?;
        parse_log(&String::from_utf8_lossy(&output.stdout))
    }

    fn log_paths(&self, paths: &[String]) -> Result<Vec<Logged>, HistoryError> {
        if paths.is_empty() || self.head()?.is_none() {
            return Ok(Vec::new());
        }
        // `--full-diff` lists every path a matching commit changed, not
        // only the matching ones; the pathspecs are literal (see `command`).
        let mut args = vec![
            "log",
            "--reverse",
            "--no-renames",
            "--name-status",
            "--full-diff",
            "-z",
            LOG_FORMAT,
            "--",
        ];
        args.extend(paths.iter().map(String::as_str));
        let output = self.checked(&args, None)?;
        parse_log(&String::from_utf8_lossy(&output.stdout))
    }

    fn diff(
        &self,
        from: (&str, &str),
        to: (&str, &str),
        context: u32,
    ) -> Result<String, HistoryError> {
        let objects = [from, to].map(|(id, path)| format!("{id}:{path}"));
        for object in &objects {
            if !self
                .run(&["cat-file", "-e", object], None)?
                .status
                .success()
            {
                return Err(HistoryError::Missing(object.clone()));
            }
        }
        let unified = format!("--unified={context}");
        let output = self.checked(
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                &unified,
                &objects[0],
                &objects[1],
            ],
            None,
        )?;
        let text = String::from_utf8_lossy(&output.stdout);
        let Some(start) = text.find("\n@@") else {
            return Ok(String::new());
        };
        // Drop git's "function context" after each hunk header: for
        // Markdown it is just the nearest line starting with a letter.
        let mut hunks = String::new();
        for line in text[start + 1..].split_inclusive('\n') {
            match line
                .strip_prefix("@@ ")
                .and_then(|rest| rest.split_once(" @@"))
            {
                Some((ranges, _)) => {
                    hunks.push_str("@@ ");
                    hunks.push_str(ranges);
                    hunks.push_str(" @@\n");
                }
                None => hunks.push_str(line),
            }
        }
        Ok(hunks)
    }
}

/// `git log` format: a record separator, then NUL-separated fields. With
/// `-z`, the changed paths follow as NUL-separated status and path pairs.
const LOG_FORMAT: &str =
    "--format=%x1e%H%x00%an%x00%at%x00%s%x00%(trailers:only,unfold,separator=%x1f)%x00";

fn parse_log(text: &str) -> Result<Vec<Logged>, HistoryError> {
    let malformed = |what: &str| HistoryError::Failed {
        command: "log".to_owned(),
        stderr: format!("unexpected output: {what}"),
    };
    let mut commits = Vec::new();
    for record in text.split('\x1e').skip(1) {
        let mut fields = record.split('\0');
        let mut next = || fields.next().ok_or_else(|| malformed("a short record"));
        let id = next()?.to_owned();
        let author = next()?.to_owned();
        let at = next()?
            .parse::<i64>()
            .ok()
            .and_then(|secs| Timestamp::from_second(secs).ok())
            .ok_or_else(|| malformed("a bad author time"))?;
        let subject = next()?.to_owned();
        let trailers = next()?
            .split('\x1f')
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
            .collect();
        let mut changes = Vec::new();
        let mut rest = fields.filter(|field| !field.trim().is_empty());
        while let Some(status) = rest.next() {
            let change = match status.trim() {
                "A" => Change::Added,
                "M" | "T" => Change::Modified,
                "D" => Change::Deleted,
                other => return Err(malformed(&format!("change status {other}"))),
            };
            let path = rest
                .next()
                .ok_or_else(|| malformed("a status without a path"))?;
            changes.push((change, path.to_owned()));
        }
        commits.push(Logged {
            id,
            author,
            at,
            subject,
            trailers,
            changes,
        });
    }
    Ok(commits)
}

/// The most bytes of paths given to one `git` command: well within every
/// supported system's argument limit (macOS allows 1 MiB in all), so a
/// commit of many paths (the 0.7.0 conversion's) is staged in parts.
const PATH_BYTES_PER_COMMAND: usize = 128 * 1024;

/// `paths` in runs that each fit [`PATH_BYTES_PER_COMMAND`] (a longer
/// path is a run of its own).
fn in_parts<'a>(paths: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut parts: Vec<Vec<&'a str>> = Vec::new();
    let mut bytes = 0;
    for path in paths {
        let size = path.len() + 1;
        match parts.last_mut() {
            Some(part) if bytes + size <= PATH_BYTES_PER_COMMAND => {
                part.push(path);
                bytes += size;
            }
            _ => {
                parts.push(vec![path]);
                bytes = size;
            }
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct Repo {
        _dir: tempfile::TempDir,
        home: PathBuf,
        git: GitCli,
    }

    fn repo() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::create_dir(dir.path().join("state")).unwrap();
        let git = GitCli::new(dir.path().join("state/history.git"), &home);
        git.init().unwrap();
        Repo {
            _dir: dir,
            home,
            git,
        }
    }

    fn commit(paths: &[&str], message: &str) -> Commit {
        Commit {
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            author: "laptop".into(),
            at: Timestamp::from_second(1_793_000_000).unwrap(),
            message: message.into(),
        }
    }

    fn git_out(repo: &Repo, args: &[&str]) -> String {
        let output = repo.git.checked(args, None).unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    /// One commit of more paths than fit on one command line (JD-124
    /// STEP-09: the 0.7.0 conversion commits every document at once):
    /// they are staged in parts.
    #[test]
    fn a_commit_of_more_paths_than_fit_on_a_command_line_is_one_commit() {
        let repo = repo();
        fs::create_dir_all(repo.home.join("p/plans")).unwrap();
        let stem = "x".repeat(220);
        let paths: Vec<String> = (0..10_000)
            .map(|i| format!("p/plans/{stem} {i:05}.md"))
            .collect();
        assert!(paths.iter().map(String::len).sum::<usize>() > 2 * 1024 * 1024);
        for path in &paths {
            fs::write(repo.home.join(path), "x").unwrap();
        }
        let all = |message: &str| Commit {
            paths: paths.clone(),
            author: "admin".into(),
            at: jiff::Timestamp::from_second(1_793_000_000).unwrap(),
            message: message.into(),
        };
        repo.git.commit(&all("Add them all\n")).unwrap();
        let added = repo.git.log().unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].changes.len(), 10_000);
        for path in &paths {
            fs::remove_file(repo.home.join(path)).unwrap();
        }
        repo.git.commit(&all("Remove them all\n")).unwrap();
        let removed = repo.git.log().unwrap();
        assert_eq!(removed.len(), 2);
        assert!(
            removed[1]
                .changes
                .iter()
                .all(|(change, _)| *change == Change::Deleted)
        );
    }

    #[test]
    fn init_is_idempotent_and_keeps_the_vault_clean() {
        let repo = repo();
        assert!(repo.git.exists());
        repo.git.init().unwrap();
        assert_eq!(fs::read_dir(&repo.home).unwrap().count(), 0);
        assert_eq!(repo.git.head().unwrap(), None);
    }

    #[test]
    fn commits_record_author_time_message_and_content() {
        let repo = repo();
        fs::create_dir_all(repo.home.join("p/plans")).unwrap();
        fs::write(repo.home.join("p/plans/A [b].md"), "one").unwrap();
        let message = "Create JD-1: A\n\nJoeDocs-Document: JD-1\nJoeDocs-Revision: 1\n";
        let id = repo
            .git
            .commit(&commit(&["p/plans/A [b].md"], message))
            .unwrap();
        assert_eq!(repo.git.head().unwrap().as_deref(), Some(id.as_str()));
        assert_eq!(repo.git.show(&id, "p/plans/A [b].md").unwrap(), b"one");

        let log = git_out(
            &repo,
            &[
                "log",
                "--format=%an <%ae> %aI|%cn|%(trailers:key=JoeDocs-Revision,valueonly)",
            ],
        );
        assert_eq!(
            log.trim(),
            "laptop <laptop@joedocs.invalid> 2026-10-26T07:33:20Z|laptop|1"
        );
    }

    /// The trait's default `log_paths`, over a real history.
    struct Whole<'a>(&'a GitCli);
    impl History for Whole<'_> {
        fn exists(&self) -> bool {
            self.0.exists()
        }
        fn init(&self) -> Result<(), HistoryError> {
            self.0.init()
        }
        fn head(&self) -> Result<Option<String>, HistoryError> {
            self.0.head()
        }
        fn commit(&self, commit: &Commit) -> Result<String, HistoryError> {
            self.0.commit(commit)
        }
        fn commit_all(&self, commits: &[Commit]) -> Result<Vec<String>, HistoryError> {
            self.0.commit_all(commits)
        }
        fn show(&self, id: &str, path: &str) -> Result<Vec<u8>, HistoryError> {
            self.0.show(id, path)
        }
        fn log(&self) -> Result<Vec<Logged>, HistoryError> {
            self.0.log()
        }
        fn diff(
            &self,
            from: (&str, &str),
            to: (&str, &str),
            context: u32,
        ) -> Result<String, HistoryError> {
            self.0.diff(from, to, context)
        }
    }

    #[test]
    fn a_path_limited_log_lists_whole_matching_commits() {
        let repo = repo();
        for (paths, message) in [
            (&["a.md"][..], "one"),
            (&["b.md"][..], "two"),
            (&["a.md", "c.md"][..], "three"),
        ] {
            for path in paths {
                fs::write(repo.home.join(path), message).unwrap();
            }
            repo.git.commit(&commit(paths, message)).unwrap();
        }
        let log = repo.git.log_paths(&["a.md".to_owned()]).unwrap();
        let subjects: Vec<&str> = log.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["one", "three"]);
        assert_eq!(
            log[1].changes,
            [
                (Change::Modified, "a.md".to_owned()),
                (Change::Added, "c.md".to_owned())
            ]
        );
        // The default implementation, over the whole log, agrees.
        assert_eq!(
            Whole(&repo.git).log_paths(&["a.md".to_owned()]).unwrap(),
            log
        );
        assert_eq!(repo.git.log_paths(&[]).unwrap(), Vec::<Logged>::new());
        // Literal: a pattern matches nothing.
        assert_eq!(
            repo.git.log_paths(&["*.md".to_owned()]).unwrap(),
            Vec::<Logged>::new()
        );
    }

    #[test]
    fn only_exact_names_count_as_present() {
        let repo = repo();
        fs::write(repo.home.join("plan.md"), "x").unwrap();
        assert!(exists_exactly(&repo.home, "plan.md"));
        // True on a case-insensitive file system, for which this matters.
        assert!(!exists_exactly(&repo.home, "Plan.md"));
        assert!(!exists_exactly(&repo.home, "missing/plan.md"));
        assert!(!exists_exactly(&repo.home, ""));
        // Every folder counts too: after `dir` became `Dir`, a
        // case-insensitive file system still finds `dir/plan.md`.
        fs::create_dir(repo.home.join("Dir")).unwrap();
        fs::write(repo.home.join("Dir/plan.md"), "x").unwrap();
        assert!(exists_exactly(&repo.home, "Dir/plan.md"));
        assert!(!exists_exactly(&repo.home, "dir/plan.md"));
        // A folder that is a symlink is listed through (`git add` then
        // refuses the path, so the commit fails instead of dropping it).
        std::os::unix::fs::symlink("Dir", repo.home.join("link")).unwrap();
        assert!(exists_exactly(&repo.home, "link/plan.md"));
        // The work tree's own spelling is not compared.
        if repo.home.join("DIR").exists() {
            let name = repo
                .home
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_uppercase();
            let other = repo.home.with_file_name(name);
            assert!(exists_exactly(&other, "Dir/plan.md"));
        }
    }

    #[test]
    fn case_only_renames_are_committed_exactly() {
        let repo = repo();
        fs::write(repo.home.join("Plan.md"), "one").unwrap();
        repo.git.commit(&commit(&["Plan.md"], "add")).unwrap();
        fs::rename(repo.home.join("Plan.md"), repo.home.join("plan.md")).unwrap();
        fs::write(repo.home.join("plan.md"), "two").unwrap();
        repo.git
            .commit(&commit(&["Plan.md", "plan.md"], "rename"))
            .unwrap();
        fs::write(repo.home.join("plan.md"), "three").unwrap();
        let third = repo.git.commit(&commit(&["plan.md"], "edit")).unwrap();
        assert_eq!(git_out(&repo, &["ls-files"]), "plan.md\n");
        assert_eq!(repo.git.show(&third, "plan.md").unwrap(), b"three");
    }

    #[test]
    fn deletions_and_renames_are_committed() {
        let repo = repo();
        fs::write(repo.home.join("a.md"), "x").unwrap();
        let first = repo.git.commit(&commit(&["a.md"], "add")).unwrap();
        fs::rename(repo.home.join("a.md"), repo.home.join("b.md")).unwrap();
        let second = repo
            .git
            .commit(&commit(&["a.md", "b.md"], "rename"))
            .unwrap();
        assert_ne!(first, second);
        assert!(matches!(
            repo.git.show(&second, "a.md"),
            Err(HistoryError::Missing(_))
        ));
        assert_eq!(repo.git.show(&second, "b.md").unwrap(), b"x");
        assert_eq!(repo.git.show(&first, "a.md").unwrap(), b"x");
        assert_eq!(git_out(&repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_failed_commit_leaves_nothing_staged() {
        let repo = repo();
        fs::write(repo.home.join("a.md"), "x").unwrap();
        let err = repo.git.commit(&commit(&["a.md"], "")).unwrap_err();
        assert!(
            matches!(&err, HistoryError::Failed { command, .. } if command == "commit"),
            "{err}"
        );
        assert_eq!(git_out(&repo, &["status", "--porcelain"]), "?? a.md\n");
        assert_eq!(repo.git.head().unwrap(), None);
    }

    /// A file moved and another edited, as the two commits of one act
    /// (JD-164 AMD02-01). The second is another author's, later, and its
    /// message is untidy, as git tidies one.
    fn move_and_edit(repo: &Repo) -> [Commit; 2] {
        fs::rename(repo.home.join("a.md"), repo.home.join("b.md")).unwrap();
        fs::write(repo.home.join("c.md"), "two").unwrap();
        let moved = commit(&["a.md", "b.md"], "Move\n\nJoeDocs-Document: JD-1\n");
        let mut edited = commit(&["c.md"], "\nEdit  \n\n\nJoeDocs-Document: JD-2\n\n\n");
        edited.author = "desktop".into();
        edited.at = Timestamp::from_second(1_793_000_060).unwrap();
        [moved, edited]
    }

    /// A repository with `a.md` and `c.md` committed.
    fn repo_with_two_files() -> Repo {
        let repo = repo();
        fs::write(repo.home.join("a.md"), "one").unwrap();
        fs::write(repo.home.join("c.md"), "one").unwrap();
        repo.git.commit(&commit(&["a.md", "c.md"], "add")).unwrap();
        repo
    }

    #[test]
    fn several_commits_are_the_ones_made_one_by_one() {
        let (together, apart) = (repo_with_two_files(), repo_with_two_files());
        let ids = together.git.commit_all(&move_and_edit(&together)).unwrap();
        let one_by_one: Vec<String> = move_and_edit(&apart)
            .iter()
            .map(|commit| apart.git.commit(commit).unwrap())
            .collect();
        // The same ID is the same tree, parent, author, times and message.
        assert_eq!(ids, one_by_one);
        assert_eq!(together.git.head().unwrap(), ids.last().cloned());
        let log = together.git.log().unwrap();
        assert_eq!(log, apart.git.log().unwrap());
        let changes =
            |n: usize| -> Vec<&str> { log[n].changes.iter().map(|(_, path)| &**path).collect() };
        assert_eq!(
            (changes(1), changes(2)),
            (vec!["a.md", "b.md"], vec!["c.md"])
        );
        assert_eq!(git_out(&together, &["status", "--porcelain"]), "");
        assert_eq!(together.git.commit_all(&[]).unwrap(), Vec::<String>::new());
        assert_eq!(together.git.log().unwrap().len(), 3);

        // The first commits of a history, too.
        let (together, apart) = (repo(), repo());
        let first = |repo: &Repo| {
            fs::write(repo.home.join("a.md"), "one").unwrap();
            fs::write(repo.home.join("b.md"), "one").unwrap();
            [commit(&["a.md"], "one"), commit(&["b.md"], "two")]
        };
        let ids = together.git.commit_all(&first(&together)).unwrap();
        let one_by_one = first(&apart).map(|commit| apart.git.commit(&commit).unwrap());
        assert_eq!(ids, one_by_one);
    }

    #[test]
    fn when_one_of_several_commits_fails_none_is_recorded() {
        for (failing, spoil) in [
            (0, "message"),
            (1, "message"),
            (0, "change"),
            (1, "change"),
            (1, "history"),
        ] {
            let repo = repo_with_two_files();
            let head = repo.git.head().unwrap();
            let mut commits = move_and_edit(&repo);
            let before = git_out(&repo, &["status", "--porcelain"]);
            let mut git = repo.git.clone();
            match spoil {
                "message" => commits[failing].message = "\n \n".into(),
                "change" => commits[failing].paths = vec!["nope.md".into()],
                _ => {
                    // Both are made, and then the history cannot move.
                    let script = repo.git.git_dir.with_file_name("git");
                    let text = "#!/bin/sh\ncase \" $* \" in *\" update-ref \"*) \
                                echo locked >&2; exit 1;; esac\nexec git \"$@\"\n";
                    fs::write(&script, text).unwrap();
                    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
                    fs::set_permissions(&script, mode).unwrap();
                    git.program = script;
                }
            }
            let error = git.commit_all(&commits).unwrap_err();
            assert!(
                matches!(&error, HistoryError::Failed { .. }),
                "{failing} {spoil}: {error}"
            );
            assert_eq!(repo.git.head().unwrap(), head, "{failing} {spoil}");
            let after = git_out(&repo, &["status", "--porcelain"]);
            assert_eq!(after, before, "{failing} {spoil}");
            // The next commit holds its own paths only.
            repo.git.commit(&commit(&["c.md"], "next")).unwrap();
            let log = repo.git.log().unwrap();
            assert_eq!(log.len(), 2, "{failing} {spoil}");
            assert_eq!(log[1].changes, [(Change::Modified, "c.md".to_owned())]);
        }

        // On an empty history nothing is recorded either.
        let repo = repo();
        fs::write(repo.home.join("a.md"), "one").unwrap();
        let commits = [commit(&["a.md"], "one"), commit(&["nope.md"], "two")];
        repo.git.commit_all(&commits).unwrap_err();
        assert_eq!(repo.git.head().unwrap(), None);
        assert_eq!(git_out(&repo, &["status", "--porcelain"]), "?? a.md\n");
    }

    #[test]
    fn committing_a_path_that_never_existed_fails() {
        let repo = repo();
        let err = repo.git.commit(&commit(&["nope.md"], "x")).unwrap_err();
        assert!(err.to_string().starts_with("git commit failed: "), "{err}");
        assert_eq!(repo.git.head().unwrap(), None);
    }

    #[test]
    fn missing_git_or_repository_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let git = GitCli::with_program("/nonexistent/git", dir.path().join("h.git"), dir.path());
        assert!(matches!(git.init(), Err(HistoryError::Spawn(_))));
        assert!(
            git.head()
                .unwrap_err()
                .to_string()
                .starts_with("cannot run git")
        );

        let git = GitCli::new(dir.path().join("missing.git"), dir.path());
        assert!(!git.exists());
        assert!(matches!(git.head(), Err(HistoryError::Failed { .. })));

        let blocked = dir.path().join("file");
        fs::write(&blocked, "").unwrap();
        let git = GitCli::new(blocked.join("h.git"), dir.path());
        assert!(
            git.init()
                .unwrap_err()
                .to_string()
                .starts_with("git init failed")
        );
    }

    #[test]
    fn the_log_lists_commits_oldest_first_with_trailers_and_changes() {
        let repo = repo();
        assert_eq!(repo.git.log().unwrap(), []);
        fs::create_dir_all(repo.home.join("p/plans")).unwrap();
        fs::write(repo.home.join("p/plans/A b.md"), "one").unwrap();
        let message = "Create JD-1: A b\n\nJoeDocs-Document: JD-1\nJoeDocs-Client: claude code\n";
        let first = repo
            .git
            .commit(&commit(&["p/plans/A b.md"], message))
            .unwrap();
        fs::rename(
            repo.home.join("p/plans/A b.md"),
            repo.home.join("p/plans/B.md"),
        )
        .unwrap();
        fs::write(repo.home.join("other.md"), "x").unwrap();
        let second = repo
            .git
            .commit(&commit(
                &["p/plans/A b.md", "p/plans/B.md", "other.md"],
                "Rename",
            ))
            .unwrap();

        let log = repo.git.log().unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].id, first);
        assert_eq!(log[0].author, "laptop");
        assert_eq!(log[0].at.as_second(), 1_793_000_000);
        assert_eq!(log[0].subject, "Create JD-1: A b");
        assert_eq!(log[0].trailer("JoeDocs-Document"), Some("JD-1"));
        assert_eq!(log[0].trailer("JoeDocs-Client"), Some("claude code"));
        assert_eq!(log[0].trailer("JoeDocs-Action"), None);
        assert_eq!(
            log[0].changes,
            [(Change::Added, "p/plans/A b.md".to_owned())]
        );
        assert_eq!(log[1].id, second);
        assert_eq!(log[1].trailers, Vec::new());
        assert_eq!(
            log[1].changes,
            [
                (Change::Added, "other.md".to_owned()),
                (Change::Deleted, "p/plans/A b.md".to_owned()),
                (Change::Added, "p/plans/B.md".to_owned()),
            ]
        );
    }

    #[test]
    fn malformed_log_output_is_an_error() {
        assert_eq!(parse_log("").unwrap(), Vec::new());
        let short = parse_log("\x1eabc\0laptop").unwrap_err();
        assert!(short.to_string().contains("a short record"), "{short}");
        let time = parse_log("\x1eabc\0laptop\0soon\0s\0\0").unwrap_err();
        assert!(time.to_string().contains("author time"), "{time}");
        let status = parse_log("\x1eabc\0laptop\x001\0s\0\0\0R100\0a\0").unwrap_err();
        assert!(
            status.to_string().contains("change status R100"),
            "{status}"
        );
        let path = parse_log("\x1eabc\0laptop\x001\0s\0\0\0M\0").unwrap_err();
        assert!(path.to_string().contains("without a path"), "{path}");
        let ok = parse_log("\x1eabc\0laptop\x001\0s\0K: v\x1fbad\0\0\nM\0a.md\0").unwrap();
        assert_eq!(ok[0].trailers, [("K".to_owned(), "v".to_owned())]);
        assert_eq!(ok[0].changes, [(Change::Modified, "a.md".to_owned())]);
    }

    #[test]
    fn diffs_compare_files_across_commits_and_paths() {
        let repo = repo();
        fs::write(repo.home.join("a b.md"), "one\ntwo\nthree\n").unwrap();
        let first = repo.git.commit(&commit(&["a b.md"], "add")).unwrap();
        fs::remove_file(repo.home.join("a b.md")).unwrap();
        fs::write(repo.home.join("c.md"), "one\n2\nthree\n").unwrap();
        let second = repo
            .git
            .commit(&commit(&["a b.md", "c.md"], "move"))
            .unwrap();

        let diff = repo
            .git
            .diff((&first, "a b.md"), (&second, "c.md"), 0)
            .unwrap();
        assert_eq!(diff, "@@ -2 +2 @@\n-two\n+2\n");
        let wide = repo
            .git
            .diff((&first, "a b.md"), (&second, "c.md"), 3)
            .unwrap();
        assert_eq!(wide, "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n");
        assert_eq!(
            repo.git
                .diff((&first, "a b.md"), (&first, "a b.md"), 3)
                .unwrap(),
            ""
        );
        assert!(matches!(
            repo.git.diff((&first, "c.md"), (&second, "c.md"), 3),
            Err(HistoryError::Missing(object)) if object.ends_with(":c.md")
        ));
    }

    #[test]
    fn show_rejects_unknown_commits() {
        let repo = repo();
        assert!(matches!(
            repo.git.show("0000000000000000000000000000000000000000", "a.md"),
            Err(HistoryError::Missing(object)) if object.ends_with(":a.md")
        ));
    }
}
