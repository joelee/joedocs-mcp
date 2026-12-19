//! A signed-in user's project sets (JD-100 REQ-01, REQ-02), kept in their
//! web interface settings (`crate::db`'s `web_ui_config`).
//!
//! A set is a named "only these" list of projects. All Projects is built
//! in: always there, the default, never stored (no `active_project_set`).
//! Reading never rewrites the field and never fails on its content: a wrong
//! shape takes its default, a project that no longer exists is left out, an
//! unknown active set means All Projects, and a field that is not an object
//! means the defaults, with a warning that names the user and not the
//! content. Saves go through `crate::db`, one path each, with the limits
//! checked in the same transaction.
//!
//! The same field holds the user's own light and dark themes (JD-105),
//! read as leniently: a value that is not a theme name is the server's
//! default.

use std::collections::BTreeSet;

use serde_json::Value;

use super::{Error, Store};
use crate::auth::{RandomSource, hex};
use crate::db::{self, MAX_PROJECT_SETS, MAX_WEB_UI_CONFIG_BYTES, SetRefusal};

/// The built-in choice that shows every project; no set can take its name.
pub const ALL_PROJECTS: &str = "All Projects";

/// The most characters a set's name can have.
pub const MAX_SET_NAME_CHARS: usize = 40;

/// How many times a new set's ID is drawn again when it clashes with one of
/// the user's (D-05).
const ID_ATTEMPTS: usize = 3;

/// One of a user's project sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSet {
    /// The server's ID for it, `s` and 12 hex characters; never shown.
    pub id: String,
    /// Its name, as the user gave it.
    pub name: String,
    /// Its projects that exist, sorted.
    pub projects: Vec<String>,
}

/// A user's own themes; `None` is the server's default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemeChoice {
    /// The light theme's name.
    pub light: Option<String>,
    /// The dark theme's name.
    pub dark: Option<String>,
}

/// A user's project sets and which is active.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectSets {
    /// The user's sets, by name (case ignored).
    pub sets: Vec<ProjectSet>,
    /// The active set's ID; `None` is All Projects.
    pub active: Option<String>,
}

impl ProjectSets {
    /// The active set, or `None` for All Projects.
    #[must_use]
    pub fn active_set(&self) -> Option<&ProjectSet> {
        self.active.as_deref().and_then(|id| self.get(id))
    }

    /// The user's set with this ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ProjectSet> {
        self.sets.iter().find(|set| set.id == id)
    }
}

impl Store {
    /// The project sets of the user `user_id`, read as the module says.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UserNotFound`] for no such user, and database
    /// errors.
    pub fn project_sets(&self, user_id: &str) -> Result<ProjectSets, Error> {
        let text = db::web_ui_config(&self.conn, user_id)?
            .ok_or_else(|| Error::UserNotFound(user_id.to_owned()))?;
        let existing: BTreeSet<String> = db::list_projects(&self.conn)?
            .into_iter()
            .map(|project| project.name)
            .collect();
        Ok(read_sets(&text, &existing).unwrap_or_else(|| {
            tracing::warn!(
                user_id,
                "a user's web interface settings cannot be read; using the defaults"
            );
            ProjectSets::default()
        }))
    }

    /// Makes a set named `name` (trimmed) of `projects` for `user_id`, with
    /// an ID drawn from `random`. Gives its ID.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a name or projects that break a rule
    /// or a limit, [`Error::AlreadyExists`] for a name in use,
    /// [`Error::ProjectNotFound`] for an unknown project, and database or
    /// random errors.
    pub fn create_project_set(
        &mut self,
        user_id: &str,
        name: &str,
        projects: &[String],
        random: &dyn RandomSource,
    ) -> Result<String, Error> {
        self.create_seen_project_set(user_id, name, projects, &|_| true, random)
    }

    /// [`Store::create_project_set`], where a project `sees` says the
    /// person may not see is refused as an unknown one, the same way
    /// (JD-148 AMD01-REQ-04).
    ///
    /// # Errors
    ///
    /// As [`Store::create_project_set`].
    pub fn create_seen_project_set(
        &mut self,
        user_id: &str,
        name: &str,
        projects: &[String],
        sees: &dyn Fn(&str) -> bool,
        random: &dyn RandomSource,
    ) -> Result<String, Error> {
        let name = set_name(name)?;
        let projects = set_projects(projects)?;
        for _ in 0..ID_ATTEMPTS {
            let mut bytes = [0u8; 6];
            random.fill(&mut bytes)?;
            let id = format!("s{}", hex(&bytes));
            match db::save_seen_project_set(
                &mut self.conn,
                user_id,
                &id,
                &name,
                &projects,
                true,
                sees,
            )? {
                Ok(()) => return Ok(id),
                Err(SetRefusal::IdTaken) => {}
                Err(refusal) => return Err(refused(refusal, &name, user_id)),
            }
        }
        Err(Error::invalid(
            "project set",
            "could not choose an ID for the set; try again",
        ))
    }

    /// Renames the user's set `id` to `name` and gives it `projects`.
    ///
    /// # Errors
    ///
    /// As [`Store::create_project_set`], and [`Error::Invalid`] for a set
    /// that is not the user's.
    pub fn update_project_set(
        &mut self,
        user_id: &str,
        id: &str,
        name: &str,
        projects: &[String],
    ) -> Result<(), Error> {
        self.update_seen_project_set(user_id, id, name, projects, &|_| true)
    }

    /// [`Store::update_project_set`], where a project `sees` says the
    /// person may not see is refused as an unknown one, the same way
    /// (JD-148 AMD01-REQ-04).
    ///
    /// # Errors
    ///
    /// As [`Store::update_project_set`].
    pub fn update_seen_project_set(
        &mut self,
        user_id: &str,
        id: &str,
        name: &str,
        projects: &[String],
        sees: &dyn Fn(&str) -> bool,
    ) -> Result<(), Error> {
        let name = set_name(name)?;
        let projects = set_projects(projects)?;
        db::save_seen_project_set(&mut self.conn, user_id, id, &name, &projects, false, sees)?
            .map_err(|refusal| refused(refusal, &name, user_id))
    }

    /// Deletes the user's set `id`; gives whether it was active (All
    /// Projects is active now).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a set that is not the user's, and
    /// database errors.
    pub fn delete_project_set(&mut self, user_id: &str, id: &str) -> Result<bool, Error> {
        db::delete_project_set(&mut self.conn, user_id, id)?
            .map_err(|refusal| refused(refusal, "", user_id))
    }

    /// The user's own themes. A missing key, a value that is not a theme
    /// name, or a field that is not an object means the server's default;
    /// whether a name is a theme of its mode is the web interface's to
    /// judge.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UserNotFound`] for no such user, and database
    /// errors.
    pub fn themes(&self, user_id: &str) -> Result<ThemeChoice, Error> {
        let text = db::web_ui_config(&self.conn, user_id)?
            .ok_or_else(|| Error::UserNotFound(user_id.to_owned()))?;
        let Ok(Value::Object(config)) = serde_json::from_str::<Value>(&text) else {
            return Ok(ThemeChoice::default());
        };
        let name = |key: &str| {
            config
                .get(key)
                .and_then(Value::as_str)
                .filter(|name| crate::web::themes::is_theme_name(name))
                .map(str::to_owned)
        };
        Ok(ThemeChoice {
            light: name("theme_light"),
            dark: name("theme_dark"),
        })
    }

    /// Saves the user's own themes, `None` for the server's default, in
    /// one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a value that is not a theme name or
    /// a field that would be over its limit or cannot be read,
    /// [`Error::UserNotFound`] for no such user, and database errors.
    pub fn set_themes(
        &mut self,
        user_id: &str,
        light: Option<&str>,
        dark: Option<&str>,
    ) -> Result<(), Error> {
        for name in [light, dark].into_iter().flatten() {
            if !crate::web::themes::is_theme_name(name) {
                return Err(Error::invalid(
                    "theme",
                    "a theme's name is 1 to 40 of a-z, 0-9 and -",
                ));
            }
        }
        db::set_themes(&mut self.conn, user_id, light, dark)?.map_err(|refusal| match refusal {
            SetRefusal::TooLarge => Error::invalid(
                "theme",
                format!(
                    "your settings would be over {} KiB; remove a project set first",
                    MAX_WEB_UI_CONFIG_BYTES / 1024
                ),
            ),
            SetRefusal::NoSuchUser => Error::UserNotFound(user_id.to_owned()),
            _ => Error::invalid(
                "theme",
                "your settings cannot be read, so nothing can be saved; ask an administrator",
            ),
        })
    }

    /// Makes the user's set `id` active, or All Projects for `None`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a set that is not the user's, and
    /// database errors.
    pub fn set_active_project_set(&mut self, user_id: &str, id: Option<&str>) -> Result<(), Error> {
        db::set_active_project_set(&mut self.conn, user_id, id)?
            .map_err(|refusal| refused(refusal, "", user_id))
    }
}

/// Reads a stored field, or `None` when it is not a JSON object.
fn read_sets(text: &str, existing: &BTreeSet<String>) -> Option<ProjectSets> {
    let Ok(Value::Object(config)) = serde_json::from_str::<Value>(text) else {
        return None;
    };
    let mut sets: Vec<ProjectSet> = config
        .get("project_sets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, _)| db::is_set_id(id))
        .filter_map(|(id, set)| {
            let name = set.get("name")?.as_str()?.to_owned();
            let projects: BTreeSet<String> = set
                .get("projects")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .filter(|project| existing.contains(*project))
                .map(str::to_owned)
                .collect();
            Some(ProjectSet {
                id: id.clone(),
                name,
                projects: projects.into_iter().collect(),
            })
        })
        .collect();
    sets.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
    let active = config
        .get("active_project_set")
        .and_then(Value::as_str)
        .filter(|id| sets.iter().any(|set| set.id == *id))
        .map(str::to_owned);
    Some(ProjectSets { sets, active })
}

/// A set's name from a form: trimmed, 1 to 40 characters, no control
/// characters, and not All Projects in any case.
fn set_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::invalid("name", "give the set a name"));
    }
    if name.chars().count() > MAX_SET_NAME_CHARS {
        return Err(Error::invalid(
            "name",
            format!("a set's name can have at most {MAX_SET_NAME_CHARS} characters"),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(Error::invalid(
            "name",
            "a set's name cannot hold control characters",
        ));
    }
    if name.to_lowercase() == ALL_PROJECTS.to_lowercase() {
        return Err(Error::invalid(
            "name",
            format!("\"{ALL_PROJECTS}\" is built in; choose another name"),
        ));
    }
    Ok(name.to_owned())
}

/// A set's projects from a form, sorted; each may be named once.
fn set_projects(projects: &[String]) -> Result<Vec<String>, Error> {
    let unique: BTreeSet<String> = projects.iter().cloned().collect();
    if unique.len() != projects.len() {
        return Err(Error::invalid(
            "projects",
            "each project can be in a set once",
        ));
    }
    Ok(unique.into_iter().collect())
}

fn refused(refusal: SetRefusal, name: &str, user_id: &str) -> Error {
    match refusal {
        SetRefusal::TooManySets => Error::invalid(
            "project set",
            format!("you can have at most {MAX_PROJECT_SETS} project sets"),
        ),
        SetRefusal::NameTaken => Error::AlreadyExists(format!("a project set named \"{name}\"")),
        SetRefusal::NoSuchSet | SetRefusal::IdTaken => {
            Error::invalid("project set", "you have no such project set")
        }
        SetRefusal::UnknownProject(project) => Error::ProjectNotFound(project),
        SetRefusal::TooLarge => Error::invalid(
            "project set",
            format!(
                "your settings would be over {} KiB; remove a set or some projects first",
                MAX_WEB_UI_CONFIG_BYTES / 1024
            ),
        ),
        SetRefusal::Unreadable => Error::invalid(
            "project set",
            "your settings cannot be read, so nothing can be saved; ask an administrator",
        ),
        SetRefusal::NoSuchUser => Error::UserNotFound(user_id.to_owned()),
    }
}
