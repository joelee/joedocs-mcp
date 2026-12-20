//! Roles for people (migration 17, JD-148 REQ-01): each user's global role
//! (`users.role`) and their project roles (`project_roles`), with the
//! names they are stored under. What a role allows is decided in
//! `crate::store`'s `roles` module.

use rusqlite::{Connection, OptionalExtension as _, params};

/// A user's role on every project (JD-83 Q-54).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GlobalRole {
    /// Sees nothing.
    NoAccess,
    /// Reads every project.
    Reader,
    /// Writes documents in every project.
    Writer,
    /// Administers the server and every project.
    Admin,
}

/// A role on one project: a project role, or the role a person has there
/// (JD-83 Q-54). Ordered from least to most.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The project is hidden.
    NoAccess,
    /// Reads the project's documents.
    Reader,
    /// Reads, and comments.
    CommentOnly,
    /// Writes the project's documents.
    Writer,
    /// Administers the project.
    Admin,
}

impl GlobalRole {
    /// Every global role, from most to least.
    pub const ALL: [Self; 4] = [Self::Admin, Self::Writer, Self::Reader, Self::NoAccess];

    /// The stored name, also used on the command line and in the admin API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Writer => "writer",
            Self::Reader => "reader",
            Self::NoAccess => "no_access",
        }
    }

    /// The role it gives on a project that sets none.
    #[must_use]
    pub fn as_role(self) -> Role {
        match self {
            Self::Admin => Role::Admin,
            Self::Writer => Role::Writer,
            Self::Reader => Role::Reader,
            Self::NoAccess => Role::NoAccess,
        }
    }
}

impl Role {
    /// Every project role, from most to least.
    pub const ALL: [Self; 5] = [
        Self::Admin,
        Self::Writer,
        Self::CommentOnly,
        Self::Reader,
        Self::NoAccess,
    ];

    /// The stored name, also used on the command line and in the admin API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Writer => "writer",
            Self::CommentOnly => "comment_only",
            Self::Reader => "reader",
            Self::NoAccess => "no_access",
        }
    }
}

impl std::fmt::Display for GlobalRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for GlobalRole {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == text)
            .ok_or_else(|| {
                format!("\"{text}\" is not a global role: use admin, writer, reader or no_access")
            })
    }
}

impl std::str::FromStr for Role {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == text)
            .ok_or_else(|| {
                format!(
                    "\"{text}\" is not a project role: use admin, writer, comment_only, reader or no_access"
                )
            })
    }
}

/// Reads a stored global role. An unknown name (which the table's check
/// refuses) reads as `no_access`, the least.
pub(crate) fn global_role_from(text: &str) -> GlobalRole {
    text.parse().unwrap_or(GlobalRole::NoAccess)
}

fn role_from(text: &str) -> Role {
    text.parse().unwrap_or(Role::NoAccess)
}

/// Sets the global role of the user with ID `user_id`.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_user_role(
    conn: &Connection,
    user_id: &str,
    role: GlobalRole,
    at: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET role = ?2, updated_at = ?3 WHERE id = ?1",
        params![user_id, role.as_str(), at],
    )?;
    Ok(())
}

/// Sets (or replaces) a user's role on the project with row ID
/// `project_id`, recording when and by whom.
///
/// # Errors
///
/// Returns an error when the user or project does not exist or the
/// statement fails.
pub fn set_project_role(
    conn: &Connection,
    user_id: &str,
    project_id: i64,
    role: Role,
    at: &str,
    by: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO project_roles (user_id, project_id, role, set_at, set_by)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (user_id, project_id) DO UPDATE SET role = ?3, set_at = ?4, set_by = ?5",
        params![user_id, project_id, role.as_str(), at, by],
    )?;
    Ok(())
}

/// Clears a user's role on a project; whether there was one.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_project_role(
    conn: &Connection,
    user_id: &str,
    project_id: i64,
) -> rusqlite::Result<bool> {
    let cleared = conn.execute(
        "DELETE FROM project_roles WHERE user_id = ?1 AND project_id = ?2",
        params![user_id, project_id],
    )?;
    Ok(cleared > 0)
}

/// Deletes every project role of the user with ID `user_id`. Gives how
/// many there were.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_project_roles_of(conn: &Connection, user_id: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM project_roles WHERE user_id = ?1", [user_id])
}

/// A user's role on one project, if one is set.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn project_role(
    conn: &Connection,
    user_id: &str,
    project_id: i64,
) -> rusqlite::Result<Option<Role>> {
    conn.query_row(
        "SELECT role FROM project_roles WHERE user_id = ?1 AND project_id = ?2",
        params![user_id, project_id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map(|role| role.as_deref().map(role_from))
}

/// The project roles set on the project with row ID `project_id`, as
/// (user ID, role) pairs.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn project_roles_on(
    conn: &Connection,
    project_id: i64,
) -> rusqlite::Result<Vec<(String, Role)>> {
    let mut stmt = conn.prepare("SELECT user_id, role FROM project_roles WHERE project_id = ?1")?;
    stmt.query_map([project_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            role_from(&row.get::<_, String>(1)?),
        ))
    })?
    .collect()
}

/// The project roles of the user with ID `user_id`, as (project name,
/// role) pairs.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn project_roles_of(conn: &Connection, user_id: &str) -> rusqlite::Result<Vec<(String, Role)>> {
    let mut stmt = conn.prepare(
        "SELECT p.name, r.role FROM project_roles r JOIN projects p ON p.id = r.project_id
         WHERE r.user_id = ?1 ORDER BY p.name",
    )?;
    stmt.query_map([user_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            role_from(&row.get::<_, String>(1)?),
        ))
    })?
    .collect()
}

/// The names of the projects the user with ID `user_id` owns.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn projects_owned_by(conn: &Connection, user_id: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM projects WHERE owner_id = ?1 ORDER BY name")?;
    stmt.query_map([user_id], |row| row.get(0))?.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_names_round_trip_and_unknown_names_are_refused() {
        for role in GlobalRole::ALL {
            assert_eq!(role.as_str().parse::<GlobalRole>(), Ok(role));
            assert_eq!(role.to_string(), role.as_str());
        }
        for role in Role::ALL {
            assert_eq!(role.as_str().parse::<Role>(), Ok(role));
            assert_eq!(role.to_string(), role.as_str());
        }
        assert!("comment_only".parse::<GlobalRole>().is_err());
        assert!(
            "Admin"
                .parse::<Role>()
                .unwrap_err()
                .contains("comment_only")
        );
        assert_eq!(global_role_from("??"), GlobalRole::NoAccess);
        assert_eq!(role_from("??"), Role::NoAccess);
        assert_eq!(GlobalRole::Writer.as_role(), Role::Writer);
        assert_eq!(
            serde_json::to_string(&Role::CommentOnly).unwrap(),
            "\"comment_only\""
        );
    }

    #[test]
    fn project_roles_are_set_replaced_listed_and_cleared() {
        let conn = super::super::open_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, key, title, created_at)
                 VALUES (1, 'alpha', 'A', 'A', 't'), (2, 'beta', 'B', 'B', 't');
             INSERT INTO users (id, name, password_hash, created_at, updated_at)
                 VALUES ('u1', 'alice', 'phc', 't', 't');",
        )
        .unwrap();
        assert_eq!(project_role(&conn, "u1", 1).unwrap(), None);
        set_project_role(&conn, "u1", 1, Role::Reader, "t1", "root").unwrap();
        set_project_role(&conn, "u1", 1, Role::CommentOnly, "t2", "root").unwrap();
        set_project_role(&conn, "u1", 2, Role::NoAccess, "t2", "root").unwrap();
        assert_eq!(
            project_role(&conn, "u1", 1).unwrap(),
            Some(Role::CommentOnly)
        );
        assert_eq!(
            project_roles_on(&conn, 2).unwrap(),
            [("u1".to_owned(), Role::NoAccess)]
        );
        assert_eq!(
            project_roles_of(&conn, "u1").unwrap(),
            [
                ("alpha".to_owned(), Role::CommentOnly),
                ("beta".to_owned(), Role::NoAccess)
            ]
        );
        assert!(clear_project_role(&conn, "u1", 1).unwrap());
        assert!(!clear_project_role(&conn, "u1", 1).unwrap());
        assert!(set_project_role(&conn, "nobody", 1, Role::Reader, "t", "x").is_err());
        set_user_role(&conn, "u1", GlobalRole::Writer, "t3").unwrap();
        let role: String = conn
            .query_row("SELECT role FROM users WHERE id = 'u1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(role, "writer");
        conn.execute("UPDATE projects SET owner_id = 'u1' WHERE id = 2", [])
            .unwrap();
        assert_eq!(projects_owned_by(&conn, "u1").unwrap(), ["beta"]);
    }
}
