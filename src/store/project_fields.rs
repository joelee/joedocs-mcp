//! A project's fields (JD-124 REQ-10, D-10): `git_origin` and
//! `agent_profile` in the `[project]` table of its key file, so they have
//! history, and `owner`, a user, in `projects.owner_id`. An administrator
//! sets and clears them; `get_project` shows them.

use toml_edit::{DocumentMut, Item, Table, value};

use super::{Actor, Error, ProjectFile, ProjectWrite, Store, users};
use crate::db;
use crate::document::keys::{self, KeyFile};

/// One field's change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FieldChange<'a> {
    /// Leave it as it is.
    #[default]
    Keep,
    /// Set it to this value.
    Set(&'a str),
    /// Remove it.
    Clear,
}

impl<'a> FieldChange<'a> {
    /// A form field's change: empty clears it, any other text sets it.
    #[must_use]
    pub fn from_form(value: &'a str) -> Self {
        if value.is_empty() {
            Self::Clear
        } else {
            Self::Set(value)
        }
    }
}

/// A change to a project's fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectFieldsChange<'a> {
    /// Where the project's code lives.
    pub git_origin: FieldChange<'a>,
    /// One line on the agent to use.
    pub agent_profile: FieldChange<'a>,
    /// The owning user's name.
    pub owner: FieldChange<'a>,
}

/// A project's fields, each absent when unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectFields {
    /// Where the project's code lives.
    pub git_origin: Option<String>,
    /// One line on the agent to use.
    pub agent_profile: Option<String>,
    /// The owning user's name.
    pub owner: Option<String>,
}

impl ProjectFields {
    /// The key file fields of `keys`, a project key file's text; none when
    /// it does not parse.
    #[must_use]
    pub fn from_key_file(keys: Option<&str>) -> Self {
        let project = keys
            .and_then(|text| KeyFile::parse_committed(text).ok())
            .map(|(file, _)| file.project)
            .unwrap_or_default();
        Self {
            git_origin: project.git_origin,
            agent_profile: project.agent_profile,
            owner: None,
        }
    }
}

/// What [`Store::set_project_fields`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFieldsSet {
    /// The fields now.
    pub fields: ProjectFields,
    /// The new project revision, when the key file was written.
    pub revision: Option<u64>,
    /// The fields that changed, in order.
    pub changed: Vec<&'static str>,
}

impl Store {
    /// `project`'s fields now.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], and history and database errors.
    pub fn project_fields(&self, project: &str) -> Result<ProjectFields, Error> {
        let row = self.named_project(project)?;
        let (_, keys) = self.key_file(super::KeyScope::Project(project))?;
        Ok(ProjectFields {
            owner: self.owner_name(row.owner_id.as_deref())?,
            ..ProjectFields::from_key_file(keys.as_deref())
        })
    }

    /// The name of the user with ID `owner_id`.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn owner_name(&self, owner_id: Option<&str>) -> Result<Option<String>, Error> {
        let Some(id) = owner_id else { return Ok(None) };
        Ok(db::find_user_by_id(&self.conn, id)?.map(|user| user.name))
    }

    /// Sets and clears `project`'s fields. `git_origin` and `agent_profile`
    /// are written to the project key file in one commit; `owner` changes
    /// the database. Everything is checked before anything is written.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`]; [`Error::Invalid`] for a bad
    /// value, a removed user, an owner who is not an admin of the project
    /// or a change that changes nothing;
    /// [`Error::UserNotFound`]; the key file write's errors; and storage
    /// errors.
    pub fn set_project_fields(
        &mut self,
        actor: &Actor,
        project: &str,
        change: &ProjectFieldsChange<'_>,
    ) -> Result<ProjectFieldsSet, Error> {
        let row = self.named_project(project)?;
        if let FieldChange::Set(url) = change.git_origin {
            keys::check_git_origin(url).map_err(|m| Error::invalid("git_origin", m))?;
        }
        if let FieldChange::Set(text) = change.agent_profile {
            keys::check_agent_profile(text).map_err(|m| Error::invalid("agent_profile", m))?;
        }
        let owner_id = match change.owner {
            FieldChange::Keep => row.owner_id.clone(),
            FieldChange::Clear => None,
            FieldChange::Set(name) => {
                let user = users::live_user(&self.conn, name)?;
                // A project's owner is one of its admins (JD-148 REQ-06).
                Self::refuse_owner_not_admin(&self.conn, &user, &row)?;
                Some(user.id)
            }
        };
        let revisions = self.project_revisions()?;
        let current = revisions.get(project).copied().unwrap_or(0);
        let (_, text) = self.key_file(super::KeyScope::Project(project))?;
        let edited = edit_key_file(text.as_deref(), change)?;
        let mut changed = Vec::new();
        let before = ProjectFields::from_key_file(text.as_deref());
        let after = ProjectFields::from_key_file(edited.as_deref());
        if before.git_origin != after.git_origin {
            changed.push("git_origin");
        }
        if before.agent_profile != after.agent_profile {
            changed.push("agent_profile");
        }
        if owner_id != row.owner_id {
            changed.push("owner");
        }
        if changed.is_empty() {
            return Err(Error::invalid(
                "fields",
                format!("nothing to change: project {project} already has these fields"),
            ));
        }
        let mut revision = None;
        if let Some(content) = edited.filter(|edited| Some(edited) != text.as_ref()) {
            let written = self.write_project_file(
                actor,
                &ProjectWrite {
                    project,
                    file: ProjectFile::Keys,
                    content: &content,
                    expected_revision: current,
                    summary: Some(&format!("Set the project fields of {project}")),
                },
            )?;
            revision = Some(written.revision);
        }
        if owner_id != row.owner_id {
            db::set_project_owner(&self.conn, row.id, owner_id.as_deref())?;
        }
        Ok(ProjectFieldsSet {
            fields: self.project_fields(project)?,
            revision,
            changed,
        })
    }
}

/// `text` (a project key file, or none) with `change`'s key file fields
/// applied, keeping the rest of the file as written; `None` when there is
/// no file and nothing to put in one.
fn edit_key_file(
    text: Option<&str>,
    change: &ProjectFieldsChange<'_>,
) -> Result<Option<String>, Error> {
    let touches = |c: FieldChange<'_>| matches!(c, FieldChange::Set(_));
    if text.is_none() && !touches(change.git_origin) && !touches(change.agent_profile) {
        return Ok(None);
    }
    let source = text.map_or_else(|| format!("version = {}\n", keys::VERSION), str::to_owned);
    let mut document: DocumentMut = source.parse().map_err(|e: toml_edit::TomlError| {
        Error::invalid(
            "content",
            format!("the project key file is not TOML: {}", e.message()),
        )
    })?;
    if !document.contains_key("project") {
        document.insert("project", Item::Table(Table::new()));
    }
    let Some(table) = document.get_mut("project").and_then(Item::as_table_mut) else {
        return Err(Error::invalid(
            "content",
            "the project key file's `project` is not a table",
        ));
    };
    for (key, field) in [
        ("git_origin", change.git_origin),
        ("agent_profile", change.agent_profile),
    ] {
        match field {
            FieldChange::Keep => {}
            FieldChange::Set(text) => {
                table.insert(key, value(text));
            }
            FieldChange::Clear => {
                table.remove(key);
            }
        }
    }
    if table.is_empty() {
        document.remove("project");
    }
    Ok(Some(document.to_string()))
}
