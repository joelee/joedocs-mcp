//! The front matter key files (JD-124): `<home>/.joedocs.toml`, the
//! server's, with its own revision line, and `<project>/.joedocs.toml`, a
//! project file beside `AGENTS.md` and `ABOUT.md` (D-02). Each write is one
//! history commit with the project-file trailers and no document trailer, so
//! `reindex` skips it. Only an administrator writes them; MCP cannot name
//! them.
//!
//! The store keeps each project's merged key list, read from the committed
//! files (never from the vault, so a hand edit changes nothing), and builds
//! it again when the history moves.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex, PoisonError};

use super::documents::tidy_line;
use super::journal::Journal;
use super::project_files::{CLIENT, DOCUMENT, REVISION};
use super::{Actor, Error, ProjectFile, ProjectWrite, Store, begin_write};
use crate::config::FrontMatterKeys;
use crate::db;
use crate::document::front_matter::Fields;
use crate::document::keys::{self, KeyFile, KeyList, Layer, ShortForm};
use crate::history::{Change, Commit, History};

/// Which key file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyScope<'a> {
    /// The server's, at the vault root.
    Server,
    /// A project's, in its folder.
    Project(&'a str),
}

/// The keys allowed on one document type, or one of its files, in a
/// project (or anywhere, without one): what `list_front_matter_keys` and
/// `joedocs front-matter show` print.
#[derive(Debug, Clone)]
pub struct KeyListView {
    /// The project, when one was named.
    pub project: Option<String>,
    /// The document type.
    pub doc_type: String,
    /// The sub-file, when one was named.
    pub file: Option<String>,
    /// The sub-file pattern whose keys apply, when one matches.
    pub pattern: Option<String>,
    /// The type's sub-file patterns, in the order they are tried.
    pub patterns: Vec<String>,
    /// The short forms quick links may name the type's files by, each with
    /// its pattern, in the patterns' order (JD-164 REQ-10).
    pub short_forms: Vec<(String, ShortForm)>,
    /// The merged keys.
    pub rules: keys::Rules,
    /// Keys the server writes itself.
    pub reserved: Vec<&'static str>,
    /// Keys the server checks against its own rules.
    pub validated: Vec<&'static str>,
    /// What the server does with a key off the list.
    pub mode: FrontMatterKeys,
    /// The server key file's revision (0 before it exists).
    pub server_revision: u64,
    /// The project's revision and whether it has a key file, when a
    /// project was named.
    pub project_file: Option<(u64, bool)>,
}

/// The result of [`Store::write_key_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFileWritten {
    /// The new revision: the server key file's, or the project's.
    pub revision: u64,
    /// When, as RFC 3339 text.
    pub updated: String,
}

/// One revision of the server key file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerRevision {
    commit: String,
}

/// The merged key lists, for the key files they were read from.
#[derive(Debug, Default)]
pub(super) struct KeyLists {
    /// Whether `lists` was read at all, and at which
    /// [`Store::key_files_marker`].
    loaded: bool,
    marker: Option<String>,
    lists: BTreeMap<Option<String>, Arc<KeyList>>,
}

/// The cache on the store.
pub(super) type KeyListCache = Mutex<KeyLists>;

/// The key list check for one write (JD-124 REQ-04): the mode, and the
/// merged list of the document's project. In `warn` mode the problems are
/// kept for the write's result instead of refusing it.
#[derive(Debug)]
pub(crate) struct KeyGuard {
    mode: FrontMatterKeys,
    list: Arc<KeyList>,
    warnings: RefCell<Vec<String>>,
}

impl KeyGuard {
    /// Checks one file's change of custom front matter, `before` to
    /// `after`: the main file of a `doc_type` document (`file` `None`) or
    /// its sub-file at `file`; `created_by` is the writer of a new document
    /// or file, which an API key makes an agent's.
    ///
    /// # Errors
    ///
    /// In `reject` mode, [`Error::FrontMatterKey`] naming the first key at
    /// fault and, in its message, every problem.
    pub(super) fn check(
        &self,
        doc_type: &str,
        file: Option<&str>,
        before: &Fields,
        after: &Fields,
        created_by: Option<&Actor>,
    ) -> Result<(), Error> {
        let rules = self.list.rules_for(doc_type, file);
        let place = keys::place(doc_type, file);
        let mut problems = keys::check_change(
            &rules,
            &place,
            before,
            after,
            created_by.is_some(),
            file.is_none(),
        );
        if created_by.is_some_and(|actor| actor.key_id().is_some()) {
            problems.extend(keys::missing_from_agent(&rules, &place, after));
        }
        let Some(first) = problems.first() else {
            return Ok(());
        };
        match self.mode {
            FrontMatterKeys::Reject => Err(Error::FrontMatterKey {
                key: first.key.clone(),
                use_key: first.use_key.clone(),
                message: problems
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "),
            }),
            FrontMatterKeys::Warn => {
                let mut warnings = self.warnings.borrow_mut();
                for problem in &problems {
                    let text = problem.to_string();
                    if !warnings.contains(&text) {
                        warnings.push(text);
                    }
                }
                Ok(())
            }
            FrontMatterKeys::Off => Ok(()),
        }
    }

    /// The problems kept in `warn` mode, once.
    pub(super) fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut self.warnings.borrow_mut())
    }
}

/// The warnings of an optional guard.
pub(super) fn warnings_of(guard: Option<&KeyGuard>) -> Vec<String> {
    guard.map(KeyGuard::take_warnings).unwrap_or_default()
}

impl Store {
    /// The key guard for a write to a document of `project`; `None` when
    /// the mode is `off`.
    pub(super) fn key_guard(&self, project: &str) -> Result<Option<KeyGuard>, Error> {
        if self.settings.front_matter_keys == FrontMatterKeys::Off {
            return Ok(None);
        }
        Ok(Some(KeyGuard {
            mode: self.settings.front_matter_keys,
            list: self.key_list(Some(project))?,
            warnings: RefCell::default(),
        }))
    }

    /// The key guard for a write to the document `id`, read once the write
    /// lock is taken (JD-124 AMD01-REQ-06). `None` for an ID that is not a document: the
    /// write itself then reports it.
    pub(super) fn key_guard_for(&self, id: &str) -> Result<Option<KeyGuard>, Error> {
        if self.settings.front_matter_keys == FrontMatterKeys::Off {
            return Ok(None);
        }
        let Ok(id) = id.parse::<crate::document::DocumentId>() else {
            return Ok(None);
        };
        match db::get_document(&self.conn, &id.to_string())? {
            Some(row) => self.key_guard(&row.project),
            None => Ok(None),
        }
    }

    /// The keys allowed on `doc_type` (or its sub-file `file`) in
    /// `project`, or with the built-in and server lists only.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] (field
    /// `type`) for a type the server does not have, and history and
    /// database errors.
    pub fn key_list_view(
        &self,
        project: Option<&str>,
        doc_type: &str,
        file: Option<&str>,
    ) -> Result<KeyListView, Error> {
        use crate::document::front_matter::{FILE_SERVER_OWNED, KEY_IDS, SERVER_OWNED, VALIDATED};
        if let Some(name) = project
            && self.project(name)?.is_none()
        {
            return Err(Error::ProjectNotFound(name.to_owned()));
        }
        super::documents::check_member("type", doc_type, &self.settings.types)?;
        let file = file.map(str::trim).filter(|f| !f.is_empty());
        let list = self.key_list(project)?;
        // Comment and approval files are the server's own (JD-137 D-02,
        // JD-173 D-15): no key may be written on them, and every key they
        // hold is reserved.
        let own = [
            (
                super::comments::COMMENTS_PATTERN,
                super::comments::COMMENT_KEYS.as_slice(),
            ),
            (
                super::approvals::APPROVALS_PATTERN,
                super::approvals::APPROVAL_KEYS.as_slice(),
            ),
        ]
        .into_iter()
        .find(|(pattern, _)| file.is_some_and(|f| keys::pattern_matches(pattern, f)));
        let (reserved, validated) = if let Some((_, keys)) = own {
            (keys.to_vec(), Vec::new())
        } else if file.is_some() {
            let mut reserved = FILE_SERVER_OWNED.to_vec();
            reserved.extend(KEY_IDS);
            (reserved, vec!["tags", "aliases"])
        } else {
            (SERVER_OWNED.to_vec(), VALIDATED.to_vec())
        };
        let project_file = match project {
            Some(name) => {
                let (revision, text) = self.key_file(KeyScope::Project(name))?;
                Some((revision, text.is_some()))
            }
            None => None,
        };
        Ok(KeyListView {
            project: project.map(str::to_owned),
            doc_type: doc_type.to_owned(),
            file: file.map(str::to_owned),
            pattern: if let Some((pattern, _)) = own {
                Some(pattern.to_owned())
            } else {
                file.and_then(|f| list.key_pattern_for(doc_type, f).map(str::to_owned))
            },
            patterns: list
                .patterns(doc_type)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            short_forms: list
                .short_forms(doc_type)
                .into_iter()
                .map(|(pattern, form)| (pattern.to_owned(), form.clone()))
                .collect(),
            rules: if own.is_some() {
                keys::Rules::default()
            } else {
                list.rules_for(doc_type, file)
            },
            reserved,
            validated,
            mode: self.settings.front_matter_keys,
            server_revision: self.key_file(KeyScope::Server)?.0,
            project_file,
        })
    }

    /// A key file's revision and committed text: for the server's, its own
    /// revision; for a project's, the project's revision. The text is
    /// `None` before the file was first written.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], and history and database errors.
    pub fn key_file(&self, scope: KeyScope<'_>) -> Result<(u64, Option<String>), Error> {
        match scope {
            KeyScope::Server => {
                let log = server_log(self.history.as_ref())?;
                let text = log
                    .last()
                    .map(|last| self.committed_server_file(last))
                    .transpose()?;
                Ok((log.len() as u64, text))
            }
            KeyScope::Project(project) => {
                let files = self.project_files(project, None)?;
                Ok((files.revision, files.keys))
            }
        }
    }

    /// Writes a key file as one history commit, after checking it parses,
    /// keeps the key file rules, and merges with the built-in list (and,
    /// for a project's, the server's file).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] (field `content`) for a file that breaks a
    /// rule, is empty or unchanged; [`Error::KeyFileConflict`] or
    /// [`Error::ProjectConflict`] for a stale `expected_revision`;
    /// [`Error::KeyFileIntegrity`] or [`Error::ProjectIntegrity`] when the
    /// vault file is not the one last committed; [`Error::ProjectNotFound`];
    /// and storage errors. A failed write changes nothing.
    pub fn write_key_file(
        &mut self,
        actor: &Actor,
        scope: KeyScope<'_>,
        content: &str,
        expected_revision: u64,
        summary: Option<&str>,
    ) -> Result<KeyFileWritten, Error> {
        if let KeyScope::Project(project) = scope {
            let written = self.write_project_file(
                actor,
                &ProjectWrite {
                    project,
                    file: ProjectFile::Keys,
                    content,
                    expected_revision,
                    summary,
                },
            )?;
            return Ok(KeyFileWritten {
                revision: written.revision,
                updated: written.updated,
            });
        }
        if content.is_empty() {
            return Err(Error::invalid(
                "content",
                "must not be empty: a key file cannot be removed",
            ));
        }
        // The merge check runs under the write lock, so a project key file
        // saved meanwhile is checked too (JD-124 AMD02-REQ-01).
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        self.check_key_file(None, content)?;
        let at = self.clock.now();
        let now = crate::clock::format_timestamp(at);
        let path = keys::FILE_NAME.to_owned();
        let full = self.paths.home.join(&path);
        let log = server_log(self.history.as_ref())?;
        let current = log.len() as u64;
        if expected_revision != current {
            return Err(Error::KeyFileConflict {
                path,
                expected: expected_revision,
                current,
            });
        }
        let committed_text = log
            .last()
            .map(|last| self.committed_server_file(last))
            .transpose()?;
        if fs::read(&full).ok().as_deref() != committed_text.as_deref().map(str::as_bytes) {
            return Err(Error::KeyFileIntegrity { path });
        }
        if committed_text.as_deref() == Some(content) {
            return Err(Error::invalid("content", "is unchanged"));
        }
        let revision = current + 1;
        let subject = tidy_line(summary).unwrap_or_else(|| format!("Update {path}"));
        let message = format!(
            "{subject}\n\n{REVISION}: {revision}\n{CLIENT}: {}\n",
            actor.client()
        );
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&full, content.as_bytes())?;
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        db::set_history_head(&tx, &commit_id)?;
        db::set_key_files_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(KeyFileWritten {
            revision,
            updated: now,
        })
    }

    /// The merged key list for `project` (built-in, server, project), or
    /// for the server alone when `None`. A committed file that no longer
    /// merges (after an upgrade changed the built-in list) is left out,
    /// with a warning.
    ///
    /// # Errors
    ///
    /// Returns history and database errors, and [`Error::Invalid`] if the
    /// built-in list itself is broken.
    pub fn key_list(&self, project: Option<&str>) -> Result<Arc<KeyList>, Error> {
        // Read before the files, so a list is never kept as newer than it
        // is: a key file's commit is made before it is recorded.
        let marker = self.key_files_marker()?;
        let key = project.map(str::to_owned);
        {
            let mut cache = self
                .key_lists
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !cache.loaded || cache.marker != marker {
                *cache = KeyLists {
                    loaded: true,
                    marker: marker.clone(),
                    lists: BTreeMap::new(),
                };
            }
            if let Some(list) = cache.lists.get(&key) {
                return Ok(Arc::clone(list));
            }
        }
        let list = Arc::new(self.build_key_list(project)?);
        let mut cache = self
            .key_lists
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache.loaded && cache.marker == marker {
            cache.lists.insert(key, Arc::clone(&list));
        }
        Ok(list)
    }

    /// What changes whenever a key file does: the commit that last changed
    /// one, which the database records (JD-164 REQ-11), so a page starts no
    /// `git`. A database no rebuild has filled in (from before 0.7.7) has no
    /// record: then the history's head, which every write changes.
    fn key_files_marker(&self) -> Result<Option<String>, Error> {
        match db::key_files_head(&self.conn)? {
            Some(commit) => Ok(Some(commit)),
            None => Ok(self.history.head()?),
        }
    }

    /// [`Store::key_list`] of the project of document `id`, live or
    /// archived; restores read it under the write lock (JD-131).
    pub(super) fn document_key_list(&self, id: &str) -> Result<Arc<KeyList>, Error> {
        let project = db::get_document(&self.conn, id)?.map(|row| row.project);
        self.key_list(project.as_deref())
    }

    fn build_key_list(&self, project: Option<&str>) -> Result<KeyList, Error> {
        self.build_key_list_noting(project, &mut Vec::new(), &mut Vec::new())
    }

    /// [`Store::build_key_list`], adding to `left_out` each committed key
    /// file left out, as `(layer, "<path>: left out of the key list: <why>")`,
    /// and to `reserved` each file pattern starting with `~` left out of a
    /// committed key file that is otherwise in force (JD-137 AMD01-REQ-06).
    pub(super) fn build_key_list_noting(
        &self,
        project: Option<&str>,
        left_out: &mut Vec<(Layer, String)>,
        reserved: &mut Vec<(Layer, String)>,
    ) -> Result<KeyList, Error> {
        let built_in = built_in()?;
        let mut layers = vec![(Layer::BuiltIn, built_in)];
        let mut add = |layer: Layer, name: &str, text: Option<String>| {
            let Some(text) = text else { return };
            let merged = KeyFile::parse_committed(&text).and_then(|(file, patterns)| {
                let mut trial: Vec<(Layer, &KeyFile)> =
                    layers.iter().map(|(l, f)| (*l, f)).collect();
                trial.push((layer, &file));
                KeyList::merge(&trial).map(|_| (file, patterns))
            });
            match merged {
                Ok((file, patterns)) => {
                    for pattern in patterns {
                        tracing::warn!(
                            file = name,
                            pattern,
                            "reserved file pattern left out of the key list"
                        );
                        reserved.push((layer, reserved_note(name, &pattern)));
                    }
                    layers.push((layer, file));
                }
                Err(error) => {
                    tracing::warn!(file = name, %error, "key file left out of the key list");
                    left_out.push((
                        layer,
                        format!("{name}: left out of the key list: {}", error.0),
                    ));
                }
            }
        };
        add(
            Layer::Server,
            keys::FILE_NAME,
            self.key_file(KeyScope::Server)?.1,
        );
        if let Some(project) = project
            && db::find_project(&self.conn, project)?.is_some_and(|p| p.name == project)
        {
            let text = self.key_file(KeyScope::Project(project))?.1;
            add(Layer::Project, &ProjectFile::Keys.vault_path(project), text);
        }
        let refs: Vec<(Layer, &KeyFile)> = layers.iter().map(|(l, f)| (*l, f)).collect();
        KeyList::merge(&refs).map_err(|e| Error::invalid("keys", e.0))
    }

    /// Checks a key file's text before it is written: it parses, keeps the
    /// rules, and merges with the layers below it, and the server's also
    /// with every project's committed key file above it, so a server write
    /// never drops a project's file from the key list (JD-124
    /// AMD01-REQ-05). Callers hold the write lock, so the files it merges
    /// with are the ones the write lands on (AMD02-REQ-01).
    pub(super) fn check_key_file(&self, project: Option<&str>, text: &str) -> Result<(), Error> {
        let file = KeyFile::parse(text).map_err(|e| Error::invalid("content", e.0))?;
        if project.is_none() && !file.project.is_empty() {
            return Err(Error::invalid(
                "content",
                "[project] belongs in a project's key file, not the server's",
            ));
        }
        let built_in = built_in()?;
        let mut layers: Vec<(Layer, &KeyFile)> = vec![(Layer::BuiltIn, &built_in)];
        let server = match project {
            Some(_) => self
                .key_file(KeyScope::Server)?
                .1
                .and_then(|text| KeyFile::parse_committed(&text).ok())
                .map(|(file, _)| file),
            None => None,
        };
        if let Some(server) = &server {
            layers.push((Layer::Server, server));
        }
        layers.push((
            if project.is_some() {
                Layer::Project
            } else {
                Layer::Server
            },
            &file,
        ));
        KeyList::merge(&layers).map_err(|e| Error::invalid("content", e.0))?;
        if project.is_none() {
            self.check_project_merges(&layers)?;
        }
        Ok(())
    }

    /// Refuses a server key file (the last of `layers`) that a project's
    /// committed key file no longer merges with, naming each project.
    /// A project file that does not parse is left to `check`.
    fn check_project_merges(&self, layers: &[(Layer, &KeyFile)]) -> Result<(), Error> {
        let mut broken = Vec::new();
        for project in self.projects()? {
            let Some(text) = self.key_file(KeyScope::Project(&project.name))?.1 else {
                continue;
            };
            let Ok((file, _)) = KeyFile::parse_committed(&text) else {
                continue;
            };
            let mut trial = layers.to_vec();
            trial.push((Layer::Project, &file));
            if let Err(error) = KeyList::merge(&trial) {
                broken.push(format!("project {}: {}", project.name, error.0));
            }
        }
        if broken.is_empty() {
            Ok(())
        } else {
            Err(Error::invalid(
                "content",
                format!(
                    "it would leave a project's key file out of the key list; change the server file or the project's first ({})",
                    broken.join("; ")
                ),
            ))
        }
    }

    /// Problems with the key files, for `check` (JD-124 REQ-07): the
    /// server key file missing, never committed or differing from the
    /// history (a project's is a project file, checked with the others),
    /// any committed key file the key list leaves out, and any file
    /// pattern it leaves out of a committed key file because a part starts
    /// with `~` (JD-137 AMD02-REQ-03). The server's key file is reported
    /// once, not once for each project.
    ///
    /// # Errors
    ///
    /// Returns history and database errors.
    pub(super) fn key_file_problems(&self) -> Result<Vec<String>, Error> {
        let mut problems = Vec::new();
        let path = keys::FILE_NAME;
        let log = server_log(self.history.as_ref())?;
        let on_disk = fs::read(self.paths.home.join(path)).ok();
        let why = match (log.last(), on_disk) {
            (None, None) => None,
            (None, Some(_)) => Some("not written through JoeDocs (not in the history)"),
            (Some(_), None) => Some("missing from the vault"),
            (Some(last), Some(bytes)) => {
                let committed = self.committed_server_file(last)?;
                (committed.as_bytes() != bytes).then_some("differs from the history")
            }
        };
        if let Some(why) = why {
            problems.push(format!("{path}: {why}"));
        }
        let mut left_out = Vec::new();
        let mut reserved = Vec::new();
        self.build_key_list_noting(None, &mut left_out, &mut reserved)?;
        for project in db::list_projects(&self.conn)? {
            self.build_key_list_noting(Some(&project.name), &mut left_out, &mut reserved)?;
        }
        // Every project's list notes the server's key file again: its
        // left-out note is kept once, and each of its patterns once.
        let mut server_seen = false;
        for (layer, problem) in left_out {
            if layer == Layer::Server {
                if server_seen {
                    continue;
                }
                server_seen = true;
            }
            problems.push(problem);
        }
        let mut server_patterns = Vec::new();
        for (layer, problem) in reserved {
            if layer == Layer::Server {
                if server_patterns.contains(&problem) {
                    continue;
                }
                server_patterns.push(problem.clone());
            }
            problems.push(problem);
        }
        Ok(problems)
    }

    /// The front matter of every live document and file checked against
    /// its project's key list, for `check` (JD-124 REQ-07): keys not on
    /// the list, old names, bad values and missing required keys, as
    /// `<ID>: <problem>` or `<ID> file <path>: <problem>`. Nothing when
    /// `documents.front_matter_keys` is `off`. A vault file that cannot be
    /// read is left to the drift check.
    ///
    /// # Errors
    ///
    /// Returns history and database errors.
    pub(super) fn document_key_problems(&self) -> Result<Vec<String>, Error> {
        use crate::document::front_matter;
        if self.settings.front_matter_keys == FrontMatterKeys::Off {
            return Ok(Vec::new());
        }
        let parse = |path: &str| {
            let text = fs::read_to_string(self.paths.home.join(path)).ok()?;
            let parsed = front_matter::parse(&text).ok()?;
            Some(parsed.fields)
        };
        let mut problems = Vec::new();
        let mut report = |name: String, found: Vec<keys::KeyProblem>| {
            problems.extend(found.into_iter().map(|p| format!("{name}: {p}")));
        };
        let none = Fields::new();
        for row in db::live_documents(&self.conn)? {
            let list = self.key_list(Some(&row.project))?;
            if let Some(fields) = parse(&row.path) {
                let rules = list.rules_for(&row.doc_type, None);
                let place = keys::place(&row.doc_type, None);
                let extras = front_matter::extras(&fields);
                report(
                    row.id.clone(),
                    keys::check_change(&rules, &place, &none, &extras, true, true),
                );
            }
            if !row.multifile {
                continue;
            }
            for file in db::live_files(&self.conn, &row.id)? {
                let Some(fields) = parse(&super::files::vault_path(&row, &file.path)) else {
                    continue;
                };
                let rules = list.rules_for(&row.doc_type, Some(&file.path));
                let place = keys::place(&row.doc_type, Some(&file.path));
                let extras = front_matter::file_extras(&fields);
                report(
                    format!("{} file {}", row.id, file.path),
                    keys::check_change(&rules, &place, &none, &extras, true, false),
                );
            }
        }
        Ok(problems)
    }

    fn committed_server_file(&self, revision: &ServerRevision) -> Result<String, Error> {
        let bytes = self.history.show(&revision.commit, keys::FILE_NAME)?;
        String::from_utf8(bytes).map_err(|_| Error::KeyFileIntegrity {
            path: keys::FILE_NAME.to_owned(),
        })
    }
}

fn built_in() -> Result<KeyFile, Error> {
    KeyFile::parse(keys::BUILT_IN).map_err(|e| Error::invalid("keys", e.0))
}

/// Whether the vault path `path` is a key file: the server's, or one in a
/// project's folder.
pub(super) fn is_key_file(path: &str) -> bool {
    let name = path.split_once('/').map_or(path, |(_, name)| name);
    name == keys::FILE_NAME
}

/// The server key file's commits: no document trailer, a revision trailer,
/// and exactly one added or modified path, `.joedocs.toml`.
fn server_log(history: &dyn History) -> Result<Vec<ServerRevision>, Error> {
    Ok(history
        .log_paths(&[keys::FILE_NAME.to_owned()])?
        .into_iter()
        .filter(|commit| {
            commit.trailer(DOCUMENT).is_none()
                && commit.trailer(REVISION).is_some()
                && matches!(
                    commit.changes.as_slice(),
                    [(Change::Added | Change::Modified, path)] if path == keys::FILE_NAME
                )
        })
        .map(|commit| ServerRevision { commit: commit.id })
        .collect())
}

/// The note for `pattern`, a file pattern of key file `name` left out of
/// the key list because a part of it starts with `~`.
fn reserved_note(name: &str, pattern: &str) -> String {
    format!(
        "{name}: file pattern {pattern} left out of the key list: names starting with `~` are \
         reserved for JoeDocs; remove it from the key file"
    )
}
