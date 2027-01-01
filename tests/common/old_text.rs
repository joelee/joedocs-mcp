//! Texts that a `JoeDocs` which checked no markers wrote (JD-179 D-06).

use std::path::Path;

/// Gives the main file and the file `item` of the note "Note" of project
/// `joedocs` the text `body`, in the store under `root`.
pub fn put_in_vault(root: &Path, body: &str) -> super::TestResult<()> {
    let conn = joedocs::db::open(&root.join("state/joedocs.db"))?;
    for (path, sql) in [
        (
            "Note.md",
            "UPDATE documents SET content_sha256 = ?1 WHERE title = 'Note'",
        ),
        (
            "item.md",
            "UPDATE document_files SET content_sha256 = ?1 WHERE path = 'item'",
        ),
    ] {
        let path = root.join("vault/joedocs/notes/Note").join(path);
        let text = std::fs::read_to_string(&path)?;
        let head = text.rfind("\n---\n").ok_or("no front matter")? + "\n---\n".len();
        let text = format!("{}{body}", &text[..head]);
        std::fs::write(&path, &text)?;
        let sum = <sha2::Sha256 as sha2::Digest>::digest(text.as_bytes()).to_vec();
        assert_eq!(conn.execute(sql, [sum])?, 1, "{sql}");
    }
    Ok(())
}
