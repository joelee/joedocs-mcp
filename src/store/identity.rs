//! Which file is which in a document's history (JD-173 AMD01-D-07). A path
//! alone does not say: a file can be archived and another one made at its
//! path. The files of a document are told apart by replaying its recorded
//! file changes: a file made, written or moved in is a new one, a renamed
//! one stays itself, and one that a restore brings back is the one it was,
//! when the restore says which that is.

use std::collections::{HashMap, HashSet};

use super::documents::Action;
use crate::db::{self, Connection, FileChange, RevisionFileRow, RevisionRow};

/// The changes of a document's files besides its main file, oldest first,
/// each with the file it happened to.
pub(super) struct FileHistory {
    steps: Vec<Step>,
}

/// One change, and which file it changed.
struct Step {
    change: RevisionFileRow,
    /// The file: the position of the step that made it.
    file: usize,
}

impl Step {
    fn is_at(&self, key: &str) -> bool {
        self.change.path.to_lowercase() == key
    }

    /// The path the change took the file away from, when it renamed it.
    fn is_from(&self, key: &str) -> bool {
        self.change.change == FileChange::Renamed
            && self
                .change
                .from_path
                .as_deref()
                .is_some_and(|from| from.to_lowercase() == key)
    }
}

impl FileHistory {
    /// The history of document `id`, as the index has it.
    pub(super) fn of(conn: &Connection, id: &str) -> rusqlite::Result<Self> {
        let changes = db::revision_files(conn, id)?;
        let restores = [Action::Restore, Action::Unarchive, Action::RestoreFile];
        let restores = db::revisions_by_action(conn, id, &restores.map(Action::name))?;
        Ok(Self::replayed(changes, &restores))
    }

    fn replayed(mut changes: Vec<RevisionFileRow>, restores: &[RevisionRow]) -> Self {
        changes.retain(|change| !change.main);
        // In one revision, what leaves goes before what comes: a restored
        // folder can bring a file back to another path.
        changes.sort_by_key(|change| (change.revision, change.change != FileChange::Removed));
        let mut all = Self {
            steps: Vec::with_capacity(changes.len()),
        };
        let mut live: HashMap<String, usize> = HashMap::new();
        for change in changes {
            let new = all.steps.len();
            let key = change.path.to_lowercase();
            let file = match change.change {
                FileChange::Removed => live.remove(&key),
                FileChange::Modified => live.get(&key).copied(),
                FileChange::Renamed => change
                    .from_path
                    .as_ref()
                    .and_then(|from| live.remove(&from.to_lowercase())),
                // A second copy, beside the file itself, is another one.
                FileChange::Added => restores
                    .iter()
                    .find(|restore| restore.revision == change.revision)
                    .and_then(|restore| all.brought_back(restore, &key))
                    .filter(|file| !live.values().any(|other| other == file)),
            }
            .unwrap_or(new);
            if change.change != FileChange::Removed {
                live.insert(key, file);
            }
            all.steps.push(Step { change, file });
        }
        all
    }

    /// The file that `restore` brought back to `key`, when it can be told.
    fn brought_back(&self, restore: &RevisionRow, key: &str) -> Option<usize> {
        let at = |revision| self.at(key, revision).map(|(file, _)| file);
        match Action::from_name(&restore.action)? {
            // As it was before the revision that archived the document.
            Action::Unarchive => at(restore.revision.checked_sub(2)?),
            // The server writes this summary: "… <path> to revision 12".
            Action::RestoreFile => {
                let (_, version) = restore.summary.rsplit_once(" to revision ")?;
                at(version.parse().ok()?)
            }
            // The revision is not recorded, but only a file that was at
            // this path came back to it.
            Action::Restore => {
                let been: HashSet<usize> = self
                    .steps
                    .iter()
                    .filter(|step| step.is_at(key))
                    .map(|step| step.file)
                    .collect();
                (been.len() == 1).then(|| been.into_iter().next()).flatten()
            }
            _ => None,
        }
    }

    /// The file at `key` at `revision`, and the step that last changed it
    /// by then; `None` when no file was there.
    fn at(&self, key: &str, revision: u64) -> Option<(usize, usize)> {
        let (index, step) = self.steps.iter().enumerate().rev().find(|(_, step)| {
            step.change.revision <= revision && (step.is_at(key) || step.is_from(key))
        })?;
        (step.is_at(key) && step.change.change != FileChange::Removed).then_some((step.file, index))
    }

    /// The file that was at `path` at `revision`: the same number under
    /// every name it had, and another one for another file.
    pub(super) fn file(&self, path: &str, revision: u64) -> Option<usize> {
        self.at(&path.to_lowercase(), revision)
            .map(|(file, _)| file)
    }

    /// What only the file that was at `path` at `revision` has, under every
    /// name it had: the revision that made it, and the path it was made at.
    pub(super) fn made(&self, path: &str, revision: u64) -> Option<(u64, &str)> {
        let made = &self.steps.get(self.file(path, revision)?)?.change;
        Some((made.revision, &made.path))
    }

    /// The path now of the file that was at `path` at `revision`, or the
    /// revision at which it left the document.
    pub(super) fn now(&self, path: &str, revision: u64) -> Result<&str, u64> {
        self.followed(path, revision, u64::MAX)
    }

    /// The path at revision `then`, earlier or later, of the file that is
    /// at `path` at `revision`, or the revision at which it had left the
    /// document by then: the one asked about when it was not there at all.
    pub(super) fn followed(&self, path: &str, revision: u64, then: u64) -> Result<&str, u64> {
        let (file, _) = self.at(&path.to_lowercase(), revision).ok_or(revision)?;
        let mut steps = self.steps.iter().rev();
        let last = steps.find(|step| step.file == file && step.change.revision <= then);
        let last = &last.ok_or(then)?.change;
        if last.change == FileChange::Removed {
            Err(last.revision)
        } else {
            Ok(&last.path)
        }
    }

    /// The changes of the file last named `key` (case-folded) up to when it
    /// was last named so, one per revision, newest first; none when no file
    /// was. A file that left the document has its history too.
    pub(super) fn back_from(&self, key: &str) -> Vec<RevisionFileRow> {
        let Some(last) = self.steps.iter().rposition(|step| step.is_at(key)) else {
            return Vec::new();
        };
        let file = self.steps[last].file;
        let mut found: Vec<RevisionFileRow> = Vec::new();
        for step in self.steps[..=last].iter().rev() {
            let revision = step.change.revision;
            if step.file == file && found.last().is_none_or(|newer| newer.revision != revision) {
                found.push(step.change.clone());
            }
        }
        found
    }
}
