//! A project's own files, `AGENTS.md` (instructions for agents) and
//! `ABOUT.md` (about the project), at the project's vault folder (JD-89).
//!
//! They are not documents: no ID, no type and no front matter. Every write
//! is one history commit of one file, authored by the key, carrying only
//! the trailers `JoeDocs-Revision` and `JoeDocs-Client`, which 0.6.1 already
//! knows, and no `JoeDocs-Document`, so its `reindex` skips them and going
//! back needs no backup. A project has one revision, raised by a change to
//! either file, read from the history rather than the database: no
//! migration (JD-89 D-01).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::sync::Arc;

use super::documents::tidy_line;
use super::journal::Journal;
use super::{Actor, Error, Store, begin_write};
use crate::db::{self, ProjectRow};
use crate::history::{Change, Commit, History, Logged};

/// The trailer holding a project-file commit's project revision.
pub(super) const REVISION: &str = "JoeDocs-Revision";
/// The trailer naming the client that wrote it.
pub(super) const CLIENT: &str = "JoeDocs-Client";
/// A document commit's trailer; a project-file commit never has one.
pub(super) const DOCUMENT: &str = "JoeDocs-Document";

/// One of a project's own files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProjectFile {
    /// `AGENTS.md`: instructions for agents working on the project.
    Agents,
    /// `ABOUT.md`: about the project.
    About,
    /// `.joedocs.toml`: the project's front matter key list (JD-124). Only
    /// an administrator writes it, through [`Store::write_key_file`].
    Keys,
}

impl ProjectFile {
    /// Every project file.
    pub const ALL: [Self; 3] = [Self::Agents, Self::About, Self::Keys];

    /// The files tools name with [`ProjectFile::from_param`]: not the key
    /// file, which MCP never writes.
    pub const TEXT: [Self; 2] = [Self::Agents, Self::About];

    /// The file's name in the project folder.
    #[must_use]
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Agents => "AGENTS.md",
            Self::About => "ABOUT.md",
            Self::Keys => crate::document::keys::FILE_NAME,
        }
    }

    /// The name tools and pages use for it: `AGENTS`, `ABOUT` or `KEYS`.
    #[must_use]
    pub fn param(self) -> &'static str {
        match self {
            Self::Agents => "AGENTS",
            Self::About => "ABOUT",
            Self::Keys => "KEYS",
        }
    }

    /// The file named `AGENTS` or `ABOUT`.
    #[must_use]
    pub fn from_param(name: &str) -> Option<Self> {
        Self::TEXT.into_iter().find(|file| file.param() == name)
    }

    /// Any project file by its name, the key file's `KEYS` included: for
    /// an administrator's pages, which read every file.
    #[must_use]
    pub fn from_any_param(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|file| file.param() == name)
    }

    fn from_file_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|file| file.file_name() == name)
    }

    /// Its vault path in `project`.
    #[must_use]
    pub fn vault_path(self, project: &str) -> String {
        format!("{project}/{}", self.file_name())
    }
}

/// One revision of a project's files: the change to one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRevision {
    /// The project revision, counted from 1.
    pub revision: u64,
    /// The file it changed.
    pub file: ProjectFile,
    /// The history commit.
    pub commit: String,
    /// The key that wrote it.
    pub author: String,
    /// The client that wrote it.
    pub client: String,
    /// The commit subject.
    pub summary: String,
    /// When, as RFC 3339 text.
    pub at: String,
}

/// A project and its files at one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFiles {
    /// The project.
    pub project: ProjectRow,
    /// The revision shown.
    pub revision: u64,
    /// The latest revision.
    pub latest_revision: u64,
    /// The change that made `revision`, absent at revision 0.
    pub change: Option<ProjectRevision>,
    /// `AGENTS.md` at `revision`, absent before it was written.
    pub agents: Option<String>,
    /// `ABOUT.md` at `revision`, absent before it was written.
    pub about: Option<String>,
    /// `.joedocs.toml` at `revision`, absent before it was written.
    pub keys: Option<String>,
}

/// A write to one of a project's files.
#[derive(Debug, Clone, Copy)]
pub struct ProjectWrite<'a> {
    /// Project name.
    pub project: &'a str,
    /// The file.
    pub file: ProjectFile,
    /// Its new content, stored as given.
    pub content: &'a str,
    /// The project revision the caller last read, 0 before any file.
    pub expected_revision: u64,
    /// The commit summary.
    pub summary: Option<&'a str>,
}

/// The result of a [`ProjectWrite`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectWritten {
    /// Project name.
    pub project: String,
    /// The file written.
    pub file: ProjectFile,
    /// The new project revision.
    pub revision: u64,
    /// When, as RFC 3339 text.
    pub updated: String,
}

/// An open notice that a project's `AGENTS.md` changed after a signed-in
/// user last marked it reviewed (JD-89 REQ-05). Kept by the server, not in
/// the file, so no write can clear it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsNotice {
    /// Project name.
    pub project: String,
    /// The key that last changed `AGENTS.md`.
    pub changed_by: String,
    /// When, as RFC 3339 text.
    pub changed_at: String,
    /// The project revision of that change.
    pub revision: u64,
    /// The project revision last marked reviewed, 0 when never: the diff
    /// to review runs from here to `revision`.
    pub reviewed: u64,
}

/// A diff of one of a project's files between two project revisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDiff {
    /// Project name.
    pub project: String,
    /// The file.
    pub file: ProjectFile,
    /// The older project revision.
    pub from: u64,
    /// The newer project revision.
    pub to: u64,
    /// Unified diff hunks (from the first `@@`), empty when unchanged.
    pub diff: String,
}

/// The project-file revisions of every registered project, read once per
/// history head and project list.
#[derive(Debug, Default)]
pub(super) struct ProjectLog {
    key: Option<(Option<String>, Vec<String>)>,
    revisions: Arc<BTreeMap<String, Vec<ProjectRevision>>>,
    /// Commits whose `JoeDocs-Revision` is not the next one, as problems.
    gaps: Arc<Vec<String>>,
}

impl Store {
    /// Every registered project's revision, by name (0 before any file).
    ///
    /// # Errors
    ///
    /// Returns history and database errors.
    pub fn project_revisions(&self) -> Result<BTreeMap<String, u64>, Error> {
        let log = self.project_log()?;
        Ok(db::list_projects(&self.conn)?
            .into_iter()
            .map(|project| {
                let revision = log.get(&project.name).map_or(0, |r| r.len() as u64);
                (project.name, revision)
            })
            .collect())
    }

    /// Every revision of `project`'s files, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`] for a name that is not a project,
    /// and history and database errors.
    pub fn project_history(&self, project: &str) -> Result<Vec<ProjectRevision>, Error> {
        let project = self.named_project(project)?;
        Ok(self
            .project_log()?
            .get(&project.name)
            .cloned()
            .unwrap_or_default())
    }

    /// `project` and its files at `version` (the latest when `None`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a version
    /// past the latest, and history and database errors.
    pub fn project_files(
        &self,
        project: &str,
        version: Option<u64>,
    ) -> Result<ProjectFiles, Error> {
        let project = self.named_project(project)?;
        let log = self.project_log()?;
        let revisions = log.get(&project.name).map_or(&[][..], Vec::as_slice);
        let latest = revisions.len() as u64;
        let wanted = version.unwrap_or(latest);
        if wanted > latest {
            return Err(Error::invalid(
                "version",
                format!("project {} has revisions 0 to {latest}", project.name),
            ));
        }
        let upto = &revisions[..usize::try_from(wanted).unwrap_or(usize::MAX)];
        let content = |file: ProjectFile| -> Result<Option<String>, Error> {
            let Some(last) = upto.iter().rev().find(|r| r.file == file) else {
                return Ok(None);
            };
            committed(self.history.as_ref(), &project.name, last).map(Some)
        };
        Ok(ProjectFiles {
            revision: wanted,
            latest_revision: latest,
            change: upto.last().cloned(),
            agents: content(ProjectFile::Agents)?,
            about: content(ProjectFile::About)?,
            keys: content(ProjectFile::Keys)?,
            project,
        })
    }

    /// Writes one of a project's files as one history commit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::ProjectConflict`] when
    /// `expected_revision` is not the project's revision, [`Error::Invalid`]
    /// for empty or unchanged content, [`Error::TooLarge`],
    /// [`Error::ProjectIntegrity`] when the vault file is not the one last
    /// committed, and storage errors. A failed write changes nothing.
    pub fn write_project_file(
        &mut self,
        actor: &Actor,
        request: &ProjectWrite<'_>,
    ) -> Result<ProjectWritten, Error> {
        let project = self.named_project(request.project)?;
        if request.content.is_empty() {
            return Err(Error::invalid(
                "content",
                "must not be empty: a project file cannot be removed",
            ));
        }
        let size = request.content.len() as u64;
        if size > self.settings.max_document_bytes {
            return Err(Error::TooLarge {
                size,
                limit: self.settings.max_document_bytes,
            });
        }
        // The key file's merge check runs under the write lock, so a server
        // key file saved meanwhile is checked too (JD-124 AMD02-REQ-01).
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        if request.file == ProjectFile::Keys {
            self.check_key_file(Some(&project.name), request.content)?;
        }
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let file = request.file;
        let path = file.vault_path(&project.name);
        let full = self.paths.home.join(&path);
        let log = self.project_log()?;
        let revisions = log.get(&project.name).map_or(&[][..], Vec::as_slice);
        let current = revisions.len() as u64;
        if request.expected_revision != current {
            return Err(Error::ProjectConflict {
                project: project.name,
                expected: request.expected_revision,
                current,
            });
        }
        let on_disk = fs::read(&full).ok();
        let last = revisions.iter().rev().find(|r| r.file == file);
        let committed_text = last
            .map(|last| committed(self.history.as_ref(), &project.name, last))
            .transpose()?;
        if on_disk.as_deref() != committed_text.as_deref().map(str::as_bytes) {
            return Err(Error::ProjectIntegrity {
                project: project.name,
                path,
            });
        }
        if committed_text.as_deref() == Some(request.content) {
            return Err(Error::invalid("content", "is unchanged"));
        }
        let revision = current + 1;
        let subject = tidy_line(request.summary)
            .unwrap_or_else(|| format!("Update {} of {}", file.file_name(), project.name));
        let message = format!(
            "{subject}\n\n{REVISION}: {revision}\n{CLIENT}: {}\n",
            actor.client()
        );
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&full, request.content.as_bytes())?;
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        db::set_history_head(&tx, &commit_id)?;
        if file == ProjectFile::Keys {
            db::set_key_files_head(&tx, &commit_id)?;
        }
        tx.commit()?;
        Ok(ProjectWritten {
            project: project.name,
            file,
            revision,
            updated: now,
        })
    }

    /// The unified diff of one of `project`'s files between project
    /// revisions `from` and `to` (the latest when `None`), as hunks, with
    /// `context` lines around each change. A file that did not exist at
    /// `from` (revision 0, or before it was written) diffs as all added;
    /// empty when it did not change.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a
    /// revision past the latest, `from` after `to`, a file that did not
    /// exist at `to`, or too many context lines, and history errors.
    pub fn project_file_diff(
        &self,
        project: &str,
        file: ProjectFile,
        from: u64,
        to: Option<u64>,
        context: u32,
    ) -> Result<ProjectDiff, Error> {
        if context > super::revisions::MAX_DIFF_CONTEXT {
            return Err(Error::invalid(
                "context",
                format!("must be 0 to {}", super::revisions::MAX_DIFF_CONTEXT),
            ));
        }
        let project = self.named_project(project)?;
        let log = self.project_log()?;
        let revisions = log.get(&project.name).map_or(&[][..], Vec::as_slice);
        let latest = revisions.len() as u64;
        let to = to.unwrap_or(latest);
        for (field, revision) in [("from", from), ("to", to)] {
            if revision > latest {
                return Err(Error::invalid(
                    field,
                    format!("project {} has revisions 0 to {latest}", project.name),
                ));
            }
        }
        if from > to {
            return Err(Error::invalid(
                "from",
                format!("must not be after revision {to}"),
            ));
        }
        let at = |revision: u64| {
            revisions
                .iter()
                .take(usize::try_from(revision).unwrap_or(usize::MAX))
                .rev()
                .find(|r| r.file == file)
        };
        let Some(new) = at(to) else {
            return Err(Error::invalid(
                "to",
                format!(
                    "{} did not exist at revision {to} of project {}",
                    file.file_name(),
                    project.name
                ),
            ));
        };
        let path = file.vault_path(&project.name);
        let diff = match at(from) {
            Some(old) if old.commit == new.commit => String::new(),
            Some(old) => self
                .history
                .diff((&old.commit, &path), (&new.commit, &path), context)?,
            None => all_added(&committed(self.history.as_ref(), &project.name, new)?),
        };
        Ok(ProjectDiff {
            project: project.name,
            file,
            from,
            to,
            diff,
        })
    }

    /// The open `AGENTS.md` notices of `projects` (every project when
    /// `None`), by project name.
    ///
    /// # Errors
    ///
    /// Returns history and database errors.
    pub fn agents_notices(&self, projects: Option<&[String]>) -> Result<Vec<AgentsNotice>, Error> {
        let log = self.project_log()?;
        let mut notices = Vec::new();
        for (project, revisions) in log.iter() {
            if projects.is_some_and(|wanted| !wanted.contains(project)) {
                continue;
            }
            if let Some(notice) = self.notice_of(project, revisions)? {
                notices.push(notice);
            }
        }
        Ok(notices)
    }

    /// `project`'s open `AGENTS.md` notice, if it has one.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], and history and database errors.
    pub fn agents_notice(&self, project: &str) -> Result<Option<AgentsNotice>, Error> {
        let project = self.named_project(project)?;
        let log = self.project_log()?;
        let revisions = log.get(&project.name).map_or(&[][..], Vec::as_slice);
        self.notice_of(&project.name, revisions)
    }

    /// Records that a signed-in user reviewed `project`'s `AGENTS.md` as it
    /// was at project `revision` (the revision their page showed, so a
    /// change made after it stays open). An earlier revision than the one
    /// already recorded changes nothing. The caller checks who may do this:
    /// only a signed-in user's Reviewed on the Project page (JD-89 D-05).
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a revision
    /// past the latest, and history and database errors.
    pub fn mark_agents_reviewed(&mut self, project: &str, revision: u64) -> Result<(), Error> {
        let project = self.named_project(project)?;
        let latest = self
            .project_log()?
            .get(&project.name)
            .map_or(0, |r| r.len() as u64);
        if revision > latest {
            return Err(Error::invalid(
                "revision",
                format!("project {} has revisions 0 to {latest}", project.name),
            ));
        }
        if revision > db::agents_reviewed(&self.conn, &project.name)? {
            db::set_agents_reviewed(&self.conn, &project.name, revision)?;
        }
        Ok(())
    }

    fn notice_of(
        &self,
        project: &str,
        revisions: &[ProjectRevision],
    ) -> Result<Option<AgentsNotice>, Error> {
        let Some(last) = revisions
            .iter()
            .rev()
            .find(|r| r.file == ProjectFile::Agents)
        else {
            return Ok(None);
        };
        let reviewed = db::agents_reviewed(&self.conn, project)?;
        Ok((last.revision > reviewed).then(|| AgentsNotice {
            project: project.to_owned(),
            changed_by: last.author.clone(),
            changed_at: last.at.clone(),
            revision: last.revision,
            reviewed,
        }))
    }

    /// The problems `check` reports for project files: a file missing from
    /// the vault, one that differs from the history or was never committed,
    /// and a revision out of sequence. As `<path>: <why>`, sorted.
    pub(super) fn project_file_problems(&self) -> Result<Vec<String>, Error> {
        let mut problems = Vec::new();
        let log = self.project_log()?;
        for project in db::list_projects(&self.conn)? {
            let revisions = log.get(&project.name).map_or(&[][..], Vec::as_slice);
            for file in ProjectFile::ALL {
                let path = file.vault_path(&project.name);
                let on_disk = fs::read(self.paths.home.join(&path)).ok();
                let last = revisions.iter().rev().find(|r| r.file == file);
                let why = match (last, on_disk) {
                    (None, None) => None,
                    (None, Some(_)) => Some("not written through JoeDocs (not in the history)"),
                    (Some(_), None) => Some("missing from the vault"),
                    (Some(last), Some(bytes)) => {
                        let committed = committed(self.history.as_ref(), &project.name, last)?;
                        (committed.as_bytes() != bytes).then_some("differs from the history")
                    }
                };
                if let Some(why) = why {
                    problems.push(format!("{path}: {why}"));
                }
            }
        }
        problems.extend(self.project_log_gaps()?.iter().cloned());
        problems.sort();
        Ok(problems)
    }

    pub(super) fn named_project(&self, name: &str) -> Result<ProjectRow, Error> {
        db::find_project(&self.conn, name)?
            .filter(|project| project.name == name)
            .ok_or_else(|| Error::ProjectNotFound(name.to_owned()))
    }

    fn project_log(&self) -> Result<Arc<BTreeMap<String, Vec<ProjectRevision>>>, Error> {
        Ok(Arc::clone(&self.read_project_log()?.0))
    }

    fn project_log_gaps(&self) -> Result<Arc<Vec<String>>, Error> {
        Ok(self.read_project_log()?.1)
    }

    /// The project-file revisions, from the cache when neither the history
    /// head nor the project list changed since it was read.
    #[expect(
        clippy::type_complexity,
        reason = "a private pair of the two cached values"
    )]
    fn read_project_log(
        &self,
    ) -> Result<
        (
            Arc<BTreeMap<String, Vec<ProjectRevision>>>,
            Arc<Vec<String>>,
        ),
        Error,
    > {
        let head = self.history.head()?;
        let projects: Vec<String> = db::list_projects(&self.conn)?
            .into_iter()
            .map(|p| p.name)
            .collect();
        let key = Some((head, projects));
        let mut cache = self
            .project_log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.key != key {
            let names = key.as_ref().map_or(&[][..], |(_, p)| p.as_slice());
            let (revisions, gaps) = read_log(self.history.as_ref(), names)?;
            *cache = ProjectLog {
                key,
                revisions: Arc::new(revisions),
                gaps: Arc::new(gaps),
            };
        }
        Ok((Arc::clone(&cache.revisions), Arc::clone(&cache.gaps)))
    }
}

/// Whether `path` (vault-relative) is a registered project's own file.
pub(super) fn is_project_file(path: &str, projects: &HashSet<String>) -> bool {
    path.split_once('/').is_some_and(|(project, name)| {
        ProjectFile::from_file_name(name).is_some() && projects.contains(project)
    })
}

/// Reads every project-file commit of `projects` from the history.
#[expect(
    clippy::type_complexity,
    reason = "the revisions by project, and the problems found"
)]
fn read_log(
    history: &dyn History,
    projects: &[String],
) -> Result<(BTreeMap<String, Vec<ProjectRevision>>, Vec<String>), Error> {
    let registered: HashSet<String> = projects.iter().cloned().collect();
    let paths: Vec<String> = projects
        .iter()
        .flat_map(|p| ProjectFile::ALL.map(|file| file.vault_path(p)))
        .collect();
    let mut revisions: BTreeMap<String, Vec<ProjectRevision>> = BTreeMap::new();
    let mut gaps = Vec::new();
    for commit in history.log_paths(&paths)? {
        let Some((project, file)) = project_change(&commit, &registered) else {
            continue;
        };
        let list = revisions.entry(project.clone()).or_default();
        let revision = list.len() as u64 + 1;
        if commit.trailer(REVISION) != Some(revision.to_string().as_str()) {
            gaps.push(format!(
                "{}: history commit {} has {REVISION} {}, not {revision}",
                file.vault_path(&project),
                commit.id,
                commit.trailer(REVISION).unwrap_or("(none)"),
            ));
        }
        list.push(ProjectRevision {
            revision,
            file,
            author: commit.author.clone(),
            client: commit.trailer(CLIENT).unwrap_or_default().to_owned(),
            summary: commit.subject.clone(),
            at: crate::clock::format_timestamp(commit.at),
            commit: commit.id,
        });
    }
    Ok((revisions, gaps))
}

/// The project and file a commit wrote, when it is a project-file commit of
/// a registered project: no document trailer, a revision trailer, and
/// exactly one added or modified path, `<project>/AGENTS.md` or
/// `<project>/ABOUT.md`.
fn project_change(commit: &Logged, projects: &HashSet<String>) -> Option<(String, ProjectFile)> {
    if commit.trailer(DOCUMENT).is_some() || commit.trailer(REVISION).is_none() {
        return None;
    }
    let [(change, path)] = commit.changes.as_slice() else {
        return None;
    };
    if *change == Change::Deleted {
        return None;
    }
    let (project, name) = path.split_once('/')?;
    let file = ProjectFile::from_file_name(name)?;
    projects
        .contains(project)
        .then(|| (project.to_owned(), file))
}

/// `text` as one hunk of added lines, for a file that did not exist before.
fn all_added(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut hunk = format!("@@ -0,0 +1,{} @@\n", lines.len());
    for line in lines {
        hunk.push('+');
        hunk.push_str(line);
        hunk.push('\n');
    }
    hunk
}

/// The file as `revision` committed it.
fn committed(
    history: &dyn History,
    project: &str,
    revision: &ProjectRevision,
) -> Result<String, Error> {
    let path = revision.file.vault_path(project);
    let bytes = history.show(&revision.commit, &path)?;
    String::from_utf8(bytes).map_err(|_| Error::ProjectIntegrity {
        project: project.to_owned(),
        path,
    })
}
