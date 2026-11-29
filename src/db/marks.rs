//! Marks a signed-in user puts on documents (`user_marks`, JD-84): private
//! to the user, such as `starred`.

use rusqlite::{Connection, params};

/// Sets `mark` on `document_id` for `user_id`, at `at`; setting it again
/// changes nothing.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn set_mark(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
    mark: &str,
    at: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO user_marks (user_id, mark, document_id, set_at) VALUES (?1, ?2, ?3, ?4)",
        params![user_id, mark, document_id, at],
    )?;
    Ok(())
}

/// Clears `mark` on `document_id` for `user_id`.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_mark(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
    mark: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM user_marks WHERE user_id = ?1 AND mark = ?2 AND document_id = ?3",
        params![user_id, mark, document_id],
    )?;
    Ok(())
}

/// Whether `user_id` has put `mark` on `document_id`: one search of the
/// table's primary key.
const HAS_MARK: &str = "SELECT EXISTS (SELECT 1 FROM user_marks WHERE user_id = ?1 AND mark = ?2 AND document_id = ?3)";

/// Whether `user_id` has put `mark` on `document_id`.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn has_mark(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
    mark: &str,
) -> rusqlite::Result<bool> {
    conn.query_row(HAS_MARK, params![user_id, mark, document_id], |row| {
        row.get(0)
    })
}

/// Which of `document_ids` (a page of a listing) `user_id` has put `mark`
/// on, sorted.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn marked_among(
    conn: &Connection,
    user_id: &str,
    mark: &str,
    document_ids: &[String],
) -> rusqlite::Result<Vec<String>> {
    if document_ids.is_empty() {
        return Ok(Vec::new());
    }
    let places = vec!["?"; document_ids.len()].join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT document_id FROM user_marks WHERE user_id = ? AND mark = ? AND document_id IN ({places}) ORDER BY document_id"
    ))?;
    let values = [user_id, mark]
        .into_iter()
        .chain(document_ids.iter().map(String::as_str));
    let ids = stmt.query_map(rusqlite::params_from_iter(values), |row| row.get(0))?;
    ids.collect()
}

/// Clears every mark of `user_id`, as removing the user does.
///
/// # Errors
///
/// Returns an error when the statement fails.
pub fn clear_marks_of(conn: &Connection, user_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM user_marks WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_users(names: &[&str]) -> Connection {
        let conn = crate::db::open_in_memory().unwrap();
        for name in names {
            conn.execute(
                "INSERT INTO users (id, name, password_hash, created_at, updated_at)
                     VALUES (?1, ?1, 'x', 't', 't')",
                params![name],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn one_mark_is_looked_up_by_its_key() {
        let conn = with_users(&["alice", "bob"]);
        for n in 1..=50 {
            set_mark(&conn, "alice", &format!("JD-{n}"), "starred", "t").unwrap();
        }
        set_mark(&conn, "bob", "JD-51", "starred", "t").unwrap();
        set_mark(&conn, "alice", "JD-52", "other", "t").unwrap();
        assert!(has_mark(&conn, "alice", "JD-7", "starred").unwrap());
        assert!(!has_mark(&conn, "alice", "JD-51", "starred").unwrap());
        assert!(!has_mark(&conn, "alice", "JD-52", "starred").unwrap());
        assert!(has_mark(&conn, "bob", "JD-51", "starred").unwrap());
        assert!(!has_mark(&conn, "bob", "JD-7", "starred").unwrap());

        // A search of the primary key, not a scan of the user's marks.
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {HAS_MARK}"))
            .unwrap()
            .query_map(params!["alice", "starred", "JD-7"], |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let plan = plan.join("\n");
        assert!(
            plan.contains(
                "SEARCH user_marks USING PRIMARY KEY (user_id=? AND mark=? AND document_id=?)"
            ),
            "{plan}"
        );
        assert!(!plan.contains("SCAN user_marks"), "{plan}");
    }

    #[test]
    fn marks_among_some_documents_are_only_those_set() {
        let conn = with_users(&["alice", "bob"]);
        for id in ["JD-1", "JD-3", "JD-9"] {
            set_mark(&conn, "alice", id, "starred", "t").unwrap();
        }
        set_mark(&conn, "bob", "JD-2", "starred", "t").unwrap();
        let among = |ids: &[&str]| {
            let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
            marked_among(&conn, "alice", "starred", &ids).unwrap()
        };
        assert_eq!(among(&["JD-1", "JD-2", "JD-3", "JD-4"]), ["JD-1", "JD-3"]);
        assert_eq!(among(&["JD-2"]), Vec::<String>::new());
        assert_eq!(among(&[]), Vec::<String>::new());
    }
}
