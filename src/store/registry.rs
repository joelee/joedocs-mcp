//! Projects and API keys. These live only in the database, so they do not
//! create history commits.

use secrecy::SecretString;

use super::{Actor, Error, Store};
use crate::auth::{self, Grant, RandomSource};
use crate::db::{self, AuditEntry, Connection, KeyRow, ProjectRow};
use crate::document::{DocumentId, check_title, is_project_key, is_slug};

/// A key just created. The token is shown to the user once.
#[derive(Debug)]
pub struct CreatedKey {
    /// The stored key and its grants.
    pub key: KeyRow,
    /// The full `jd_<id>_<secret>` token.
    pub token: SecretString,
}

impl Store {
    /// Registers a project. `title` defaults to the name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad name, key or title, and
    /// [`Error::AlreadyExists`] when the name or key is taken.
    pub fn add_project(
        &mut self,
        name: &str,
        key: &str,
        title: Option<&str>,
    ) -> Result<ProjectRow, Error> {
        if !is_slug(name) {
            return Err(Error::invalid(
                "project",
                format!(
                    "\"{name}\" must be lower-case letters, digits and '-', starting with a letter or digit"
                ),
            ));
        }
        if !is_project_key(key) {
            return Err(Error::invalid(
                "key",
                format!(
                    "\"{key}\" must be 1 to 10 upper-case letters and digits, starting with a letter"
                ),
            ));
        }
        let title = check_title(title.unwrap_or(name)).map_err(|m| Error::invalid("title", m))?;
        let now = self.now();
        let tx = self.conn.transaction()?;
        for taken in [name, key] {
            if let Some(existing) = db::find_project(&tx, taken)? {
                let what = if existing.name == taken {
                    format!("project {taken}")
                } else {
                    format!("project key {taken} (used by {})", existing.name)
                };
                return Err(Error::AlreadyExists(what));
            }
        }
        let id = db::insert_project(&tx, name, key, &title, &now)?;
        let project = db::find_project_by_id(&tx, id)?
            .ok_or_else(|| Error::ProjectNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(project)
    }

    /// Changes the title of the project named `name` (a database change
    /// only: the title is in no document and no history commit; JD-89
    /// REQ-09). The name and key never change.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`] when no project has this name,
    /// [`Error::Invalid`] for a bad title, and database errors.
    pub fn set_project_title(&mut self, name: &str, title: &str) -> Result<ProjectRow, Error> {
        let title = check_title(title).map_err(|m| Error::invalid("title", m))?;
        let project = db::find_project(&self.conn, name)?
            .filter(|project| project.name == name)
            .ok_or_else(|| Error::ProjectNotFound(name.to_owned()))?;
        db::set_project_title(&self.conn, project.id, &title)?;
        db::find_project_by_id(&self.conn, project.id)?
            .ok_or_else(|| Error::ProjectNotFound(name.to_owned()))
    }

    /// The project with row ID `id`, if there is one.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn project_by_id(&self, id: i64) -> Result<Option<ProjectRow>, Error> {
        Ok(db::find_project_by_id(&self.conn, id)?)
    }

    /// Every project, by name.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn projects(&self) -> Result<Vec<ProjectRow>, Error> {
        Ok(db::list_projects(&self.conn)?)
    }

    /// Creates an API key with `grants`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad name, [`Error::AlreadyExists`]
    /// when the name is taken, [`Error::ProjectNotFound`] for a grant on an
    /// unknown project, and random or database errors.
    pub fn create_key(
        &mut self,
        name: &str,
        grants: &[Grant],
        random: &dyn RandomSource,
    ) -> Result<CreatedKey, Error> {
        check_key_name(name)?;
        let new = auth::generate(random)?;
        let now = self.now();
        let tx = self.conn.transaction()?;
        refuse_taken_key_name(&tx, name)?;
        db::insert_key(&tx, &new.id, name, &new.secret_sha256, &now)?;
        apply_grants(&tx, &new.id, grants)?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(CreatedKey {
            key,
            token: new.token,
        })
    }

    /// Every API key with its grants, by name.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn keys(&self) -> Result<Vec<KeyRow>, Error> {
        Ok(db::list_keys(&self.conn)?)
    }

    /// Adds or changes grants on an existing, unrevoked key.
    ///
    /// # Errors
    ///
    /// Returns [`Error::KeyNotFound`], [`Error::Invalid`] for a revoked key
    /// or no grants, and [`Error::ProjectNotFound`].
    pub fn grant(&mut self, name: &str, grants: &[Grant]) -> Result<KeyRow, Error> {
        if grants.is_empty() {
            return Err(Error::invalid(
                "grant",
                "give at least one project:permission",
            ));
        }
        let tx = self.conn.transaction()?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        if key.revoked_at.is_some() {
            return Err(Error::invalid(
                "name",
                format!("API key {name} is revoked; reactivate it first"),
            ));
        }
        apply_grants(&tx, &key.id, grants)?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(key)
    }

    /// Removes a key's grants on `projects`, all or nothing. The key stays
    /// active, even with no grants left; its next request sees the change.
    ///
    /// # Errors
    ///
    /// Returns [`Error::KeyNotFound`], [`Error::ProjectNotFound`], and
    /// [`Error::Invalid`] for no projects, a revoked key, or a project the
    /// key has no grant on.
    pub fn ungrant(&mut self, name: &str, projects: &[String]) -> Result<KeyRow, Error> {
        if projects.is_empty() {
            return Err(Error::invalid("project", "give at least one project"));
        }
        let tx = self.conn.transaction()?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        if key.revoked_at.is_some() {
            return Err(Error::invalid(
                "name",
                format!("API key {name} is revoked; reactivate it first"),
            ));
        }
        for project in projects {
            let row = db::find_project(&tx, project)?
                .filter(|p| &p.name == project)
                .ok_or_else(|| Error::ProjectNotFound(project.clone()))?;
            if db::remove_grant(&tx, &key.id, row.id)? == 0 {
                return Err(Error::invalid(
                    "project",
                    format!("API key {name} has no grant on {project}"),
                ));
            }
        }
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(key)
    }

    /// Issues a new token for a key and invalidates the old one at once.
    /// The key keeps its ID, name and grants, so the audit log and the
    /// history still attribute its changes to it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::KeyNotFound`], [`Error::Invalid`] for a revoked key
    /// (reactivate it instead, [`Store::reactivate_key`]), and database or
    /// random source errors.
    pub fn rotate_key(
        &mut self,
        name: &str,
        random: &dyn RandomSource,
    ) -> Result<CreatedKey, Error> {
        let tx = self.conn.transaction()?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        if key.revoked_at.is_some() {
            return Err(Error::invalid(
                "name",
                format!("API key {name} is revoked; reactivate it to get a new token"),
            ));
        }
        let new = auth::new_secret(&key.id, random)?;
        db::set_key_secret(&tx, &key.id, &new.secret_sha256)?;
        tx.commit()?;
        Ok(CreatedKey {
            key,
            token: new.token,
        })
    }

    /// Revokes a key. Revoking a revoked key changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::KeyNotFound`] and database errors.
    pub fn revoke(&mut self, name: &str) -> Result<KeyRow, Error> {
        let now = self.now();
        let tx = self.conn.transaction()?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        db::revoke_key(&tx, &key.id, &now)?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(key)
    }

    /// Brings a revoked key back with a new token (JD-103). The key keeps
    /// its ID, name, grants, creation time and past names; the revoked
    /// token never works again. It is the same key, so its name is not
    /// reused.
    ///
    /// # Errors
    ///
    /// Returns [`Error::KeyNotFound`], [`Error::Invalid`] for a key that
    /// is not revoked (rotate it instead), and database or random source
    /// errors.
    pub fn reactivate_key(
        &mut self,
        name: &str,
        random: &dyn RandomSource,
    ) -> Result<CreatedKey, Error> {
        let tx = self.conn.transaction()?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        if key.revoked_at.is_none() {
            return Err(Error::invalid(
                "name",
                format!("API key {name} is not revoked; rotate it to get a new token"),
            ));
        }
        let new = auth::new_secret(&key.id, random)?;
        db::reactivate_key(&tx, &key.id, &new.secret_sha256)?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(CreatedKey {
            key,
            token: new.token,
        })
    }

    /// Renames the key `name` to `new_name` (JD-102). Only the name
    /// changes: the ID, token, grants and times stay, and what was written
    /// under the old name (front matter, history commits, the index, the
    /// audit log) keeps it. The old name is recorded, so no key can take
    /// it again (D-01).
    ///
    /// # Errors
    ///
    /// Returns [`Error::KeyNotFound`], [`Error::Invalid`] for a bad name,
    /// the same name or a revoked key, [`Error::AlreadyExists`] for a name
    /// any key holds or has held, and database errors.
    pub fn rename_key(&mut self, name: &str, new_name: &str) -> Result<KeyRow, Error> {
        check_key_name(new_name)?;
        let now = self.now();
        let tx = self.conn.transaction()?;
        let key =
            db::find_key_by_name(&tx, name)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        if key.revoked_at.is_some() {
            return Err(Error::invalid(
                "name",
                format!("API key {name} is revoked; reactivate it first"),
            ));
        }
        if new_name == name {
            return Err(Error::invalid(
                "name",
                format!("API key {name} is already called {new_name}"),
            ));
        }
        refuse_taken_key_name(&tx, new_name)?;
        db::set_key_name(&tx, &key.id, new_name)?;
        db::insert_past_name(&tx, &key.id, name, &now)?;
        let key =
            db::find_key_by_id(&tx, &key.id)?.ok_or_else(|| Error::KeyNotFound(name.to_owned()))?;
        tx.commit()?;
        Ok(key)
    }

    /// The ID of the key named `name`, if there is one.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn key_id(&self, name: &str) -> Result<Option<String>, Error> {
        Ok(db::find_key_by_name(&self.conn, name)?.map(|key| key.id))
    }

    /// The names the key with this ID has given up, newest first.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn key_names(&self, key_id: &str) -> Result<Vec<db::PastName>, Error> {
        Ok(db::past_names(&self.conn, key_id)?)
    }

    /// Every key's ID and names, and the names of users and admin tokens,
    /// in one query (JD-108 D-05).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn key_name_rows(&self) -> Result<db::KeyNameRows, Error> {
        Ok(db::key_name_rows(&self.conn)?)
    }

    /// `(document ID, updated_by_key)` for every live document whose main
    /// file was written in its latest revision by an API key, from the
    /// index, in one query ([`db::main_writer_keys`]).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn main_writer_keys(&self) -> Result<Vec<(String, String)>, Error> {
        Ok(db::main_writer_keys(&self.conn)?)
    }

    /// The key that once had the name `name`, if one did.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn key_by_past_name(&self, name: &str) -> Result<Option<KeyRow>, Error> {
        Ok(db::find_key_by_past_name(&self.conn, name)?)
    }

    /// The newest `limit` audit entries of the key with this ID: its own
    /// calls and the admin actions done to it (D-02).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn key_audit(&self, key_id: &str, limit: u64) -> Result<Vec<db::AuditRow>, Error> {
        Ok(db::key_audit(&self.conn, key_id, limit)?)
    }
}

impl Store {
    /// The key a bearer token belongs to, as [`Store::valid_key`], with
    /// the time of use recorded.
    ///
    /// # Errors
    ///
    /// Returns database errors only; every kind of bad token is `None`.
    pub fn authenticate(&self, token: &SecretString) -> Result<Option<KeyRow>, Error> {
        let found = self.valid_key(token)?;
        if let Some(key) = &found {
            db::touch_key(&self.conn, &key.id, &self.now())?;
        }
        Ok(found)
    }

    /// The key a bearer token belongs to, if the token is well formed,
    /// matches, and the key is not revoked.
    ///
    /// # Errors
    ///
    /// Returns database errors only; every kind of bad token is `None`.
    pub fn valid_key(&self, token: &SecretString) -> Result<Option<KeyRow>, Error> {
        let Some((id, secret)) = auth::parse_token(token) else {
            return Ok(None);
        };
        let Some(hash) = db::key_secret(&self.conn, &id)? else {
            return Ok(None);
        };
        if !auth::verify_secret(&secret, &hash) {
            return Ok(None);
        }
        let key = db::find_key_by_id(&self.conn, &id)?;
        Ok(key.filter(|key| key.revoked_at.is_none()))
    }

    /// The project with this name.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn project(&self, name: &str) -> Result<Option<ProjectRow>, Error> {
        Ok(db::find_project(&self.conn, name)?.filter(|p| p.name == name))
    }

    /// The project a document ID belongs to (by its key prefix), whether or
    /// not the document exists.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, and database errors.
    pub fn project_of_document(&self, id: &str) -> Result<Option<ProjectRow>, Error> {
        let id: DocumentId = id.parse().map_err(|e: crate::document::InvalidId| {
            Error::invalid("document_id", e.to_string())
        })?;
        Ok(db::find_project(&self.conn, id.key())?.filter(|p| p.key == id.key()))
    }

    /// Records a tool call in the audit log.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn audit(
        &self,
        key_id: &str,
        actor: &Actor,
        tool: &str,
        document_id: Option<&str>,
        outcome: &str,
    ) -> Result<(), Error> {
        let at = self.now();
        db::insert_audit(
            &self.conn,
            &AuditEntry {
                at: &at,
                api_key_id: key_id,
                key_name: actor.name(),
                client: actor.client(),
                tool,
                document_id,
                outcome,
            },
        )?;
        Ok(())
    }
}

impl Store {
    /// Records an admin API or web interface call in the audit log: the
    /// caller's ID and name in the key columns (`unknown` when the
    /// credential was not valid), and, for a signed-in user, the user's ID
    /// and name in the user columns, and the document the call acted on,
    /// if any. MCP calls use [`Store::audit`].
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn audit_admin(
        &self,
        who: Option<&super::Admin>,
        client: &str,
        tool: &str,
        outcome: &str,
        target_key_id: Option<&str>,
        document_id: Option<&str>,
    ) -> Result<(), Error> {
        let at = self.now();
        let (id, name) = who.map_or(("unknown", "unknown"), |w| (w.id(), w.name()));
        let actor = Actor::new(name, client);
        db::insert_admin_audit(
            &self.conn,
            &AuditEntry {
                at: &at,
                api_key_id: id,
                key_name: actor.name(),
                client: actor.client(),
                tool,
                document_id,
                outcome,
            },
            who.and_then(super::Admin::user)
                .map(|u| (u.id.as_str(), u.name.as_str())),
            target_key_id,
        )?;
        Ok(())
    }
}

/// A key name follows the project name rules.
fn check_key_name(name: &str) -> Result<(), Error> {
    if is_slug(name) {
        return Ok(());
    }
    Err(Error::invalid(
        "name",
        format!(
            "\"{name}\" must be lower-case letters, digits and '-', starting with a letter or digit"
        ),
    ))
}

/// Refuses a name any key holds or has held: names are never used again
/// (JD-102 D-01).
fn refuse_taken_key_name(conn: &Connection, name: &str) -> Result<(), Error> {
    if db::find_key_by_name(conn, name)?.is_some() {
        return Err(Error::AlreadyExists(format!("API key {name}")));
    }
    if db::key_name_taken(conn, name)? {
        return Err(Error::KeyNameRetired(name.to_owned()));
    }
    Ok(())
}

fn apply_grants(conn: &Connection, key_id: &str, grants: &[Grant]) -> Result<(), Error> {
    for grant in grants {
        let project = db::find_project(conn, &grant.project)?
            .filter(|p| p.name == grant.project)
            .ok_or_else(|| Error::ProjectNotFound(grant.project.clone()))?;
        db::set_grant(conn, key_id, project.id, grant.permission)?;
    }
    Ok(())
}
