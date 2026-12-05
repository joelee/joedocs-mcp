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

/// Sets `mark` on `document_id` for `user_id` at `at`, or moves it to `at`
/// when it is set already, then keeps only the user's `keep` newest such
/// marks, the one just set always among them (JD-88: recently viewed).
/// Marks with the same time are ordered by document ID.
///
/// # Errors
///
/// Returns an error when a statement fails; nothing is changed then.
pub fn record_latest(
    conn: &Connection,
    user_id: &str,
    document_id: &str,
    mark: &str,
    at: &str,
    keep: u64,
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO user_marks (user_id, mark, document_id, set_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (user_id, mark, document_id) DO UPDATE SET set_at = excluded.set_at",
        params![user_id, mark, document_id, at],
    )?;
    tx.execute(
        "DELETE FROM user_marks WHERE user_id = ?1 AND mark = ?2 AND document_id NOT IN (
             SELECT document_id FROM user_marks WHERE user_id = ?1 AND mark = ?2
                 ORDER BY document_id = ?3 DESC, set_at DESC, document_id LIMIT ?4)",
        params![user_id, mark, document_id, keep],
    )?;
    tx.commit()
}

/// The live documents `user_id` has put `mark` on, most recently marked
/// first (by document ID within the same time), at most `limit`, of the
/// `projects` named, or of every project for `None`; the limit applies
/// after the project condition (JD-100 REQ-12). Marks on archived or
/// unknown documents are left out, and kept.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn marked_by(
    conn: &Connection,
    user_id: &str,
    mark: &str,
    projects: Option<&[String]>,
    limit: u64,
) -> rusqlite::Result<Vec<String>> {
    let within = match projects {
        None => String::new(),
        Some([]) => return Ok(Vec::new()),
        Some(names) => format!(" AND p.name IN ({})", vec!["?"; names.len()].join(", ")),
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT m.document_id FROM user_marks m JOIN documents d ON d.id = m.document_id
             JOIN projects p ON p.id = d.project_id
             WHERE m.user_id = ? AND m.mark = ? AND d.archived_at IS NULL{within}
             ORDER BY m.set_at DESC, m.document_id LIMIT ?"
    ))?;
    let limit = limit.to_string();
    let values = [user_id, mark]
        .into_iter()
        .chain(projects.unwrap_or_default().iter().map(String::as_str))
        .chain([limit.as_str()]);
    let ids = stmt.query_map(rusqlite::params_from_iter(values), |row| row.get(0))?;
    ids.collect()
}

/// How many live documents of `project` `user_id` has put `mark` on.
///
/// # Errors
///
/// Returns an error when the query fails.
pub fn count_marked_in(
    conn: &Connection,
    user_id: &str,
    mark: &str,
    project: &str,
) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM user_marks m JOIN documents d ON d.id = m.document_id
             JOIN projects p ON p.id = d.project_id
             WHERE m.user_id = ?1 AND m.mark = ?2 AND d.archived_at IS NULL AND p.name = ?3",
        params![user_id, mark, project],
        |row| row.get(0),
    )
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

    /// The `(document_id, set_at)` of `user_id`'s `mark` rows, newest
    /// first, every document counted live.
    fn rows(conn: &Connection, user_id: &str, mark: &str) -> Vec<(String, String)> {
        conn.prepare(
            "SELECT document_id, set_at FROM user_marks WHERE user_id = ?1 AND mark = ?2
                 ORDER BY set_at DESC, document_id",
        )
        .unwrap()
        .query_map(params![user_id, mark], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    #[test]
    fn a_latest_mark_moves_up_and_keeps_only_the_newest() {
        let conn = with_users(&["alice", "bob"]);
        set_mark(&conn, "alice", "JD-9", "starred", "t0").unwrap();
        set_mark(&conn, "bob", "JD-1", "viewed", "t0").unwrap();
        for (n, at) in (1..=6).zip(["t1", "t2", "t3", "t4", "t5", "t6"]) {
            record_latest(&conn, "alice", &format!("JD-{n}"), "viewed", at, 5).unwrap();
        }
        // The sixth dropped the oldest.
        let ids: Vec<String> = rows(&conn, "alice", "viewed")
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(ids, ["JD-6", "JD-5", "JD-4", "JD-3", "JD-2"]);
        // Opened again: one row, moved to the top.
        record_latest(&conn, "alice", "JD-3", "viewed", "t7", 5).unwrap();
        assert_eq!(
            rows(&conn, "alice", "viewed")[0],
            ("JD-3".to_owned(), "t7".to_owned())
        );
        assert_eq!(rows(&conn, "alice", "viewed").len(), 5);
        // Within one second the one just recorded is kept, and the order
        // is the document IDs'.
        for id in ["JD-20", "JD-21", "JD-22", "JD-23", "JD-24"] {
            record_latest(&conn, "alice", id, "viewed", "t8", 5).unwrap();
        }
        record_latest(&conn, "alice", "JD-30", "viewed", "t8", 5).unwrap();
        let ids: Vec<String> = rows(&conn, "alice", "viewed")
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert!(ids.contains(&"JD-30".to_owned()), "{ids:?}");
        assert_eq!(ids.len(), 5);
        // Other users and other marks are untouched; a star is not a view.
        assert_eq!(rows(&conn, "bob", "viewed").len(), 1);
        assert_eq!(rows(&conn, "alice", "starred").len(), 1);
        assert!(!has_mark(&conn, "alice", "JD-30", "starred").unwrap());
        let ids: Vec<String> = ["JD-30", "JD-9"].map(str::to_owned).to_vec();
        assert_eq!(
            marked_among(&conn, "alice", "starred", &ids).unwrap(),
            ["JD-9"]
        );
    }

    #[test]
    fn a_users_marked_documents_are_listed_newest_first_live_only() {
        let conn = with_users(&["alice"]);
        conn.execute_batch(
            "INSERT INTO projects (id, name, key, title, next_seq, created_at)
                 VALUES (1, 'p', 'P', 'P', 4, 't');",
        )
        .unwrap();
        for (n, archived) in [(1, false), (2, true), (3, false)] {
            conn.execute(
                "INSERT INTO documents (id, project_id, seq, type, title, status, path, revision,
                     created_at, created_by, updated_at, updated_by, client, content_sha256,
                     archived_at)
                 VALUES (?1, 1, ?2, 'notes', ?1, 'draft', ?1, 1, 't', 'k', 't', 'k', 'c', x'00', ?3)",
                params![format!("P-{n}"), n, archived.then_some("t")],
            )
            .unwrap();
        }
        for (id, at) in [("P-1", "t1"), ("P-2", "t2"), ("P-3", "t3"), ("P-9", "t4")] {
            set_mark(&conn, "alice", id, "starred", at).unwrap();
        }
        // Newest first; the archived and the unknown document left out.
        assert_eq!(
            marked_by(&conn, "alice", "starred", None, 10).unwrap(),
            ["P-3", "P-1"]
        );
        assert_eq!(
            marked_by(&conn, "alice", "starred", None, 1).unwrap(),
            ["P-3"]
        );
        assert_eq!(
            marked_by(&conn, "alice", "viewed", None, 10).unwrap(),
            Vec::<String>::new()
        );
    }
    #[test]
    fn marked_documents_of_some_projects_are_limited_after_the_project_condition() {
        let conn = with_users(&["alice"]);
        conn.execute_batch(
            "INSERT INTO projects (id, name, key, title, next_seq, created_at)
                 VALUES (1, 'in', 'I', 'I', 9, 't'), (2, 'out', 'O', 'O', 9, 't');",
        )
        .unwrap();
        for (id, project, n) in [("I-1", 1, 1), ("I-2", 1, 2), ("O-1", 2, 1), ("O-2", 2, 2)] {
            conn.execute(
                "INSERT INTO documents (id, project_id, seq, type, title, status, path, revision,
                     created_at, created_by, updated_at, updated_by, client, content_sha256)
                 VALUES (?1, ?2, ?3, 'notes', ?1, 'draft', ?1, 1, 't', 'k', 't', 'k', 'c', x'00')",
                params![id, project, n],
            )
            .unwrap();
        }
        // The stars outside are newer than those inside.
        for (id, at) in [("I-1", "t1"), ("I-2", "t2"), ("O-1", "t3"), ("O-2", "t4")] {
            set_mark(&conn, "alice", id, "starred", at).unwrap();
        }
        let inside = ["in".to_owned()];
        assert_eq!(
            marked_by(&conn, "alice", "starred", Some(&inside), 2).unwrap(),
            ["I-2", "I-1"]
        );
        assert_eq!(
            marked_by(&conn, "alice", "starred", None, 2).unwrap(),
            ["O-2", "O-1"]
        );
        assert_eq!(
            marked_by(&conn, "alice", "starred", Some(&[]), 2).unwrap(),
            Vec::<String>::new()
        );
    }
}
