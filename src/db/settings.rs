//! A signed-in user's web interface settings (`users.web_ui_config`,
//! migration 10, JD-100): one JSON object per user. 0.6.3 keeps project
//! sets in it, under `project_sets` (an object keyed by set ID, each
//! `{"name": ..., "projects": [...]}`) and `active_project_set` (a set ID,
//! absent for All Projects). 0.6.6 adds `theme_light` and `theme_dark`
//! (a theme's name each, absent for the server's default, JD-105).
//!
//! Every save is one `BEGIN IMMEDIATE` transaction that reads the row,
//! checks its limits against the row as it is, and changes one path with
//! `json_set` or `json_remove`. So two saves never lose each other's
//! change, a limit holds when two saves race, and keys this build does not
//! know (a later release's `theme`) are kept. The field is never logged.

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use serde_json::{Map, Value};

/// The most project sets a user can have.
pub const MAX_PROJECT_SETS: usize = 20;

/// The most bytes the whole field can take.
pub const MAX_WEB_UI_CONFIG_BYTES: i64 = 16 * 1024;

/// Why a settings save was refused; nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetRefusal {
    /// The user already has [`MAX_PROJECT_SETS`] sets.
    TooManySets,
    /// Another of the user's sets has this name, in any case.
    NameTaken,
    /// The user has no set with this ID.
    NoSuchSet,
    /// The new set's ID is already one of the user's (pick another).
    IdTaken,
    /// No project has this name.
    UnknownProject(String),
    /// The field would be over [`MAX_WEB_UI_CONFIG_BYTES`].
    TooLarge,
    /// The field is not a JSON object, so no path can be saved in it.
    Unreadable,
    /// No user has this ID.
    NoSuchUser,
}

/// The outcome of a save: `Ok` with what it gives, or the refusal.
pub type Saved<T> = Result<T, SetRefusal>;

/// Whether `id` has the form the server gives a set's ID: `s` and 12
/// lower-case hex characters. Only such an ID is ever put in a JSON path.
#[must_use]
pub fn is_set_id(id: &str) -> bool {
    id.len() == 13
        && id.starts_with('s')
        && id[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The user's field as stored, or `None` for no such user.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn web_ui_config(conn: &Connection, user_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT web_ui_config FROM users WHERE id = ?1",
        [user_id],
        |row| row.get(0),
    )
    .optional()
}

/// Empties the user's field (a removed user keeps no settings).
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_web_ui_config(conn: &Connection, user_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET web_ui_config = '{}' WHERE id = ?1",
        [user_id],
    )?;
    Ok(())
}

/// Adds the set `id` named `name` with `projects`. The caller checks the
/// name's form; this checks the limits, the name against the user's other
/// sets, and that every project exists.
///
/// # Errors
///
/// Returns database errors; a refusal is the inner `Err`.
pub fn create_project_set(
    conn: &mut Connection,
    user_id: &str,
    id: &str,
    name: &str,
    projects: &[String],
) -> rusqlite::Result<Saved<()>> {
    save_set(conn, user_id, id, name, projects, true, &|_| true)
}

/// Renames the set `id` and replaces its projects, as
/// [`create_project_set`] checks them.
///
/// # Errors
///
/// Returns database errors; a refusal is the inner `Err`.
pub fn update_project_set(
    conn: &mut Connection,
    user_id: &str,
    id: &str,
    name: &str,
    projects: &[String],
) -> rusqlite::Result<Saved<()>> {
    save_set(conn, user_id, id, name, projects, false, &|_| true)
}

/// [`create_project_set`] (`creating`) or [`update_project_set`], where a
/// project `sees` says the person may not see is refused as an unknown one,
/// at the same point and with the same refusal (JD-148 AMD01-REQ-04).
///
/// # Errors
///
/// Returns database errors; a refusal is the inner `Err`.
pub fn save_seen_project_set(
    conn: &mut Connection,
    user_id: &str,
    id: &str,
    name: &str,
    projects: &[String],
    creating: bool,
    sees: &dyn Fn(&str) -> bool,
) -> rusqlite::Result<Saved<()>> {
    save_set(conn, user_id, id, name, projects, creating, sees)
}

/// Deletes the set `id`; when it is the active set, `active_project_set`
/// goes in the same write (All Projects becomes active). Gives whether it
/// was active.
///
/// # Errors
///
/// Returns database errors; a refusal is the inner `Err`.
pub fn delete_project_set(
    conn: &mut Connection,
    user_id: &str,
    id: &str,
) -> rusqlite::Result<Saved<bool>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let config = match read_object(&tx, user_id)? {
        Ok(config) => config,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if !is_set_id(id) || !sets_of(&config).is_some_and(|sets| sets.contains_key(id)) {
        return Ok(Err(SetRefusal::NoSuchSet));
    }
    let active = config.get("active_project_set").and_then(Value::as_str) == Some(id);
    let path = set_path(id);
    if active {
        tx.execute(
            "UPDATE users SET web_ui_config = json_remove(web_ui_config, ?2, '$.active_project_set') WHERE id = ?1",
            params![user_id, path],
        )?;
    } else {
        tx.execute(
            "UPDATE users SET web_ui_config = json_remove(web_ui_config, ?2) WHERE id = ?1",
            params![user_id, path],
        )?;
    }
    tx.commit()?;
    Ok(Ok(active))
}

/// Makes the set `id` active, or All Projects for `None` (the key is
/// removed). A set that is not the user's is refused.
///
/// # Errors
///
/// Returns database errors; a refusal is the inner `Err`.
pub fn set_active_project_set(
    conn: &mut Connection,
    user_id: &str,
    id: Option<&str>,
) -> rusqlite::Result<Saved<()>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let config = match read_object(&tx, user_id)? {
        Ok(config) => config,
        Err(refusal) => return Ok(Err(refusal)),
    };
    match id {
        Some(id) => {
            if !is_set_id(id) || !sets_of(&config).is_some_and(|sets| sets.contains_key(id)) {
                return Ok(Err(SetRefusal::NoSuchSet));
            }
            tx.execute(
                "UPDATE users SET web_ui_config = json_set(web_ui_config, '$.active_project_set', ?2) WHERE id = ?1",
                params![user_id, id],
            )?;
            if let Err(refusal) = within_limit(&tx, user_id)? {
                return Ok(Err(refusal));
            }
        }
        None => {
            tx.execute(
                "UPDATE users SET web_ui_config = json_remove(web_ui_config, '$.active_project_set') WHERE id = ?1",
                [user_id],
            )?;
        }
    }
    tx.commit()?;
    Ok(Ok(()))
}

/// Saves the user's two themes in one transaction: each key set to its
/// name with `json_set`, or removed with `json_remove` for `None` (the
/// server's default). The names are the caller's to check.
///
/// # Errors
///
/// Returns database errors; a refusal is the inner `Err`.
pub fn set_themes(
    conn: &mut Connection,
    user_id: &str,
    light: Option<&str>,
    dark: Option<&str>,
) -> rusqlite::Result<Saved<()>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Err(refusal) = read_object(&tx, user_id)? {
        return Ok(Err(refusal));
    }
    for (path, name) in [("$.theme_light", light), ("$.theme_dark", dark)] {
        match name {
            Some(name) => tx.execute(
                "UPDATE users SET web_ui_config = json_set(web_ui_config, ?2, ?3) WHERE id = ?1",
                params![user_id, path, name],
            )?,
            None => tx.execute(
                "UPDATE users SET web_ui_config = json_remove(web_ui_config, ?2) WHERE id = ?1",
                params![user_id, path],
            )?,
        };
    }
    if let Err(refusal) = within_limit(&tx, user_id)? {
        return Ok(Err(refusal));
    }
    tx.commit()?;
    Ok(Ok(()))
}

fn save_set(
    conn: &mut Connection,
    user_id: &str,
    id: &str,
    name: &str,
    projects: &[String],
    creating: bool,
    visible: &dyn Fn(&str) -> bool,
) -> rusqlite::Result<Saved<()>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let config = match read_object(&tx, user_id)? {
        Ok(config) => config,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let sets = sets_of(&config);
    let exists = is_set_id(id) && sets.is_some_and(|sets| sets.contains_key(id));
    if creating && exists {
        return Ok(Err(SetRefusal::IdTaken));
    }
    if !creating && !exists {
        return Ok(Err(SetRefusal::NoSuchSet));
    }
    if !is_set_id(id) {
        return Ok(Err(SetRefusal::NoSuchSet));
    }
    if creating && sets.map_or(0, Map::len) >= MAX_PROJECT_SETS {
        return Ok(Err(SetRefusal::TooManySets));
    }
    let wanted = name.to_lowercase();
    let taken = sets.is_some_and(|sets| {
        sets.iter().any(|(other, set)| {
            other != id
                && set
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.to_lowercase() == wanted)
        })
    });
    if taken {
        return Ok(Err(SetRefusal::NameTaken));
    }
    for project in projects {
        let known: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE name = ?1)",
            [project],
            |row| row.get(0),
        )?;
        if !known || !visible(project) {
            return Ok(Err(SetRefusal::UnknownProject(project.clone())));
        }
    }
    if sets.is_none() {
        // Missing, or a wrong shape, which reads as no sets: start it.
        tx.execute(
            "UPDATE users SET web_ui_config = json_set(web_ui_config, '$.project_sets', json('{}')) WHERE id = ?1",
            [user_id],
        )?;
    }
    let value = serde_json::json!({ "name": name, "projects": projects }).to_string();
    tx.execute(
        "UPDATE users SET web_ui_config = json_set(web_ui_config, ?2, json(?3)) WHERE id = ?1",
        params![user_id, set_path(id), value],
    )?;
    if let Err(refusal) = within_limit(&tx, user_id)? {
        return Ok(Err(refusal));
    }
    tx.commit()?;
    Ok(Ok(()))
}

/// The JSON path of the set `id`, quoted (an ID is checked by
/// [`is_set_id`] before it gets here).
fn set_path(id: &str) -> String {
    format!("$.project_sets.\"{id}\"")
}

fn read_object(conn: &Connection, user_id: &str) -> rusqlite::Result<Saved<Map<String, Value>>> {
    let Some(text) = web_ui_config(conn, user_id)? else {
        return Ok(Err(SetRefusal::NoSuchUser));
    };
    Ok(match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(config)) => Ok(config),
        _ => Err(SetRefusal::Unreadable),
    })
}

fn sets_of(config: &Map<String, Value>) -> Option<&Map<String, Value>> {
    config.get("project_sets").and_then(Value::as_object)
}

fn within_limit(conn: &Connection, user_id: &str) -> rusqlite::Result<Saved<()>> {
    let bytes: i64 = conn.query_row(
        "SELECT length(CAST(web_ui_config AS BLOB)) FROM users WHERE id = ?1",
        [user_id],
        |row| row.get(0),
    )?;
    Ok(if bytes > MAX_WEB_UI_CONFIG_BYTES {
        Err(SetRefusal::TooLarge)
    } else {
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "s000000000001";
    const B: &str = "s000000000002";

    fn database(dir: &tempfile::TempDir) -> Connection {
        let conn = super::super::open(&dir.path().join("joedocs.db")).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (name, key, title, created_at) VALUES
                 ('alpha', 'AL', 'Alpha', 't'), ('beta', 'BE', 'Beta', 't');
             INSERT INTO users (id, name, password_hash, created_at, updated_at)
                 VALUES ('u1', 'alice', 'x', 't', 't');",
        )
        .unwrap();
        conn
    }

    fn config(conn: &Connection) -> Value {
        serde_json::from_str(&web_ui_config(conn, "u1").unwrap().unwrap()).unwrap()
    }

    fn names(projects: &[&str]) -> Vec<String> {
        projects.iter().map(|p| (*p).to_owned()).collect()
    }

    fn id(n: usize) -> String {
        format!("s{n:012x}")
    }

    #[test]
    fn a_new_user_has_an_empty_object() {
        let dir = tempfile::tempdir().unwrap();
        let conn = database(&dir);
        assert_eq!(web_ui_config(&conn, "u1").unwrap().as_deref(), Some("{}"));
        assert_eq!(web_ui_config(&conn, "nobody").unwrap(), None);
    }

    #[test]
    fn the_field_refuses_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        let conn = database(&dir);
        let error = conn
            .execute(
                "UPDATE users SET web_ui_config = 'not json' WHERE id = 'u1'",
                [],
            )
            .unwrap_err();
        assert!(error.to_string().contains("CHECK"), "{error}");
    }

    #[test]
    fn set_ids_have_one_form() {
        assert!(is_set_id(A));
        assert!(!is_set_id("s00000000000"));
        assert!(!is_set_id("t000000000001"));
        assert!(!is_set_id("s00000000000G"));
        assert!(!is_set_id("s0000000000\"1"));
    }

    #[test]
    fn a_saved_set_is_kept_beside_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        conn.execute(
            "UPDATE users SET web_ui_config = '{\"theme\":\"dark\"}' WHERE id = 'u1'",
            [],
        )
        .unwrap();
        create_project_set(&mut conn, "u1", A, "Work", &names(&["alpha"]))
            .unwrap()
            .unwrap();
        set_active_project_set(&mut conn, "u1", Some(A))
            .unwrap()
            .unwrap();
        update_project_set(&mut conn, "u1", A, "Office", &names(&["alpha", "beta"]))
            .unwrap()
            .unwrap();
        create_project_set(&mut conn, "u1", B, "Home", &[])
            .unwrap()
            .unwrap();
        delete_project_set(&mut conn, "u1", B).unwrap().unwrap();
        assert_eq!(
            config(&conn),
            serde_json::json!({
                "theme": "dark",
                "project_sets": {A: {"name": "Office", "projects": ["alpha", "beta"]}},
                "active_project_set": A,
            })
        );
    }

    #[test]
    fn a_wrong_shaped_sets_key_is_started_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        conn.execute(
            "UPDATE users SET web_ui_config = '{\"project_sets\":\"x\"}' WHERE id = 'u1'",
            [],
        )
        .unwrap();
        create_project_set(&mut conn, "u1", A, "Work", &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            config(&conn)["project_sets"][A]["name"],
            serde_json::json!("Work")
        );
    }

    #[test]
    fn a_field_that_is_not_an_object_refuses_saves() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        conn.execute("UPDATE users SET web_ui_config = '[]' WHERE id = 'u1'", [])
            .unwrap();
        assert_eq!(
            create_project_set(&mut conn, "u1", A, "Work", &[]).unwrap(),
            Err(SetRefusal::Unreadable)
        );
        assert_eq!(
            set_active_project_set(&mut conn, "nobody", None).unwrap(),
            Err(SetRefusal::NoSuchUser)
        );
    }

    #[test]
    fn deleting_the_active_set_removes_the_active_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        create_project_set(&mut conn, "u1", A, "Work", &[])
            .unwrap()
            .unwrap();
        create_project_set(&mut conn, "u1", B, "Home", &[])
            .unwrap()
            .unwrap();
        set_active_project_set(&mut conn, "u1", Some(B))
            .unwrap()
            .unwrap();
        assert_eq!(delete_project_set(&mut conn, "u1", A).unwrap(), Ok(false));
        assert_eq!(config(&conn)["active_project_set"], serde_json::json!(B));
        assert_eq!(delete_project_set(&mut conn, "u1", B).unwrap(), Ok(true));
        assert_eq!(config(&conn), serde_json::json!({"project_sets": {}}));
        set_active_project_set(&mut conn, "u1", None)
            .unwrap()
            .unwrap();
    }

    #[test]
    fn each_limit_refuses_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        create_project_set(&mut conn, "u1", A, "Work", &names(&["alpha"]))
            .unwrap()
            .unwrap();
        let before = web_ui_config(&conn, "u1").unwrap();
        let refused = [
            create_project_set(&mut conn, "u1", B, "WORK", &[]).unwrap(),
            create_project_set(&mut conn, "u1", A, "Other", &[]).unwrap(),
            create_project_set(&mut conn, "u1", B, "Other", &names(&["gamma"])).unwrap(),
            create_project_set(&mut conn, "u1", "bad", "Other", &[]).unwrap(),
            update_project_set(&mut conn, "u1", B, "Other", &[]).unwrap(),
            set_active_project_set(&mut conn, "u1", Some(B)).unwrap(),
            set_active_project_set(&mut conn, "u1", Some("$.x")).unwrap(),
        ];
        assert_eq!(
            refused,
            [
                Err(SetRefusal::NameTaken),
                Err(SetRefusal::IdTaken),
                Err(SetRefusal::UnknownProject("gamma".into())),
                Err(SetRefusal::NoSuchSet),
                Err(SetRefusal::NoSuchSet),
                Err(SetRefusal::NoSuchSet),
                Err(SetRefusal::NoSuchSet),
            ]
        );
        assert_eq!(
            delete_project_set(&mut conn, "u1", B).unwrap(),
            Err(SetRefusal::NoSuchSet)
        );
        // Renaming a set to its own name in another case is not a clash.
        update_project_set(&mut conn, "u1", A, "WORK", &[])
            .unwrap()
            .unwrap();
        assert_ne!(web_ui_config(&conn, "u1").unwrap(), before);
    }

    #[test]
    fn the_twenty_first_set_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        for n in 0..MAX_PROJECT_SETS {
            create_project_set(&mut conn, "u1", &id(n), &format!("Set {n}"), &[])
                .unwrap()
                .unwrap();
        }
        let before = web_ui_config(&conn, "u1").unwrap();
        assert_eq!(
            create_project_set(&mut conn, "u1", &id(99), "One more", &[]).unwrap(),
            Err(SetRefusal::TooManySets)
        );
        assert_eq!(web_ui_config(&conn, "u1").unwrap(), before);
    }

    #[test]
    fn a_save_over_the_size_limit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        let padding = "x".repeat(16 * 1024);
        conn.execute(
            "UPDATE users SET web_ui_config = json_object('note', ?1) WHERE id = 'u1'",
            [&padding[..16 * 1024 - 40]],
        )
        .unwrap();
        let before = web_ui_config(&conn, "u1").unwrap();
        assert_eq!(
            create_project_set(&mut conn, "u1", A, "Work", &names(&["alpha"])).unwrap(),
            Err(SetRefusal::TooLarge)
        );
        assert_eq!(web_ui_config(&conn, "u1").unwrap(), before);
    }

    #[test]
    fn two_adds_at_the_limit_at_once_leave_at_most_twenty() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        for n in 0..MAX_PROJECT_SETS - 1 {
            create_project_set(&mut conn, "u1", &id(n), &format!("Set {n}"), &[])
                .unwrap()
                .unwrap();
        }
        let path = dir.path().join("joedocs.db");
        let racers: Vec<_> = [100, 101]
            .into_iter()
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut conn = super::super::open(&path).unwrap();
                    create_project_set(&mut conn, "u1", &id(n), &format!("Race {n}"), &[]).unwrap()
                })
            })
            .collect();
        let results: Vec<_> = racers.into_iter().map(|r| r.join().unwrap()).collect();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(results.contains(&Err(SetRefusal::TooManySets)));
        let sets = config(&conn)["project_sets"].as_object().unwrap().len();
        assert_eq!(sets, MAX_PROJECT_SETS);
    }

    #[test]
    fn a_switch_to_a_set_deleted_in_another_connection_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = database(&dir);
        let mut second = super::super::open(&dir.path().join("joedocs.db")).unwrap();
        create_project_set(&mut first, "u1", A, "Work", &[])
            .unwrap()
            .unwrap();
        delete_project_set(&mut second, "u1", A).unwrap().unwrap();
        assert_eq!(
            set_active_project_set(&mut first, "u1", Some(A)).unwrap(),
            Err(SetRefusal::NoSuchSet)
        );
        assert!(config(&first).get("active_project_set").is_none());
    }

    #[test]
    fn two_saves_of_different_paths_keep_both() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = database(&dir);
        let mut second = super::super::open(&dir.path().join("joedocs.db")).unwrap();
        create_project_set(&mut first, "u1", A, "Work", &[])
            .unwrap()
            .unwrap();
        create_project_set(&mut second, "u1", B, "Home", &[])
            .unwrap()
            .unwrap();
        set_active_project_set(&mut first, "u1", Some(B))
            .unwrap()
            .unwrap();
        let sets = config(&second);
        assert_eq!(sets["project_sets"].as_object().unwrap().len(), 2);
        assert_eq!(sets["active_project_set"], serde_json::json!(B));
    }

    #[test]
    fn clearing_empties_the_field() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = database(&dir);
        create_project_set(&mut conn, "u1", A, "Work", &[])
            .unwrap()
            .unwrap();
        clear_web_ui_config(&conn, "u1").unwrap();
        assert_eq!(web_ui_config(&conn, "u1").unwrap().as_deref(), Some("{}"));
    }
}
