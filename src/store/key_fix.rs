//! `joedocs front-matter check` and `--fix` (JD-128 REQ-08, D-06, D-11):
//! every key the key list refuses where it is written (an unknown key, an
//! old name, or a listed key with a refused value) is renamed `x_<key>`,
//! keeping its value and place; a file that already has `x_<key>`, or an
//! `x_<key>` that cannot be used, is skipped and reported; a missing
//! required key, or one the fix renames, is reported, never invented. Keys the server writes or validates are never touched, except a legacy
//! `status_changed` or `status_changed_by` from before 0.7.1 (JD-128
//! AMD01-D-02), which is renamed in place to the first free name of
//! `x_<key>`, `x_<key>_2`, ... (AMD02-D-01), so it is never skipped.
//!
//! The fix writes one history commit per project, each document changed
//! getting a `front_matter` revision named by a [`KEYS_FIXED_TRAILER`], as
//! a key rename does. Every file of every project is read and checked
//! before anything is written, so a file changed by hand refuses the whole
//! fix and nothing is written.

use std::fmt::Write as _;

use super::documents::{integrity, read_verified};
use super::file_changes::{FileDraft, verify_all};
use super::files::read_verified_file;
use super::key_rename::{KeyRenamedDocument, record};
use super::legacy_keys;
use super::project_files::CLIENT;
use super::relink::{self, Plan};
use super::{Actor, Error, Store, begin_write};
use crate::db::{self, Connection, ProjectRow};
use crate::document::front_matter::{self, Fields};
use crate::document::keys::{self, KeyList};
use crate::history::{Commit, History};
use crate::store::Paths;

/// The trailer naming each document a key fix changed, with its new
/// revision: `JoeDocs-Keys-Fixed: JD-7 3`.
pub(super) const KEYS_FIXED_TRAILER: &str = "JoeDocs-Keys-Fixed";

/// What the fix does about one key problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyChange {
    /// Renames the key to this `x_` key, keeping its value and place.
    Rename(String),
    /// Leaves the key, keeping its value: the file already has this `x_`
    /// key, or it cannot be used ([`KeyFix::unusable`] says why).
    Skip(String),
    /// A required key the file does not have: reported, never invented.
    Missing,
}

/// One key problem in one file, and what the fix does about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFix {
    /// The document's ID.
    pub document_id: String,
    /// The sub-file, or `None` for the main file.
    pub file: Option<String>,
    /// The key at fault.
    pub key: String,
    /// The key list's message.
    pub problem: String,
    /// What the fix does.
    pub change: KeyChange,
    /// Why a [`KeyChange::Skip`] cannot use its `x_` key: too long for a
    /// key name, or a listed key or old name where the file is (JD-128
    /// AMD01-REQ-08). `None` when the file already has it.
    pub unusable: Option<String>,
}

/// The key problems of one project, and the documents a fix changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectKeyFix {
    /// The project's name.
    pub project: String,
    /// Every problem, in document order, the main file before its files.
    pub fixes: Vec<KeyFix>,
    /// The documents the fix changed, with their new revisions; empty for
    /// a dry run.
    pub documents: Vec<KeyRenamedDocument>,
    /// Each committed key file left out of the project's key list (the
    /// server's or the project's), as `<path>: left out of the key list:
    /// <why>`. While there is any, the project's keys are not checked
    /// against the incomplete list and the fix writes nothing for it
    /// (JD-128 AMD01-REQ-10).
    pub left_out: Vec<String>,
    /// Each file pattern starting with `~` left out of a committed key
    /// file that is otherwise in force, as `<path>: file pattern
    /// types.<type>.files."<pattern>" left out of the key list: ...`. The
    /// project's keys are still checked and fixed; the pattern is removed
    /// from the key file by hand (JD-137 AMD01-REQ-06).
    pub reserved_patterns: Vec<String>,
}

/// One project's planned fix.
struct ProjectPlan {
    project: String,
    fixes: Vec<KeyFix>,
    plans: Vec<Plan>,
    left_out: Vec<String>,
    reserved_patterns: Vec<String>,
}

/// The digest of a planned fix, which a confirmation carries so it applies
/// only the fix it previewed (JD-128 AMD01-D-03): SHA-256, in hex, over
/// each change in order (document, file, key, change), and each key file
/// left out.
#[must_use]
pub fn key_fix_digest(found: &[ProjectKeyFix]) -> String {
    use sha2::{Digest as _, Sha256};
    let mut hasher = Sha256::new();
    for project in found {
        for why in &project.left_out {
            hasher.update(format!("left-out\0{}\0{why}\n", project.project));
        }
        for why in &project.reserved_patterns {
            hasher.update(format!("reserved\0{}\0{why}\n", project.project));
        }
        for fix in &project.fixes {
            let change = match &fix.change {
                KeyChange::Rename(to) => format!("rename\0{to}"),
                KeyChange::Skip(to) => format!("skip\0{to}"),
                KeyChange::Missing => "missing".to_owned(),
            };
            hasher.update(format!(
                "{}\0{}\0{}\0{change}\n",
                fix.document_id,
                fix.file.as_deref().unwrap_or(""),
                fix.key
            ));
        }
    }
    hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// What [`Store::fix_previewed_front_matter_keys`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewedKeyFix {
    /// The fix was the one previewed, and it was made.
    Fixed(Vec<ProjectKeyFix>),
    /// The fix changed since the preview, so nothing was written; this is
    /// the fix as it is now.
    Changed(Vec<ProjectKeyFix>),
}

/// The commit subject, which is also each revision's summary.
fn subject(project: &str) -> String {
    format!("Fix front matter keys in project {project}")
}

/// Why the `x_` key `to` cannot take a renamed key's value where `rules`
/// apply, or `None` when it can (JD-128 AMD01-REQ-08): the next write
/// would refuse a key that is too long or not a key name, and one that is
/// listed or an old name is not the file's own.
fn unusable(rules: &keys::Rules, to: &str) -> Option<String> {
    if !front_matter::is_key_name(to) {
        return Some(format!(
            "{to} would not be a key name (up to {} letters, digits, '_' or '-'); rename it by hand",
            front_matter::MAX_KEY_LEN
        ));
    }
    if rules.get(to).is_some() {
        return Some(format!("{to} is a listed key here; rename it by hand"));
    }
    rules
        .replacement(to)
        .map(|official| format!("{to} is an old name for {official} here; rename it by hand"))
}

/// The problems of one file's custom keys `before`, what the fix does
/// about each, and the keys after the fix when it renames any. A required
/// key the fix renames away is reported missing too (JD-128 AMD01-REQ-07),
/// so the fix never reports a file fixed that the next check refuses.
///
/// `legacy` names the file's legacy keys (JD-128 AMD01-D-02), which
/// `before` holds too, each in its place: each is a problem first, renamed
/// to its free name (AMD02-D-01, [`legacy_keys::free_name`]) even when
/// `x_<key>` is taken (AMD02-REQ-04). Every rename keeps its key's place
/// (AMD02-REQ-03).
fn plan_file(
    list: &KeyList,
    (id, doc_type, file): (&str, &str, Option<&str>),
    before: &Fields,
    legacy: &[String],
) -> (Vec<KeyFix>, Option<Fields>) {
    let rules = list.rules_for(doc_type, file);
    let place = keys::place(doc_type, file);
    let mut problems: Vec<keys::KeyProblem> = legacy
        .iter()
        .map(|key| keys::KeyProblem {
            key: key.clone(),
            use_key: None,
            message: legacy_keys::problem(key, file.is_none()),
        })
        .collect();
    problems.extend(
        keys::check_change(&rules, &place, &Fields::new(), before, true, file.is_none())
            .into_iter()
            .filter(|problem| !legacy.contains(&problem.key)),
    );
    let mut fixes = Vec::new();
    // Each renamed key and its new name.
    let mut renames: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // The names the file holds or the fix has chosen so far, built once
    // per file (JD-132).
    let mut held: std::collections::BTreeSet<String> = before.keys().cloned().collect();
    let fix = |key: String, problem: String, change, unusable| KeyFix {
        document_id: id.to_owned(),
        file: file.map(str::to_owned),
        key,
        problem,
        change,
        unusable,
    };
    for problem in problems {
        if !before.contains_key(&problem.key) {
            fixes.push(fix(problem.key, problem.message, KeyChange::Missing, None));
            continue;
        }
        let (to, why) = match new_name(&rules, &problem.key, legacy, &held) {
            Ok(to) => (to, None),
            Err((to, Some(why))) => (to, Some(why)),
            Err((to, None)) => {
                // D-06: the file already has the `x_` key, so the key stays.
                fixes.push(fix(problem.key, problem.message, KeyChange::Skip(to), None));
                continue;
            }
        };
        if let Some(why) = why {
            fixes.push(fix(
                problem.key,
                problem.message,
                KeyChange::Skip(to),
                Some(why),
            ));
        } else {
            held.insert(to.clone());
            renames.insert(problem.key.clone(), to.clone());
            let required = rules.get(&problem.key).is_some_and(|rule| rule.required);
            let key = problem.key.clone();
            fixes.push(fix(
                problem.key,
                problem.message,
                KeyChange::Rename(to),
                None,
            ));
            if required {
                let message = format!("\"{key}\" is required for {place}");
                fixes.push(fix(key, message, KeyChange::Missing, None));
            }
        }
    }
    let after = (!renames.is_empty()).then(|| {
        before
            .iter()
            .map(|(key, value)| {
                let key = renames.get(key).unwrap_or(key).clone();
                (key, value.clone())
            })
            .collect()
    });
    if file.is_none()
        && let Some(kept) = fixes
            .iter()
            .find(|f| legacy.contains(&f.key) && matches!(f.change, KeyChange::Skip(_)))
    {
        let why = format!(
            "the main file keeps \"{}\" from before JoeDocs 0.7.1, which a write would replace; rename it by hand first",
            kept.key
        );
        return (leave_main(fixes, &why), None);
    }
    (fixes, after)
}

/// Where the fix moves `key`, in a file whose keys and new names so far
/// are `held`: `Ok(name)` to rename it, or `Err((name, why))` to skip
/// it, `why` being `None` when the file already holds `name`. A legacy key
/// (`legacy`) gets its free name (JD-128 AMD02-D-01); any other key
/// `x_<key>`, or a skip (D-06).
fn new_name(
    rules: &keys::Rules,
    key: &str,
    legacy: &[String],
    held: &std::collections::BTreeSet<String>,
) -> Result<String, (String, Option<String>)> {
    let first = format!("{}{key}", keys::CUSTOM_PREFIX);
    if legacy.iter().any(|k| k == key) {
        return legacy_keys::free_name(rules, key, held).ok_or_else(|| {
            let why =
                format!("every \"{first}_<n>\" that fits a key name is taken; rename it by hand");
            (first, Some(why))
        });
    }
    if held.contains(first.as_str()) {
        return Err((first, None));
    }
    match unusable(rules, &first) {
        Some(why) => Err((first, Some(why))),
        None => Ok(first),
    }
}

/// The fixes of a main file the fix must leave as it is: a legacy key with
/// no free name ([`legacy_keys::free_name`], which needs every name that
/// fits a key name to be taken) would be lost by any write to the file.
/// Each rename becomes a skip saying `why`, and a required key it would
/// have renamed away is no longer missing.
fn leave_main(fixes: Vec<KeyFix>, why: &str) -> Vec<KeyFix> {
    let kept: Vec<String> = fixes
        .iter()
        .filter(|f| matches!(f.change, KeyChange::Rename(_)))
        .map(|f| f.key.clone())
        .collect();
    fixes
        .into_iter()
        .filter(|f| !(f.change == KeyChange::Missing && kept.contains(&f.key)))
        .map(|f| match f.change {
            KeyChange::Rename(to) => KeyFix {
                change: KeyChange::Skip(to),
                unusable: Some(why.to_owned()),
                ..f
            },
            _ => f,
        })
        .collect()
}

/// Plans the fix of one project: reads and checks every live document
/// and file (a file changed by hand refuses it).
fn plan_project(
    conn: &Connection,
    paths: &Paths,
    list: &KeyList,
    project: &ProjectRow,
) -> Result<ProjectPlan, Error> {
    let mut problems = Vec::new();
    let mut plans = Vec::new();
    for row in db::live_documents_in(conn, project.id)? {
        let text = read_verified(&paths.home, &row)?;
        let parsed = front_matter::parse(&text).map_err(|_| integrity(&row))?;
        let (before, legacy) = legacy_keys::main_custom_keys(&row, &parsed.fields);
        let place = (row.id.as_str(), row.doc_type.as_str(), None);
        let (found, after) = plan_file(list, place, &before, &legacy);
        problems.extend(found);
        let main = after.map(|after| (after, parsed.body.to_owned()));
        let mut files = Vec::new();
        if row.multifile {
            let live = db::live_files(conn, &row.id)?;
            verify_all(conn, &paths.home, &row, &live)?;
            for file in live {
                let text = read_verified_file(&paths.home, &row, &file)?;
                let mut draft = FileDraft::of(&text).ok_or_else(|| integrity(&row))?;
                let place = (
                    row.id.as_str(),
                    row.doc_type.as_str(),
                    Some(file.path.as_str()),
                );
                let legacy = legacy_keys::of_file(&draft.extra);
                let (found, after) = plan_file(list, place, &draft.extra, &legacy);
                problems.extend(found);
                if let Some(after) = after {
                    draft.extra = after;
                    files.push((file, draft));
                }
            }
        }
        if main.is_some() || !files.is_empty() {
            plans.push(Plan { row, main, files });
        }
    }
    Ok(ProjectPlan {
        project: project.name.clone(),
        fixes: problems,
        plans,
        left_out: Vec::new(),
        reserved_patterns: Vec::new(),
    })
}

impl Store {
    /// The projects to check: `project`, or every project by name.
    fn key_fix_projects(&self, project: Option<&str>) -> Result<Vec<ProjectRow>, Error> {
        if let Some(name) = project {
            let row = self
                .project(name)?
                .ok_or_else(|| Error::ProjectNotFound(name.to_owned()))?;
            return Ok(vec![row]);
        }
        let mut all = db::list_projects(&self.conn)?;
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    /// Plans the fix of `projects`, keeping those with a problem. A
    /// project whose key list leaves out a committed key file is planned
    /// with nothing to change: renaming keys against an incomplete list
    /// would rename the keys that file lists (JD-128 AMD01-REQ-10).
    fn plan_key_fix(&self, projects: &[ProjectRow]) -> Result<Vec<ProjectPlan>, Error> {
        let mut planned = Vec::new();
        for project in projects {
            let mut left_out = Vec::new();
            let mut reserved = Vec::new();
            let list =
                self.build_key_list_noting(Some(&project.name), &mut left_out, &mut reserved)?;
            let reserved_patterns: Vec<String> = reserved.into_iter().map(|(_, why)| why).collect();
            if !left_out.is_empty() {
                planned.push(ProjectPlan {
                    project: project.name.clone(),
                    fixes: Vec::new(),
                    plans: Vec::new(),
                    left_out: left_out.into_iter().map(|(_, why)| why).collect(),
                    reserved_patterns,
                });
                continue;
            }
            let mut plan = plan_project(&self.conn, &self.paths, &list, project)?;
            plan.reserved_patterns = reserved_patterns;
            if !plan.fixes.is_empty() || !plan.reserved_patterns.is_empty() {
                planned.push(plan);
            }
        }
        Ok(planned)
    }

    /// The front matter key problems of `project` (or every project),
    /// and what [`Store::fix_front_matter_keys`] would do about each,
    /// whatever `documents.front_matter_keys` says. Changes nothing.
    /// Projects without a problem are left out.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Integrity`] for a file
    /// changed by hand, and storage errors.
    pub fn check_front_matter_keys(
        &self,
        project: Option<&str>,
    ) -> Result<Vec<ProjectKeyFix>, Error> {
        let projects = self.key_fix_projects(project)?;
        Ok(self
            .plan_key_fix(&projects)?
            .into_iter()
            .map(|plan| ProjectKeyFix {
                project: plan.project,
                fixes: plan.fixes,
                documents: Vec::new(),
                left_out: plan.left_out,
                reserved_patterns: plan.reserved_patterns,
            })
            .collect())
    }

    /// Fixes the front matter key problems of `project` (or every
    /// project) as [`Store::check_front_matter_keys`] says, as `actor`:
    /// one history commit per project with a key to rename. Every file is
    /// read and checked first, so a refusal changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Integrity`] for a file
    /// changed by hand, [`Error::Invalid`] when a fix would make a file too
    /// large, and storage errors.
    pub fn fix_front_matter_keys(
        &mut self,
        actor: &Actor,
        project: Option<&str>,
    ) -> Result<Vec<ProjectKeyFix>, Error> {
        match self.fix_keys_if(actor, project, None)? {
            PreviewedKeyFix::Fixed(done) | PreviewedKeyFix::Changed(done) => Ok(done),
        }
    }

    /// [`Store::fix_front_matter_keys`], only when the fix is still the
    /// one whose [`key_fix_digest`] is `digest` (a preview the user
    /// confirmed); otherwise nothing is written and the fix as it is now
    /// is returned (JD-128 AMD01-REQ-09). The plan is compared under the
    /// write lock, so the fix made is the one compared.
    ///
    /// # Errors
    ///
    /// As [`Store::fix_front_matter_keys`].
    pub fn fix_previewed_front_matter_keys(
        &mut self,
        actor: &Actor,
        project: Option<&str>,
        digest: &str,
    ) -> Result<PreviewedKeyFix, Error> {
        self.fix_keys_if(actor, project, Some(digest))
    }

    fn fix_keys_if(
        &mut self,
        actor: &Actor,
        project: Option<&str>,
        digest: Option<&str>,
    ) -> Result<PreviewedKeyFix, Error> {
        let projects = self.key_fix_projects(project)?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        let planned = self.plan_key_fix(&projects)?;
        if let Some(digest) = digest {
            let now: Vec<ProjectKeyFix> = planned
                .iter()
                .map(|plan| ProjectKeyFix {
                    project: plan.project.clone(),
                    fixes: plan.fixes.clone(),
                    documents: Vec::new(),
                    left_out: plan.left_out.clone(),
                    reserved_patterns: plan.reserved_patterns.clone(),
                })
                .collect();
            if key_fix_digest(&now) != digest {
                return Ok(PreviewedKeyFix::Changed(now));
            }
        }
        let mut done = Vec::with_capacity(planned.len());
        for plan in planned {
            let documents = if plan.plans.is_empty() {
                Vec::new()
            } else {
                self.write_key_fix(actor, &plan.project, plan.plans)?
            };
            done.push(ProjectKeyFix {
                project: plan.project,
                fixes: plan.fixes,
                documents,
                left_out: plan.left_out,
                reserved_patterns: plan.reserved_patterns,
            });
        }
        Ok(PreviewedKeyFix::Fixed(done))
    }

    /// Writes one project's planned fix in one commit.
    fn write_key_fix(
        &mut self,
        actor: &Actor,
        project: &str,
        plans: Vec<Plan>,
    ) -> Result<Vec<KeyRenamedDocument>, Error> {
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
        let (journal, written) = relink::write_for(
            &tx,
            &paths.home,
            settings,
            (actor, &now),
            plans,
            ("project", "fixing the keys of"),
        )?;
        let subject = subject(project);
        let mut message = format!("{subject}\n\n{CLIENT}: {}\n", actor.client());
        for item in &written {
            let _ = writeln!(
                message,
                "{KEYS_FIXED_TRAILER}: {} {}",
                item.row.id, item.row.revision
            );
        }
        let commit_id = commit(history.as_ref(), actor, at, &written, message)?;
        journal.complete();
        record(&tx, &written, &commit_id, actor, &subject)?;
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(written
            .into_iter()
            .map(|w| KeyRenamedDocument {
                document_id: w.row.id,
                revision: w.row.revision,
            })
            .collect())
    }
}

/// Commits the files `written`.
fn commit(
    history: &dyn History,
    actor: &Actor,
    at: jiff::Timestamp,
    written: &[relink::Written],
    message: String,
) -> Result<String, Error> {
    Ok(history.commit(&Commit {
        paths: written
            .iter()
            .flat_map(|w| w.vaults.iter().cloned())
            .collect(),
        author: actor.name().to_owned(),
        at,
        message,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::Value;

    /// JD-132: a file with 5,000 unknown keys, every tenth of whose `x_`
    /// names is taken, plus a legacy key whose `x_` name is taken, plans
    /// exactly the renames and skips the fix chose before.
    #[test]
    fn a_file_with_many_unknown_keys_plans_the_same_renames() {
        let list = KeyList::built_in().unwrap();
        let mut before = Fields::new();
        before.insert("title".into(), Value::String("t".into()));
        before.insert("status_changed".into(), Value::String("old".into()));
        before.insert("x_status_changed".into(), Value::String("taken".into()));
        for n in 0..5_000 {
            before.insert(format!("k{n}"), Value::from(n));
            if n % 10 == 0 {
                before.insert(format!("x_k{n}"), Value::String("taken".into()));
            }
        }
        let legacy = vec!["status_changed".to_owned()];
        let started = std::time::Instant::now();
        let (fixes, after) = plan_file(&list, ("JD-1", "notes", Some("items/a")), &before, &legacy);
        eprintln!("planned 5,000 keys in {:?}", started.elapsed());
        let change = |key: &str| {
            fixes
                .iter()
                .find(|fix| fix.key == key)
                .map(|fix| fix.change.clone())
        };
        assert_eq!(
            change("status_changed"),
            Some(KeyChange::Rename("x_status_changed_2".into()))
        );
        for n in 0..5_000 {
            let key = format!("k{n}");
            let expected = if n % 10 == 0 {
                KeyChange::Skip(format!("x_k{n}"))
            } else {
                KeyChange::Rename(format!("x_k{n}"))
            };
            assert_eq!(change(&key), Some(expected), "{key}");
        }
        let after = after.unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(
            after.get_index(1).map(|(k, _)| k.as_str()),
            Some("x_status_changed_2")
        );
        assert_eq!(after.get("x_k1"), Some(&Value::from(1)));
        assert_eq!(after.get("k10"), Some(&Value::from(10)));
    }
}
