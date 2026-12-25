//! What a session views (JD-100 REQ-03): the signed-in user's project sets,
//! the active one, and "the projects this session views", resolved once per
//! request in `open_session`. Every viewing page asks here for its project
//! list, so a set is applied where each page's list is made.
//!
//! An admin token's session has no sets and views every project, as does a
//! global admin under All Projects. Under a set, the session views the
//! set's projects that still exist, possibly none: an empty set is never
//! read as "no filter".
//!
//! A project hidden from a person (`no_access`, JD-148 REQ-03) is not one
//! of theirs at all: All Projects means the projects they may see, their
//! sets keep only those, and a page naming a hidden project treats it as
//! no project.

use std::collections::BTreeSet;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use sha2::{Digest as _, Sha256};

use super::super::assets::{self, Urls};
use super::super::{Session, WebError, WebRequest, render};
use super::{Chrome, Section};
use crate::auth::hex;
use crate::store::{self, ALL_PROJECTS, ProjectRow, ProjectSet, ProjectSets, Roles, Store};

/// The page token under All Projects (D-06).
pub(crate) const ALL_TOKEN: &str = "all";

/// A session's project sets and the projects it views.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionView {
    /// The user's sets and the active one; none for an admin token.
    sets: ProjectSets,
    /// The projects the person may see, when some are hidden; `None` when
    /// they see every project.
    visible: Option<BTreeSet<String>>,
}

impl SessionView {
    /// The view of a session with no sets: an admin token's, or a user's
    /// whose settings hold none.
    pub(crate) fn all() -> Self {
        Self::default()
    }

    /// The view of the user `user_id`, read from their settings, within
    /// the projects `roles` lets them see.
    ///
    /// # Errors
    ///
    /// Returns database errors (an unreadable field is All Projects).
    pub(crate) fn of_user(
        store: &Store,
        user_id: &str,
        roles: &Roles,
    ) -> Result<Self, store::Error> {
        let visible = (!roles.sees_all()).then(|| roles.visible());
        Ok(Self::within(store.project_sets(user_id)?, visible))
    }

    #[cfg(test)]
    pub(crate) fn from_sets(sets: ProjectSets) -> Self {
        Self::within(sets, None)
    }

    /// `sets`, each kept to the `visible` projects (all when `None`).
    pub(crate) fn within(mut sets: ProjectSets, visible: Option<BTreeSet<String>>) -> Self {
        if let Some(visible) = &visible {
            for set in &mut sets.sets {
                set.projects.retain(|p| visible.contains(p));
            }
        }
        Self { sets, visible }
    }

    /// Whether the person may see `project` at all, whatever the set.
    pub(crate) fn sees(&self, project: &str) -> bool {
        self.visible.as_ref().is_none_or(|v| v.contains(project))
    }

    /// Whether some projects are hidden from the person.
    pub(crate) fn hides_some(&self) -> bool {
        self.visible.is_some()
    }

    /// The projects of `all` the person may see, whatever the set: what a
    /// page checks an address's `project` against, so a hidden project is
    /// no project.
    pub(crate) fn visible(&self, all: Vec<ProjectRow>) -> Vec<ProjectRow> {
        match &self.visible {
            None => all,
            Some(visible) => all
                .into_iter()
                .filter(|project| visible.contains(&project.name))
                .collect(),
        }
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
    pub(crate) fn scope(&self, all: Vec<ProjectRow>) -> Vec<ProjectRow> {
        let all = self.visible(all);
        match self.active() {
            None => all,
            Some(set) => all
                .into_iter()
                .filter(|project| set.projects.contains(&project.name))
                .collect(),
        }
    }

    /// Whether this session views `project`: always under All Projects,
    /// unless it is hidden.
    pub(crate) fn covers(&self, project: &str) -> bool {
        self.sees(project)
            && self
                .active()
                .is_none_or(|set| set.projects.iter().any(|p| p == project))
    }

    /// The page's set token, sent back with every later request (D-06):
    /// `all`, or the set's ID and a fingerprint of its projects. Never the
    /// set's name.
    pub(crate) fn token(&self) -> String {
        self.active().map_or_else(|| ALL_TOKEN.to_owned(), token_of)
    }
}

/// Every project `session`'s person may see, whatever the set: what a page
/// checks an address's `project` against (JD-148 REQ-03).
///
/// # Errors
///
/// Returns database errors.
pub(crate) fn projects(store: &Store, session: &Session) -> Result<Vec<ProjectRow>, WebError> {
    store
        .projects()
        .map(|all| session.view.visible(all))
        .map_err(|e| WebError::from_store(&e))
}

/// The set token a signed-in user's page carries, for scripts in the
/// layout and as `set` in every fragment link the server builds; `None`
/// for an admin token's session, which has no sets (JD-100 REQ-09).
pub(crate) fn page_token(session: &Session) -> Option<String> {
    session.admin.user().map(|_| session.view.token())
}

/// What a later request's `set` says, against the session's set now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetCheck {
    /// The page was shown under the set that is active now: answer.
    Current,
    /// The set changed, or the request named none: the reload notice.
    Changed,
}

/// An admin token's session sent `set`, a key it never has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused;

/// `sent`, the token a later request carries, against `current`, the
/// session's token now (`None` for an admin token's session).
fn compare(sent: Option<&str>, current: Option<&str>) -> Result<SetCheck, Refused> {
    match (sent, current) {
        (Some(_), None) => Err(Refused),
        (None, None) => Ok(SetCheck::Current),
        (Some(sent), Some(current)) if sent == current => Ok(SetCheck::Current),
        (_, Some(_)) => Ok(SetCheck::Changed),
    }
}

/// Checks a later request of a page (a fragment, a card preview) against
/// the set it was shown under: its `set` against the session's token now.
///
/// # Errors
///
/// `400 invalid_argument` for an admin token's session that sends `set`,
/// as for `starred`.
pub(crate) fn check(request: &WebRequest, session: &Session) -> Result<SetCheck, WebError> {
    compare(request.query("set"), page_token(session).as_deref()).map_err(|Refused| {
        WebError::new(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "The address names something it does not know (set).",
        )
    })
}

/// The reload notice's fragment.
#[derive(Template)]
#[template(path = "set_changed.html")]
struct ChangedNotice;

#[cfg(test)]
fn changed_html() -> Result<String, askama::Error> {
    ChangedNotice.render()
}

/// The reload notice, in place of a fragment's content (status 200, so
/// htmx swaps it in).
pub(crate) fn changed() -> Response {
    render(StatusCode::OK, &ChangedNotice)
}

/// The neutral page.
#[derive(Template)]
#[template(path = "outside_set.html")]
struct OutsidePage<'a> {
    title: &'a str,
    assets: Urls,
    chrome: Chrome<'a>,
    all_name: &'a str,
}

fn outside_page(session: &Session, section: Section) -> OutsidePage<'_> {
    OutsidePage {
        title: "Outside your project set",
        assets: assets::urls(&session.look),
        chrome: Chrome::new(session, section, ""),
        all_name: ALL_PROJECTS,
    }
}

#[cfg(test)]
fn neutral_html(session: &Session, section: Section) -> Result<String, askama::Error> {
    outside_page(session, section).render()
}

/// Whether `asked` names a project that exists (in `all`) but is outside
/// the session's set. A name that is no project, or a hidden one, is not:
/// it keeps the page's own `400`.
fn names_outside(view: &SessionView, all: &[ProjectRow], asked: &[String]) -> bool {
    let Some(set) = view.active() else {
        return false;
    };
    asked.iter().any(|name| {
        all.iter().any(|p| &p.name == name) && view.sees(name) && !set.projects.contains(name)
    })
}

/// The neutral page (JD-100 REQ-10, status 200) when the address's
/// `project` names a project outside the session's set; `None` to go on.
/// A page calls it before refusing unknown values.
pub(crate) fn outside(
    request: &WebRequest,
    session: &Session,
    all: &[ProjectRow],
    section: Section,
) -> Option<Response> {
    names_outside(&session.view, all, &request.query_list("project"))
        .then(|| render(StatusCode::OK, &outside_page(session, section)))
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
            owner_id: None,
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
    fn a_hidden_project_is_outside_every_view_and_every_set() {
        let visible: BTreeSet<String> = ["alpha".to_owned(), "gamma".to_owned()].into();
        let all = SessionView::within(ProjectSets::default(), Some(visible.clone()));
        assert!(all.hides_some());
        assert_eq!(names(&all.scope(every())), ["alpha", "gamma"]);
        assert_eq!(names(&all.visible(every())), ["alpha", "gamma"]);
        assert!(all.covers("alpha") && !all.covers("beta"));
        assert!(!all.sees("beta"));
        // A set keeps only the projects the person sees, and its token
        // follows.
        let sets = ProjectSets {
            active: Some("s000000000001".into()),
            sets: vec![set("s000000000001", &["alpha", "beta"])],
        };
        let view = SessionView::within(sets, Some(visible));
        assert_eq!(view.active().unwrap().projects, ["alpha"]);
        assert_eq!(names(&view.scope(every())), ["alpha"]);
        assert_eq!(names(&view.visible(every())), ["alpha", "gamma"]);
        assert_eq!(
            view.token(),
            active(set("s000000000001", &["alpha"])).token()
        );
        // Naming it in an address is naming no project, not the neutral
        // page's project outside the set.
        assert!(!names_outside(&view, &every(), &["beta".to_owned()]));
        assert!(names_outside(&view, &every(), &["gamma".to_owned()]));
        assert!(!SessionView::all().hides_some());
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

    fn user_row() -> crate::db::UserRow {
        crate::db::UserRow {
            id: "u1".into(),
            name: "alice".into(),
            must_change_password: false,
            initial_password_until: None,
            totp_enrolled_at: None,
            created_at: "t".into(),
            updated_at: "t".into(),
            last_login_at: None,
            disabled_at: None,
            removed_at: None,
            role: crate::db::GlobalRole::Admin,
            email: None,
            email_validated_on: None,
        }
    }

    fn session(admin: crate::store::Admin, view: SessionView, path: &str) -> Session {
        Session {
            admin,
            expires_at: "2026-12-05T12:00:00Z".into(),
            idle_expires_at: "2026-12-05T10:00:00Z".into(),
            csrf: "c".into(),
            token: secrecy::SecretString::from("t".to_owned()),
            view,
            roles: crate::store::Roles::new(crate::store::GlobalRole::Admin, [], []),
            path: path.into(),
            look: crate::web::assets::Look {
                themes: "/admin/assets/0/themes.css".into(),
                slots: crate::web::themes::Slots {
                    light: "joedocs".into(),
                    dark: "joedocs".into(),
                },
                manifest: "/admin/assets/0/manifest.webmanifest".into(),
            },
            pins: crate::web::pins::Pins::default(),
        }
    }

    fn user_session(view: SessionView) -> Session {
        session(
            crate::store::Admin::User(user_row()),
            view,
            "/admin/documents",
        )
    }

    fn token_session() -> Session {
        let token = crate::db::AdminTokenRow {
            id: "a1".into(),
            name: "ops".into(),
            created_at: "t".into(),
            last_used_at: None,
            revoked_at: None,
            failed_logins: 0,
            locked_until: None,
        };
        session(
            crate::store::Admin::Token(token),
            SessionView::all(),
            "/admin/",
        )
    }

    #[test]
    fn a_later_request_passes_only_with_the_token_its_page_was_shown_with() {
        let shown = active(set("s000000000001", &["alpha", "gamma"]));
        let token = shown.token();
        assert_eq!(compare(Some(&token), Some(&token)), Ok(SetCheck::Current));
        assert_eq!(compare(Some("all"), Some("all")), Ok(SetCheck::Current));
        // Another set, a changed fingerprint, a deleted set, no key.
        let other = active(set("s000000000002", &["alpha", "gamma"])).token();
        let changed = active(set("s000000000001", &["alpha"])).token();
        assert_eq!(compare(Some(&token), Some(&other)), Ok(SetCheck::Changed));
        assert_eq!(compare(Some(&token), Some(&changed)), Ok(SetCheck::Changed));
        assert_eq!(compare(Some(&token), Some("all")), Ok(SetCheck::Changed));
        assert_eq!(compare(Some("all"), Some(&token)), Ok(SetCheck::Changed));
        assert_eq!(compare(None, Some(&token)), Ok(SetCheck::Changed));
        assert_eq!(compare(None, Some("all")), Ok(SetCheck::Changed));
        // An admin token's session has no set: sending one is refused.
        assert_eq!(compare(None, None), Ok(SetCheck::Current));
        assert_eq!(compare(Some("all"), None), Err(Refused));
    }

    #[test]
    fn only_a_signed_in_users_pages_carry_a_token() {
        let view = active(set("s000000000001", &["alpha"]));
        let token = view.token();
        assert_eq!(page_token(&user_session(view)), Some(token));
        assert_eq!(
            page_token(&user_session(SessionView::all())),
            Some("all".into())
        );
        assert_eq!(page_token(&token_session()), None);
    }

    #[test]
    fn the_neutral_page_never_names_the_project_and_switches_to_all_projects() {
        let view = active(set("s000000000001", &["alpha"]));
        let session = user_session(view);
        let page = neutral_html(&session, super::super::Section::Documents).unwrap();
        // It is asked about a project outside the set, but never says which.
        assert!(!page.contains("gamma"), "{page}");
        assert!(page.contains("<title>Outside your project set"), "{page}");
        assert!(page.contains("action=\"/admin/account/project-set\""));
        assert!(page.contains("name=\"set\" value=\"all\""));
        assert!(page.contains("name=\"back\" value=\"/admin/documents\""));
        // The address to open, with its query, is filled in by the script
        // from the window's own address, so the HTML never holds it.
        assert!(page.contains("name=\"open\" value=\"\" data-open-here"));
        assert!(page.contains(">Switch to All Projects and open it</button>"));
    }

    #[test]
    fn the_reload_notice_has_a_reload_button_and_no_content() {
        let notice = changed_html().unwrap();
        assert!(notice.contains("data-set-changed"), "{notice}");
        assert!(notice.contains("Your project set changed: reload to continue."));
        assert!(notice.contains("<button type=\"button\" data-reload>Reload</button>"));
    }

    #[test]
    fn a_project_outside_the_set_is_told_from_one_that_does_not_exist() {
        let all = every();
        let view = active(set("s000000000001", &["alpha"]));
        let asked = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(names_outside(&view, &all, &asked(&["gamma"])));
        assert!(names_outside(&view, &all, &asked(&["alpha", "gamma"])));
        assert!(!names_outside(&view, &all, &asked(&["alpha"])));
        // A name that is no project is the page's own 400, not this.
        assert!(!names_outside(&view, &all, &asked(&["nowhere"])));
        assert!(!names_outside(&view, &all, &asked(&[])));
        // Under All Projects nothing is outside.
        assert!(!names_outside(
            &SessionView::all(),
            &all,
            &asked(&["gamma"])
        ));
    }

    #[test]
    fn a_session_covers_its_sets_projects_or_every_one() {
        let view = active(set("s000000000001", &["alpha"]));
        assert!(view.covers("alpha"));
        assert!(!view.covers("beta"));
        assert!(SessionView::all().covers("beta"));
        assert!(!active(set("s000000000001", &[])).covers("alpha"));
    }

    #[test]
    fn a_set_with_no_projects_left_views_none_never_all() {
        let view = active(set("s000000000001", &[]));
        assert_eq!(view.scope(every()), []);
        let view = active(set("s000000000001", &["gone"]));
        assert_eq!(view.scope(every()), []);
    }
}
