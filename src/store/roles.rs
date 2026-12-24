//! Roles for people (JD-148 REQ-02; JD-83 Q-54 to Q-57, Q-63): the one
//! place that decides what a person may do in the web interface and on the
//! `joedocs` command line. Roles never apply over MCP: keys and their
//! grants decide that, unchanged (Q-58).
//!
//! A person's **effective role** on a project is `admin` for a global
//! admin (and an admin token), whatever a project role says; otherwise
//! their project role there when one is set, else their global role. What
//! a role allows is named by a [`Capability`].
//!
//! Two rules keep the roles whole: the last active global admin user is
//! never lowered, disabled or removed (Q-63), and a project's owner is
//! always an admin of it (Q-57).

use std::collections::{BTreeMap, BTreeSet};

use super::sign_in::can_sign_in_now;
use super::users::live_user;
use super::{Admin, Error, Store};
use crate::db::{self, Connection, UserRow};
pub use crate::db::{GlobalRole, Role};

/// What an action needs (JD-148 REQ-04's table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capability {
    /// Anyone signed in: their own account (password, devices, project
    /// sets, theme).
    Account,
    /// See a project's documents, history, diffs, downloads, prints,
    /// comments and link maps, and star them: `reader` and above.
    Read,
    /// Add a comment, answer one, edit one's own: `comment_only` and above.
    Comment,
    /// Edit, create, revert, change status, archive and restore from the
    /// archive: `writer` and above.
    Write,
    /// Remove and restore comments, the project's files, title, fields
    /// (but `owner`) and key file, the repair actions, project roles and
    /// key grants on it: a project `admin`.
    ManageProject,
    /// Users and global roles, a project's `owner`, adding projects, the
    /// server's key file, keys, the audit log and maintenance: a global
    /// admin.
    ManageServer,
}

impl Capability {
    /// The least role on a project that has it; `None` for the two that a
    /// project role does not decide ([`Capability::Account`] and
    /// [`Capability::ManageServer`]).
    #[must_use]
    pub fn least_role(self) -> Option<Role> {
        match self {
            Self::Account | Self::ManageServer => None,
            Self::Read => Some(Role::Reader),
            Self::Comment => Some(Role::CommentOnly),
            Self::Write => Some(Role::Writer),
            Self::ManageProject => Some(Role::Admin),
        }
    }

    /// The refusal's wording: who may do it (JD-148 D-08).
    #[must_use]
    pub fn needs(self) -> &'static str {
        match self {
            Self::Account => "a signed-in user",
            Self::Read => "the reader role or above",
            Self::Comment => "the comment_only role or above",
            Self::Write => "the writer role or above",
            Self::ManageProject => "the project's admin role",
            Self::ManageServer => "the global admin role",
        }
    }
}

/// A person's effective role on a project: `admin` for a global admin,
/// else the project role when set, else the global role.
#[must_use]
pub fn effective_role(global: GlobalRole, project: Option<Role>) -> Role {
    if global == GlobalRole::Admin {
        Role::Admin
    } else {
        project.unwrap_or_else(|| global.as_role())
    }
}

/// What one person may do: their global role and their effective role on
/// each project, worked out once per request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roles {
    global: GlobalRole,
    by_project: BTreeMap<String, Role>,
    projects: BTreeSet<String>,
}

impl Roles {
    /// The roles of a person with the global role `global` and these
    /// project roles, on a server with these projects.
    #[must_use]
    pub fn new(
        global: GlobalRole,
        project_roles: impl IntoIterator<Item = (String, Role)>,
        projects: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            global,
            by_project: project_roles.into_iter().collect(),
            projects: projects.into_iter().collect(),
        }
    }

    /// The global role.
    #[must_use]
    pub fn global(&self) -> GlobalRole {
        self.global
    }

    /// Whether the person is a global admin.
    #[must_use]
    pub fn is_global_admin(&self) -> bool {
        self.global == GlobalRole::Admin
    }

    /// The effective role on `project`.
    #[must_use]
    pub fn on(&self, project: &str) -> Role {
        effective_role(self.global, self.by_project.get(project).copied())
    }

    /// Whether the person may do what `capability` names on `project` (for
    /// [`Capability::Account`] and [`Capability::ManageServer`], anywhere).
    #[must_use]
    pub fn allows(&self, project: &str, capability: Capability) -> bool {
        match capability.least_role() {
            Some(least) => self.on(project) >= least,
            None => self.allows_anywhere(capability),
        }
    }

    /// Whether the person may do what `capability` names somewhere: on at
    /// least one project, or, for [`Capability::ManageServer`], as a global
    /// admin.
    #[must_use]
    pub fn allows_anywhere(&self, capability: Capability) -> bool {
        match capability {
            Capability::Account => true,
            Capability::ManageServer => self.is_global_admin(),
            _ => self.projects.iter().any(|p| self.allows(p, capability)),
        }
    }

    /// Whether `project` is visible: any role but `no_access`.
    #[must_use]
    pub fn sees(&self, project: &str) -> bool {
        self.on(project) != Role::NoAccess
    }

    /// The names of the visible projects, sorted.
    #[must_use]
    pub fn visible(&self) -> BTreeSet<String> {
        self.projects
            .iter()
            .filter(|p| self.sees(p))
            .cloned()
            .collect()
    }

    /// Whether the person has any access at all: a global role other than
    /// `no_access`, or a project they may see.
    #[must_use]
    pub fn has_access(&self) -> bool {
        self.global != GlobalRole::NoAccess || self.projects.iter().any(|p| self.sees(p))
    }

    /// Whether every project is visible (nothing to filter).
    #[must_use]
    pub fn sees_all(&self) -> bool {
        self.projects.iter().all(|p| self.sees(p))
    }
}

/// A global role just set: the user as they are now, and how many project
/// roles making them a global admin cleared (0 otherwise).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalRoleSet {
    /// The user, with the new role.
    pub user: UserRow,
    /// How many project roles were deleted.
    pub cleared: usize,
}

/// A user's role on one project, as the project's Roles section and
/// `joedocs project roles` show it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProjectRoleListing {
    /// The user's name.
    pub user: String,
    /// Their global role.
    pub global: GlobalRole,
    /// Their project role there, if one is set.
    pub project_role: Option<Role>,
    /// Their effective role there.
    pub role: Role,
}

impl Store {
    /// What `admin` may do: an admin token is a global admin (JD-83 Q-52);
    /// a user has their global role and project roles.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn roles(&self, admin: &Admin) -> Result<Roles, Error> {
        let projects = db::list_projects(&self.conn)?.into_iter().map(|p| p.name);
        Ok(match admin {
            Admin::Token(_) => Roles::new(GlobalRole::Admin, [], projects),
            Admin::User(user) => Roles::new(
                user.role,
                db::project_roles_of(&self.conn, &user.id)?,
                projects,
            ),
        })
    }

    /// Sets `name`'s global role. Refused when it would leave no active
    /// global admin (Q-63), or leave them below `admin` on a project they
    /// own (Q-57). Making them a global admin deletes their project roles
    /// in the same transaction, so none comes back unseen if they are
    /// lowered later (JD-148 AMD01-REQ-06).
    ///
    /// # Errors
    ///
    /// Returns [`Error::UserNotFound`], [`Error::Invalid`] for a removed
    /// user and the two rules, and database errors.
    pub fn set_user_role(&mut self, name: &str, role: GlobalRole) -> Result<GlobalRoleSet, Error> {
        let now = self.now();
        let tx = self.conn.transaction()?;
        let user = live_user(&tx, name)?;
        if role != GlobalRole::Admin {
            refuse_last_admin(&tx, &user, &now, "role", "lower the global role of")?;
        }
        for project in db::projects_owned_by(&tx, &user.id)? {
            let row = named(&tx, &project)?;
            let project_role = db::project_role(&tx, &user.id, row.id)?;
            refuse_owner_below_admin(&user, &project, effective_role(role, project_role))?;
        }
        db::set_user_role(&tx, &user.id, role, &now)?;
        let cleared = if role == GlobalRole::Admin {
            db::clear_project_roles_of(&tx, &user.id)?
        } else {
            0
        };
        let user = live_user(&tx, name)?;
        tx.commit()?;
        Ok(GlobalRoleSet { user, cleared })
    }

    /// Refuses a reset of `name`'s password or authenticator (`what`, as
    /// "reset the password of") made through the admin API or the web
    /// interface when they are the last active global admin, with the
    /// message the role change uses (JD-148 AMD01-REQ-05). An unknown name
    /// is left to the reset to refuse. On the server, `joedocs user
    /// reset-password` and `reset-totp` do not ask: they are the recovery
    /// path.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for the last active global admin, and
    /// database errors.
    pub fn refuse_remote_reset(&self, name: &str, what: &str) -> Result<(), Error> {
        let now = self.now();
        match db::find_user_by_name(&self.conn, name)? {
            Some(user) if user.removed_at.is_none() => {
                refuse_last_admin(&self.conn, &user, &now, "user", what)
            }
            _ => Ok(()),
        }
    }

    /// Sets (`Some`) or clears (`None`) `user`'s role on `project`, as
    /// `by` (JD-148 REQ-05). A global admin is an admin of every project,
    /// so is refused. Refused too when it would leave the project's owner
    /// below `admin` there (Q-57).
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::UserNotFound`],
    /// [`Error::Invalid`] for a removed user, a global admin and the owner
    /// rule, and database errors.
    pub fn set_project_role(
        &mut self,
        by: &str,
        project: &str,
        user: &str,
        role: Option<Role>,
    ) -> Result<ProjectRoleListing, Error> {
        let now = self.now();
        let tx = self.conn.transaction()?;
        let row = named(&tx, project)?;
        let target = live_user(&tx, user)?;
        if target.role == GlobalRole::Admin {
            return Err(Error::invalid(
                "user",
                format!(
                    "user {user} is a global admin, an admin of every project; a project role does not apply"
                ),
            ));
        }
        if row.owner_id.as_deref() == Some(target.id.as_str()) {
            refuse_owner_below_admin(&target, project, effective_role(target.role, role))?;
        }
        match role {
            Some(role) => db::set_project_role(&tx, &target.id, row.id, role, &now, by)?,
            None => {
                db::clear_project_role(&tx, &target.id, row.id)?;
            }
        }
        tx.commit()?;
        Ok(ProjectRoleListing {
            user: target.name,
            global: target.role,
            project_role: role,
            role: effective_role(target.role, role),
        })
    }

    /// The roles on `project` of every user who is not removed and not a
    /// global admin (JD-83 Q-56), by name.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`] and database errors.
    pub fn project_roles(&self, project: &str) -> Result<Vec<ProjectRoleListing>, Error> {
        let row = named(&self.conn, project)?;
        let set: BTreeMap<String, Role> = db::project_roles_on(&self.conn, row.id)?
            .into_iter()
            .collect();
        Ok(db::list_users(&self.conn)?
            .into_iter()
            .filter(|u| u.removed_at.is_none() && u.role != GlobalRole::Admin)
            .map(|u| {
                let project_role = set.get(&u.id).copied();
                ProjectRoleListing {
                    role: effective_role(u.role, project_role),
                    user: u.name,
                    global: u.role,
                    project_role,
                }
            })
            .collect())
    }

    /// The project of the document `id`, live or archived, by name; `None`
    /// for an ID that is not one or names no document. What a hidden
    /// project's documents are checked against (JD-148 REQ-03).
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn document_project(&self, id: &str) -> Result<Option<String>, Error> {
        let Ok(id) = id.parse::<crate::document::DocumentId>() else {
            return Ok(None);
        };
        Ok(db::get_document(&self.conn, &id.to_string())?.map(|row| row.project))
    }

    /// The name of the project `name_or_key` names, if any.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn project_name(&self, name_or_key: &str) -> Result<Option<String>, Error> {
        Ok(db::find_project(&self.conn, name_or_key)?.map(|row| row.name))
    }

    /// Refuses to disable or remove `user` when they are the last active
    /// global admin, or own a project.
    pub(super) fn refuse_losing(
        conn: &Connection,
        user: &UserRow,
        now: &str,
        what: &str,
    ) -> Result<(), Error> {
        refuse_last_admin(conn, user, now, "user", what)?;
        if let Some(project) = db::projects_owned_by(conn, &user.id)?.first() {
            return Err(Error::invalid(
                "user",
                format!(
                    "user {} owns project {project}; change the project's owner first",
                    user.name
                ),
            ));
        }
        Ok(())
    }

    /// Refuses to make `user` the owner of `project` unless they are an
    /// admin of it (Q-57).
    pub(super) fn refuse_owner_not_admin(
        conn: &Connection,
        user: &UserRow,
        project: &db::ProjectRow,
    ) -> Result<(), Error> {
        let role = effective_role(user.role, db::project_role(conn, &user.id, project.id)?);
        if role == Role::Admin {
            return Ok(());
        }
        Err(Error::invalid(
            "owner",
            format!(
                "user {} is not an admin of project {} (their role there is {role}); a project's owner must be one of its admins",
                user.name, project.name
            ),
        ))
    }
}

/// Whether `user` is an active global admin: a global admin who can sign
/// in now (enabled, not removed, with an authenticator and a usable
/// password).
fn active_admin(user: &UserRow, now: &str) -> bool {
    user.role == GlobalRole::Admin && user.totp_enrolled_at.is_some() && can_sign_in_now(user, now)
}

fn refuse_last_admin(
    conn: &Connection,
    user: &UserRow,
    now: &str,
    field: &'static str,
    what: &str,
) -> Result<(), Error> {
    if !active_admin(user, now) {
        return Ok(());
    }
    let others = db::list_users(conn)?
        .iter()
        .filter(|u| u.id != user.id && active_admin(u, now))
        .count();
    if others > 0 {
        return Ok(());
    }
    Err(Error::invalid(
        field,
        format!(
            "cannot {what} user {}, the last active global admin; make another user a global admin first",
            user.name
        ),
    ))
}

fn refuse_owner_below_admin(user: &UserRow, project: &str, after: Role) -> Result<(), Error> {
    if after == Role::Admin {
        return Ok(());
    }
    Err(Error::invalid(
        "role",
        format!(
            "user {} owns project {project}, so must stay its admin; change the project's owner first",
            user.name
        ),
    ))
}

fn named(conn: &Connection, project: &str) -> Result<db::ProjectRow, Error> {
    db::find_project(conn, project)?.ok_or_else(|| Error::ProjectNotFound(project.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_global_admin_is_admin_everywhere_whatever_a_project_role_says() {
        for project in [None, Some(Role::NoAccess), Some(Role::Reader)] {
            assert_eq!(effective_role(GlobalRole::Admin, project), Role::Admin);
        }
    }

    #[test]
    fn a_project_role_overrides_any_other_global_role_and_its_absence_keeps_it() {
        let globals = [GlobalRole::Writer, GlobalRole::Reader, GlobalRole::NoAccess];
        for global in globals {
            assert_eq!(effective_role(global, None), global.as_role());
            for role in Role::ALL {
                assert_eq!(effective_role(global, Some(role)), role, "{global} {role}");
            }
        }
    }

    #[test]
    fn each_capability_needs_its_least_role() {
        let table = [
            (Capability::Read, Role::Reader),
            (Capability::Comment, Role::CommentOnly),
            (Capability::Write, Role::Writer),
            (Capability::ManageProject, Role::Admin),
        ];
        for (capability, least) in table {
            for role in Role::ALL {
                let roles = Roles::new(GlobalRole::NoAccess, [("p".into(), role)], ["p".into()]);
                assert_eq!(
                    roles.allows("p", capability),
                    role >= least,
                    "{role} {capability:?}"
                );
                assert!(!roles.allows("p", Capability::ManageServer));
                assert!(roles.allows("p", Capability::Account));
            }
        }
    }

    #[test]
    fn roles_hide_no_access_projects_and_only_a_global_admin_manages_the_server() {
        let projects = || ["alpha".to_owned(), "beta".to_owned()];
        let reader = Roles::new(
            GlobalRole::Reader,
            [("beta".to_owned(), Role::NoAccess)],
            projects(),
        );
        assert!(reader.sees("alpha") && !reader.sees("beta"));
        assert_eq!(reader.visible().into_iter().collect::<Vec<_>>(), ["alpha"]);
        assert!(!reader.sees_all());
        assert!(reader.allows_anywhere(Capability::Read));
        assert!(!reader.allows_anywhere(Capability::Write));
        assert!(!reader.allows_anywhere(Capability::ManageServer));
        // An unknown project has the global role.
        assert_eq!(reader.on("gamma"), Role::Reader);

        let hidden = Roles::new(
            GlobalRole::NoAccess,
            [("alpha".to_owned(), Role::Admin)],
            projects(),
        );
        assert_eq!(hidden.visible().len(), 1);
        assert!(hidden.allows("alpha", Capability::ManageProject));
        assert!(hidden.allows_anywhere(Capability::ManageProject));
        assert!(!hidden.allows_anywhere(Capability::ManageServer));

        let admin = Roles::new(
            GlobalRole::Admin,
            [("beta".to_owned(), Role::NoAccess)],
            projects(),
        );
        assert!(admin.is_global_admin() && admin.sees_all());
        assert!(admin.allows("beta", Capability::ManageProject));
        assert!(admin.allows_anywhere(Capability::ManageServer));
        assert_eq!(admin.global(), GlobalRole::Admin);
        assert_eq!(Capability::Write.needs(), "the writer role or above");
        assert_eq!(Capability::Account.least_role(), None);
    }
}
