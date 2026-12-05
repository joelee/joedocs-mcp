//! What a session views (JD-100 REQ-03): the signed-in user's project sets,
//! the active one, and "the projects this session views", resolved once per
//! request in `open_session`. Every viewing page asks here for its project
//! list, so a set is applied where each page's list is made.
//!
//! An admin token's session has no sets and views every project, as does a
//! user under All Projects. Under a set, the session views the set's
//! projects that still exist, possibly none: an empty set is never read as
//! "no filter".

use sha2::{Digest as _, Sha256};

use crate::auth::hex;
use crate::store::{self, ProjectRow, ProjectSet, ProjectSets, Store};

/// The page token under All Projects (D-06).
pub(crate) const ALL_TOKEN: &str = "all";

/// A session's project sets and the projects it views.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionView {
    /// The user's sets and the active one; none for an admin token.
    sets: ProjectSets,
}

impl SessionView {
    /// The view of a session with no sets: an admin token's, or a user's
    /// whose settings hold none.
    pub(crate) fn all() -> Self {
        Self::default()
    }

    /// The view of the user `user_id`, read from their settings.
    ///
    /// # Errors
    ///
    /// Returns database errors (an unreadable field is All Projects).
    pub(crate) fn of_user(store: &Store, user_id: &str) -> Result<Self, store::Error> {
        Ok(Self::from_sets(store.project_sets(user_id)?))
    }

    pub(crate) fn from_sets(sets: ProjectSets) -> Self {
        Self { sets }
    }

    /// The user's sets, by name (empty for an admin token).
    pub(crate) fn sets(&self) -> &[ProjectSet] {
        &self.sets.sets
    }

    /// The active set, or `None` for All Projects.
    pub(crate) fn active(&self) -> Option<&ProjectSet> {
        self.sets.active_set()
    }

    /// The projects this session views, from `all` (every project, as
    /// `Store::projects` lists them): all of them under All Projects, else
    /// the active set's, in the same order.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the viewing pages use it from JD-100 STEP-06 on")
    )]
    pub(crate) fn scope(&self, all: Vec<ProjectRow>) -> Vec<ProjectRow> {
        match self.active() {
            None => all,
            Some(set) => all
                .into_iter()
                .filter(|project| set.projects.contains(&project.name))
                .collect(),
        }
    }

    /// The projects this session views, read from `store`.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    #[expect(dead_code, reason = "the viewing pages use it from JD-100 STEP-06 on")]
    pub(crate) fn projects(&self, store: &Store) -> Result<Vec<ProjectRow>, store::Error> {
        Ok(self.scope(store.projects()?))
    }

    /// The page's set token, sent back with every later request (D-06):
    /// `all`, or the set's ID and a fingerprint of its projects. Never the
    /// set's name.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the viewing pages use it from JD-100 STEP-06 on")
    )]
    pub(crate) fn token(&self) -> String {
        self.active().map_or_else(|| ALL_TOKEN.to_owned(), token_of)
    }
}

/// `<id>.<f>`: `f` is the first 16 hex characters of the SHA-256 of the
/// set's existing projects, sorted, joined with a newline.
fn token_of(set: &ProjectSet) -> String {
    let mut projects = set.projects.clone();
    projects.sort();
    let digest = Sha256::digest(projects.join("\n").as_bytes());
    let fingerprint = hex(&digest);
    format!("{}.{}", set.id, &fingerprint[..16])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str) -> ProjectRow {
        ProjectRow {
            id: 1,
            name: name.into(),
            key: name.to_uppercase(),
            title: name.into(),
            created_at: "t".into(),
            documents: 0,
        }
    }

    fn every() -> Vec<ProjectRow> {
        ["alpha", "beta", "gamma"].map(project).into()
    }

    fn names(rows: &[ProjectRow]) -> Vec<&str> {
        rows.iter().map(|p| p.name.as_str()).collect()
    }

    fn set(id: &str, projects: &[&str]) -> ProjectSet {
        ProjectSet {
            id: id.into(),
            name: "Work".into(),
            projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    fn active(set: ProjectSet) -> SessionView {
        SessionView::from_sets(ProjectSets {
            active: Some(set.id.clone()),
            sets: vec![set],
        })
    }

    #[test]
    fn a_session_with_no_sets_views_every_project() {
        let view = SessionView::all();
        assert_eq!(view.sets(), &[] as &[ProjectSet]);
        assert_eq!(view.active(), None);
        assert_eq!(names(&view.scope(every())), ["alpha", "beta", "gamma"]);
        assert_eq!(view.token(), "all");
    }

    #[test]
    fn all_projects_with_sets_views_every_project() {
        let view = SessionView::from_sets(ProjectSets {
            sets: vec![set("s000000000001", &["alpha"])],
            active: None,
        });
        assert_eq!(view.sets().len(), 1);
        assert_eq!(names(&view.scope(every())), ["alpha", "beta", "gamma"]);
        assert_eq!(view.token(), "all");
    }

    #[test]
    fn an_active_set_views_its_projects_and_has_a_fingerprint_token() {
        let view = active(set("s000000000001", &["gamma", "alpha"]));
        assert_eq!(names(&view.scope(every())), ["alpha", "gamma"]);
        let token = view.token();
        let (id, fingerprint) = token.split_once('.').unwrap();
        assert_eq!(id, "s000000000001");
        assert_eq!(fingerprint.len(), 16);
        assert!(!token.contains("Work"));
        // Order does not matter; the projects do.
        assert_eq!(
            active(set("s000000000001", &["alpha", "gamma"])).token(),
            token
        );
        assert_ne!(active(set("s000000000001", &["alpha"])).token(), token);
        assert_ne!(
            active(set("s000000000002", &["alpha", "gamma"])).token(),
            token
        );
    }

    #[test]
    fn the_fingerprint_is_the_sha256_of_the_sorted_names() {
        let view = active(set("s000000000001", &["beta", "alpha"]));
        let digest = hex(&Sha256::digest(b"alpha\nbeta"));
        assert_eq!(view.token(), format!("s000000000001.{}", &digest[..16]));
    }

    #[test]
    fn a_set_with_no_projects_left_views_none_never_all() {
        let view = active(set("s000000000001", &[]));
        assert_eq!(view.scope(every()), []);
        let view = active(set("s000000000001", &["gone"]));
        assert_eq!(view.scope(every()), []);
    }
}
