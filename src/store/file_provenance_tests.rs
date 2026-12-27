//! Store tests of sub-file provenance (JD-152; JD-153 REQ-11, D-03,
//! D-12): every write that creates or changes a sub-file writes the main
//! file's provenance keys, server-owned, after `document`, `revision` and
//! `updated`; a file written before them still reads, reindexes and
//! checks, and gains them at its next change; clients cannot set them;
//! search filters on them find sub-files.

use super::super::*;
use super::{Fixture, actor, fields, fixture, git_for, new_doc, read};
use crate::clock::format_timestamp;
use crate::config::FrontMatterKeys;
use crate::document::front_matter::{self, Fields};
use serde_json::{Value, json};

/// The server's keys of a sub-file, in the order they are written.
const ORDER: [&str; 9] = [
    "document",
    "revision",
    "updated",
    "created",
    "created_by",
    "created_by_key",
    "updated_by",
    "updated_by_key",
    "client",
];

fn now(fx: &Fixture) -> String {
    format_timestamp(fx.clock.now())
}

fn keyed(name: &str, client: &str, key: &str) -> Actor {
    Actor::new(name, client).with_key(key)
}

/// A signed-in user's write in the web interface: no API key.
fn web() -> Actor {
    Actor::new("alice", "joedocs-web")
}

/// `file`'s front matter in document `id`, in order.
fn file_keys(fx: &Fixture, id: &str, file: &str) -> Fields {
    let main = fx.store.get(id, None).unwrap().document.path;
    let (folder, _) = main.rsplit_once('/').unwrap();
    let text = read(fx, &format!("{folder}/{file}.md"));
    front_matter::parse(&text).unwrap().fields
}

/// What a write is expected to leave in a sub-file's server keys.
struct Stamp<'a> {
    created: &'a str,
    created_by: &'a str,
    created_by_key: Option<&'a str>,
    updated: &'a str,
    updated_by: &'a str,
    updated_by_key: Option<&'a str>,
    client: &'a str,
}

/// Checks `file`'s server keys against `stamp`, in [`ORDER`] and before
/// every key of its own, and returns its own keys.
fn stamped(fx: &Fixture, id: &str, file: &str, stamp: &Stamp<'_>) -> Vec<String> {
    let keys = file_keys(fx, id, file);
    let revision = fx.store.get(id, None).unwrap().document.revision;
    let mut want: Vec<(&str, Value)> = vec![
        ("document", json!(id)),
        ("revision", json!(revision)),
        ("updated", json!(stamp.updated)),
        ("created", json!(stamp.created)),
        ("created_by", json!(stamp.created_by)),
    ];
    if let Some(key) = stamp.created_by_key {
        want.push(("created_by_key", json!(key)));
    }
    want.push(("updated_by", json!(stamp.updated_by)));
    if let Some(key) = stamp.updated_by_key {
        want.push(("updated_by_key", json!(key)));
    }
    want.push(("client", json!(stamp.client)));
    let got: Vec<(&str, Value)> = keys
        .iter()
        .take(want.len())
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    assert_eq!(got, want, "{file} of {id}: {keys:?}");
    let own: Vec<String> = keys.keys().skip(want.len()).cloned().collect();
    assert!(
        own.iter().all(|k| !ORDER.contains(&k.as_str())),
        "a server key after the file's own: {own:?}"
    );
    own
}

fn new_file(id: &str, file: &str, front_matter: Value) -> NewFile {
    NewFile {
        document_id: id.into(),
        file: file.into(),
        content: format!("{file} body\n"),
        front_matter: fields(front_matter),
        expected_revision: None,
        summary: None,
    }
}

#[test]
fn a_new_sub_file_carries_the_main_files_provenance_keys() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .create_file(
            &keyed("desktop", "codex", "k-desk"),
            &new_file(&made.id, "notes", json!({"x_note": "n", "tags": ["a"]})),
        )
        .unwrap();
    let own = stamped(
        &fx,
        &made.id,
        "notes",
        &Stamp {
            created: &at,
            created_by: "desktop",
            created_by_key: Some("k-desk"),
            updated: &at,
            updated_by: "desktop",
            updated_by_key: Some("k-desk"),
            client: "codex",
        },
    );
    assert_eq!(own, ["tags", "x_note"]);
}

/// A document with a sub-file `notes` that `laptop` created with its key:
/// its ID, the creation time and the revision that created it.
fn notes_by_laptop(fx: &mut Fixture) -> (String, String, u64) {
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let created = now(fx);
    let first = fx
        .store
        .create_file(
            &keyed("laptop", "claude-code", "k-lap"),
            &new_file(&made.id, "notes", json!({"x_note": "n"})),
        )
        .unwrap();
    (made.id, created, first.revision)
}

/// Checks that `desktop` wrote `file` last, at `at`, and that `laptop`'s
/// creation of it is kept.
fn by_desktop(fx: &Fixture, id: &str, created: &str, file: &str, at: &str) {
    stamped(
        fx,
        id,
        file,
        &Stamp {
            created,
            created_by: "laptop",
            created_by_key: Some("k-lap"),
            updated: at,
            updated_by: "desktop",
            updated_by_key: Some("k-desk"),
            client: "codex",
        },
    );
}

#[test]
fn the_file_tools_stamp_a_sub_file_and_keep_its_creation() {
    let mut fx = fixture();
    let (id, created, _) = notes_by_laptop(&mut fx);
    let (id, created) = (id.as_str(), created.as_str());
    let desktop = keyed("desktop", "codex", "k-desk");
    let by_desktop = |fx: &Fixture, file: &str, at: &str| by_desktop(fx, id, created, file, at);

    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .update_file(
            &desktop,
            id,
            "notes",
            "Changed\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    by_desktop(&fx, "notes", &at);

    // A web edit carries no key IDs for its own write.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .edit_file(
            &web(),
            id,
            "notes",
            &[Replacement {
                old: "Changed".into(),
                new: "Edited".into(),
            }],
            None,
            None,
        )
        .unwrap();
    stamped(
        &fx,
        id,
        "notes",
        &Stamp {
            created,
            created_by: "laptop",
            created_by_key: Some("k-lap"),
            updated: &at,
            updated_by: "alice",
            updated_by_key: None,
            client: "joedocs-web",
        },
    );

    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .append_file(&desktop, id, "notes", "More\n", None, None)
        .unwrap();
    by_desktop(&fx, "notes", &at);

    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .change_file_front_matter(
            &desktop,
            id,
            "notes",
            &fields(json!({"x_note": "m"})),
            &[],
            None,
        )
        .unwrap();
    by_desktop(&fx, "notes", &at);
}

#[test]
fn writes_restores_and_renames_stamp_a_sub_file_and_keep_its_creation() {
    let mut fx = fixture();
    let (id, created, first) = notes_by_laptop(&mut fx);
    let (id, created) = (id.as_str(), created.as_str());
    let desktop = keyed("desktop", "codex", "k-desk");
    let by_desktop = |fx: &Fixture, file: &str, at: &str| by_desktop(fx, id, created, file, at);

    // write_files changes one file and creates another.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .write_files(
            &desktop,
            &WriteFiles {
                document_id: id.into(),
                files: vec![
                    FileWrite {
                        file: "notes".into(),
                        content: "Written\n".into(),
                        front_matter: Fields::new(),
                    },
                    FileWrite {
                        file: "extra".into(),
                        content: "Extra\n".into(),
                        front_matter: fields(json!({"x_note": "e"})),
                    },
                ],
                expected_revision: None,
                summary: None,
            },
        )
        .unwrap();
    by_desktop(&fx, "notes", &at);
    let new_by_desktop = Stamp {
        created: &at,
        created_by: "desktop",
        created_by_key: Some("k-desk"),
        updated: &at,
        updated_by: "desktop",
        updated_by_key: Some("k-desk"),
        client: "codex",
    };
    stamped(&fx, id, "extra", &new_by_desktop);

    // restore_document_version: back to the revision that created notes,
    // which brings back its text and keeps its creation.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .restore_version(&desktop, id, first, None, None)
        .unwrap();
    by_desktop(&fx, "notes", &at);

    // rename_document with new_file.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .rename_file(&desktop, id, "notes", "moved/notes", None)
        .unwrap();
    by_desktop(&fx, "moved/notes", &at);
}

#[test]
fn the_admin_writes_stamp_the_sub_files_they_write() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let other = fx
        .store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                ..new_doc("Other")
            },
        )
        .unwrap();
    let laptop = keyed("laptop", "claude-code", "k-lap");
    let created = now(&fx);
    let first = fx
        .store
        .create_file(&laptop, &new_file(&made.id, "notes", json!({})))
        .unwrap();
    let admin = Actor::new("admin", "cli");

    // move-file keeps the file's creation in the document it joins.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .move_file(&admin, &made.id, "notes", &other.id, None)
        .unwrap();
    stamped(
        &fx,
        &other.id,
        "notes",
        &Stamp {
            created: &created,
            created_by: "laptop",
            created_by_key: Some("k-lap"),
            updated: &at,
            updated_by: "admin",
            updated_by_key: None,
            client: "cli",
        },
    );

    // restore-file brings it back as a new file of the first document.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .restore_file(
            &keyed("desktop", "codex", "k-desk"),
            &made.id,
            "notes",
            first.revision,
        )
        .unwrap();
    let restored = Stamp {
        created: &at,
        created_by: "desktop",
        created_by_key: Some("k-desk"),
        updated: &at,
        updated_by: "desktop",
        updated_by_key: Some("k-desk"),
        client: "codex",
    };
    stamped(&fx, &made.id, "notes", &restored);

    // `joedocs archive restore`: the files come back as the restorer's.
    fx.store.archive(&admin, &made.id, "done").unwrap();
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store.unarchive(&admin, &made.id).unwrap();
    stamped(
        &fx,
        &made.id,
        "notes",
        &Stamp {
            created: &at,
            created_by: "admin",
            created_by_key: None,
            updated: &at,
            updated_by: "admin",
            updated_by_key: None,
            client: "cli",
        },
    );
}

/// `fx` with its store opened again in `mode`.
fn reopen(fx: &mut Fixture, mode: FrontMatterKeys) {
    let mut config = Config::default();
    config.documents.front_matter_keys = mode;
    fx.store = Store::open(
        fx.paths.clone(),
        Settings::from_config(&config),
        Box::new(git_for(&fx.paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
}

#[test]
fn the_key_rename_and_the_key_fix_stamp_the_sub_files_they_change() {
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Off);
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let created = now(&fx);
    fx.store
        .create_file(
            &keyed("laptop", "claude-code", "k-lap"),
            &new_file(&made.id, "notes", json!({"x_old": "a", "colour": "red"})),
        )
        .unwrap();
    reopen(&mut fx, FrontMatterKeys::Reject);
    let admin = Actor::new("admin", "cli");
    let check = |fx: &Fixture, at: &str| {
        stamped(
            fx,
            &made.id,
            "notes",
            &Stamp {
                created: &created,
                created_by: "laptop",
                created_by_key: Some("k-lap"),
                updated: at,
                updated_by: "admin",
                updated_by_key: None,
                client: "cli",
            },
        )
    };

    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .rename_front_matter_key(&admin, "joedocs", "x_old", "x_new")
        .unwrap();
    assert_eq!(check(&fx, &at), ["colour", "x_new"]);

    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .fix_front_matter_keys(&admin, Some("joedocs"))
        .unwrap();
    assert_eq!(check(&fx, &at), ["x_colour", "x_new"]);
}

/// The sub-file's text as 0.7.3 wrote it: no provenance keys.
fn as_0_7_3(text: &str) -> String {
    text.lines()
        .filter(|line| {
            ![
                "created",
                "created_by",
                "created_by_key",
                "updated_by",
                "updated_by_key",
                "client",
            ]
            .iter()
            .any(|key| line.starts_with(&format!("{key}:")))
        })
        .fold(String::new(), |mut out, line| {
            out.push_str(line);
            out.push('\n');
            out
        })
}

#[test]
fn a_sub_file_without_the_keys_reads_reindexes_checks_and_gains_them() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let created = now(&fx);
    fx.store
        .create_file(
            &keyed("laptop", "claude-code", "k-lap"),
            &new_file(&made.id, "notes", json!({"x_note": "n"})),
        )
        .unwrap();
    // Write it back as 0.7.3 left it, in the commit that wrote it.
    let main = fx.store.get(&made.id, None).unwrap().document.path;
    let path = format!("{}/notes.md", main.rsplit_once('/').unwrap().0);
    let old = as_0_7_3(&read(&fx, &path));
    assert!(!old.contains("created"), "{old}");
    std::fs::write(fx.paths.home.join(&path), &old).unwrap();
    let amended = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(fx.paths.git_dir())
        .arg("--work-tree")
        .arg(&fx.paths.home)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
        .args(["commit", "--quiet", "--amend", "--no-edit", "--", &path])
        .status()
        .unwrap();
    assert!(amended.success());
    fx.store.reindex().unwrap();
    assert_eq!(fx.store.check().unwrap().problems(), 0);
    let fetched = fx.store.get_file(&made.id, "notes", None).unwrap();
    let keys = front_matter::parse(&fetched.markdown).unwrap().fields;
    assert_eq!(keys["x_note"], json!("n"));
    assert!(keys.get("created_by").is_none());

    // Its next change gives it the keys, its creation from its row; the
    // creating key is not known, so it is left out.
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .update_file(
            &keyed("desktop", "codex", "k-desk"),
            &made.id,
            "notes",
            "Changed\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    let own = stamped(
        &fx,
        &made.id,
        "notes",
        &Stamp {
            created: &created,
            created_by: "laptop",
            created_by_key: None,
            updated: &at,
            updated_by: "desktop",
            updated_by_key: Some("k-desk"),
            client: "codex",
        },
    );
    assert_eq!(own, ["x_note"]);
    fx.store.reindex().unwrap();
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

/// Documents whose sub-file text holds `created_by_key: forged-id`.
fn forged(fx: &Fixture) -> Vec<Option<String>> {
    let Value::Object(filters) = json!({"created_by_key": "forged-id"}) else {
        unreachable!()
    };
    fx.store
        .search(&SearchRequest {
            visible: None,
            projects: vec!["joedocs".into()],
            doc_type: None,
            doc_types: Vec::new(),
            query: String::new(),
            filters,
            start: 1,
            limit: 20,
            document_id: None,
        })
        .unwrap()
        .items
        .into_iter()
        .map(|hit| hit.file)
        .collect()
}

/// The creating key ID the index records for `file` of `id`.
fn recorded_key(fx: &Fixture, id: &str, file: &str) -> Option<String> {
    crate::db::live_files(&fx.store.conn, id)
        .unwrap()
        .into_iter()
        .find(|f| f.path == file)
        .unwrap()
        .created_by_key
}

#[test]
fn a_creating_key_id_a_client_wrote_before_0_7_4_is_never_the_servers() {
    // JD-154 MED-01, JD-153 AMD01-REQ-01: 0.7.3 let a client write
    // `created_by_key` in a sub-file, in every key mode. The server never
    // recorded it, so it is not kept: its next change removes it.
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Reject);
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let first = fx
        .store
        .create_file(&web(), &new_file(&made.id, "notes", json!({"x_note": "n"})))
        .unwrap();
    // Write it back as 0.7.3 left it, with the client's key ID, in the
    // commit that wrote it.
    let main = fx.store.get(&made.id, None).unwrap().document.path;
    let path = format!("{}/notes.md", main.rsplit_once('/').unwrap().0);
    let old = as_0_7_3(&read(&fx, &path)).replacen(
        "\nx_note:",
        "\ncreated_by_key: forged-id\nx_note:",
        1,
    );
    assert!(old.contains("created_by_key: forged-id"), "{old}");
    std::fs::write(fx.paths.home.join(&path), &old).unwrap();
    let amended = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(fx.paths.git_dir())
        .arg("--work-tree")
        .arg(&fx.paths.home)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
        .args(["commit", "--quiet", "--amend", "--no-edit", "--", &path])
        .status()
        .unwrap();
    assert!(amended.success());
    fx.store.reindex().unwrap();
    assert_eq!(recorded_key(&fx, &made.id, "notes"), None);
    // Untouched, its text still holds it, and the check notes it (AMD01-D-04).
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0);
    assert_eq!(
        report.unrecorded_key_ids,
        [format!("{} file notes", made.id)]
    );
    assert_eq!(forged(&fx), [Some("notes".into())]);

    // Its next change removes it, with any key.
    fx.clock.advance(60);
    let desktop = keyed("desktop", "codex", "k-desk");
    fx.store
        .update_file(
            &desktop,
            &made.id,
            "notes",
            "Changed\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    assert!(
        file_keys(&fx, &made.id, "notes")
            .get("created_by_key")
            .is_none()
    );
    assert_eq!(forged(&fx), [] as [Option<String>; 0]);

    // Bringing back the text that held it does not bring it back.
    fx.clock.advance(60);
    fx.store
        .restore_version(&desktop, &made.id, first.revision, None, None)
        .unwrap();
    assert!(
        file_keys(&fx, &made.id, "notes")
            .get("created_by_key")
            .is_none()
    );
    fx.clock.advance(60);
    fx.store
        .update_file(
            &desktop,
            &made.id,
            "notes",
            "Again\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    fx.clock.advance(60);
    fx.store
        .restore_file(&desktop, &made.id, "notes", first.revision)
        .unwrap();
    assert!(
        file_keys(&fx, &made.id, "notes")
            .get("created_by_key")
            .is_none()
    );
    assert_eq!(forged(&fx), [] as [Option<String>; 0]);

    // Nor does rebuilding the index.
    fx.store.reindex().unwrap();
    assert_eq!(recorded_key(&fx, &made.id, "notes"), None);
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0);
    assert!(report.unrecorded_key_ids.is_empty(), "{report:?}");
    assert_eq!(forged(&fx), [] as [Option<String>; 0]);
}

#[test]
fn a_creating_key_id_of_another_kind_is_noted_until_its_next_change() {
    // JD-154 R2-LOW-01, JD-153 AMD03-REQ-01: a number or a list a client
    // wrote under `created_by_key` before 0.7.4 is noted too, though
    // neither it nor the row's empty record is a string.
    let mut fx = fixture();
    reopen(&mut fx, FrontMatterKeys::Reject);
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    let mut paths = Vec::new();
    for (name, value) in [("number", "42"), ("list", "\n- a\n- b")] {
        fx.store
            .create_file(&web(), &new_file(&made.id, name, json!({"x_note": "n"})))
            .unwrap();
        // Write it back as 0.7.3 left it, in the commit that wrote it.
        let main = fx.store.get(&made.id, None).unwrap().document.path;
        let path = format!("{}/{name}.md", main.rsplit_once('/').unwrap().0);
        let old = as_0_7_3(&read(&fx, &path)).replacen(
            "\nx_note:",
            &format!("\ncreated_by_key: {value}\nx_note:"),
            1,
        );
        assert!(old.contains("created_by_key:"), "{old}");
        std::fs::write(fx.paths.home.join(&path), &old).unwrap();
        let amended = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(fx.paths.git_dir())
            .arg("--work-tree")
            .arg(&fx.paths.home)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
            .args(["commit", "--quiet", "--amend", "--no-edit", "--", &path])
            .status()
            .unwrap();
        assert!(amended.success());
        fx.store.reindex().unwrap();
        paths.push(name);
    }
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0);
    assert_eq!(
        report.unrecorded_key_ids,
        [
            format!("{} file list", made.id),
            format!("{} file number", made.id)
        ]
    );

    // Each one's next change removes it, and with it the note.
    let desktop = keyed("desktop", "codex", "k-desk");
    for name in paths {
        fx.clock.advance(60);
        fx.store
            .update_file(
                &desktop,
                &made.id,
                name,
                "Changed\n",
                &Fields::new(),
                None,
                None,
            )
            .unwrap();
        assert!(
            file_keys(&fx, &made.id, name)
                .get("created_by_key")
                .is_none(),
            "{name}"
        );
    }
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0);
    assert!(report.unrecorded_key_ids.is_empty(), "{report:?}");
}

#[test]
fn a_creating_key_id_the_server_recorded_survives_edits_restores_and_reindex() {
    // JD-153 AMD01-D-03: the commit that creates a file with a key names it
    // in a `JoeDocs-File-Created-Key` trailer, and `reindex` takes the ID
    // only from the file's text at that commit.
    let mut fx = fixture();
    let (id, created, first) = notes_by_laptop(&mut fx);
    assert_eq!(recorded_key(&fx, &id, "notes").as_deref(), Some("k-lap"));
    let log = fx.store.history.log().unwrap();
    let creating = log
        .iter()
        .find(|c| c.trailer("JoeDocs-Revision") == Some(first.to_string().as_str()))
        .unwrap();
    assert_eq!(
        creating.trailer("JoeDocs-File-Created-Key"),
        Some("notes.md"),
        "{:?}",
        creating.trailers
    );
    // A file created without a key is not named.
    fx.store
        .create_file(&web(), &new_file(&id, "other", json!({})))
        .unwrap();
    let log = fx.store.history.log().unwrap();
    let latest = log.iter().max_by_key(|c| c.at).unwrap();
    assert_eq!(latest.trailer("JoeDocs-File"), Some("other.md"));
    assert_eq!(latest.trailer("JoeDocs-File-Created-Key"), None);
    assert_eq!(recorded_key(&fx, &id, "other"), None);

    let desktop = keyed("desktop", "codex", "k-desk");
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .update_file(
            &desktop,
            &id,
            "notes",
            "Changed\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    by_desktop(&fx, &id, &created, "notes", &at);
    fx.store.reindex().unwrap();
    assert_eq!(recorded_key(&fx, &id, "notes").as_deref(), Some("k-lap"));
    assert_eq!(recorded_key(&fx, &id, "other"), None);
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .restore_file(&desktop, &id, "notes", first)
        .unwrap();
    by_desktop(&fx, &id, &created, "notes", &at);
    fx.clock.advance(60);
    fx.store
        .update_file(
            &desktop,
            &id,
            "notes",
            "Again\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    fx.clock.advance(60);
    let at = now(&fx);
    fx.store
        .restore_version(&desktop, &id, first, None, None)
        .unwrap();
    by_desktop(&fx, &id, &created, "notes", &at);
    // Renamed, then moved to another document, it keeps it too.
    fx.store
        .rename_file(&desktop, &id, "notes", "moved/notes", None)
        .unwrap();
    let other = fx.store.create(&actor(), new_doc("Other")).unwrap();
    fx.store
        .create_file(&web(), &new_file(&other.id, "seed", json!({})))
        .unwrap();
    fx.store
        .move_file(
            &Actor::new("admin", "cli"),
            &id,
            "moved/notes",
            &other.id,
            None,
        )
        .unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(
        recorded_key(&fx, &other.id, "moved/notes").as_deref(),
        Some("k-lap")
    );
    assert_eq!(
        file_keys(&fx, &other.id, "moved/notes")["created_by_key"],
        json!("k-lap")
    );
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0);
    assert!(report.unrecorded_key_ids.is_empty(), "{report:?}");
}

#[test]
fn reindex_refuses_a_created_key_trailer_on_a_file_the_commit_does_not_add() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store
        .create_file(&web(), &new_file(&made.id, "notes", json!({})))
        .unwrap();
    let git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(fx.paths.git_dir())
            .arg("--work-tree")
            .arg(&fx.paths.home)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let message = git(&["log", "-1", "--format=%B"]);
    let forged = format!(
        "{}\nJoeDocs-File-Created-Key: other.md\n",
        message.trim_end_matches('\n')
    );
    git(&["commit", "--quiet", "--amend", "-m", &forged]);
    let err = fx.store.reindex().unwrap_err();
    assert!(
        err.to_string()
            .contains("JoeDocs-File-Created-Key other.md names a file the commit does not add"),
        "{err}"
    );
}

#[test]
fn clients_cannot_set_or_remove_a_sub_files_provenance_keys() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store
        .create_file(&actor(), &new_file(&made.id, "notes", json!({})))
        .unwrap();
    for key in [
        "created",
        "created_by",
        "created_by_key",
        "updated_by",
        "updated_by_key",
        "client",
    ] {
        let set = fx.store.change_file_front_matter(
            &actor(),
            &made.id,
            "notes",
            &fields(json!({ key: "forged" })),
            &[],
            None,
        );
        let remove = fx.store.change_file_front_matter(
            &actor(),
            &made.id,
            "notes",
            &Fields::new(),
            &[key.into()],
            None,
        );
        let created = fx.store.create_file(
            &actor(),
            &new_file(&made.id, &format!("forged-{key}"), json!({ key: "forged" })),
        );
        for result in [set, remove, created] {
            match result {
                Err(Error::Invalid { field, message }) => {
                    assert_eq!(field, "front_matter", "{key}");
                    assert!(message.contains("owned by the server"), "{key}: {message}");
                }
                other => panic!("{key}: expected a refusal, got {other:?}"),
            }
        }
    }
    let view = fx
        .store
        .key_list_view(None, "plans", Some("notes"))
        .unwrap();
    for key in ORDER {
        assert!(view.reserved.contains(&key), "{key}: {:?}", view.reserved);
    }
}

#[test]
fn search_filters_on_the_provenance_keys_find_sub_files() {
    let mut fx = fixture();
    let made = fx.store.create(&actor(), new_doc("Plan")).unwrap();
    fx.store
        .create_file(
            &keyed("desktop", "codex", "k-desk"),
            &new_file(&made.id, "notes", json!({})),
        )
        .unwrap();
    fx.store
        .update_file(
            &web(),
            &made.id,
            "notes",
            "Edited\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    let found = |filters: Value| -> Vec<Option<String>> {
        let Value::Object(filters) = filters else {
            unreachable!()
        };
        fx.store
            .search(&SearchRequest {
                visible: None,
                projects: vec!["joedocs".into()],
                doc_type: None,
                doc_types: Vec::new(),
                query: String::new(),
                filters,
                start: 1,
                limit: 20,
                document_id: None,
            })
            .unwrap()
            .items
            .into_iter()
            .map(|hit| hit.file)
            .collect()
    };
    assert_eq!(
        found(json!({"created_by": "desktop"})),
        [Some("notes".into())]
    );
    assert_eq!(
        found(json!({"updated_by": "alice"})),
        [Some("notes".into())]
    );
    assert_eq!(
        found(json!({"created_by_key": "k-desk"})),
        [Some("notes".into())]
    );
}

#[test]
fn a_key_file_listing_a_sub_files_provenance_key_is_left_out_and_reported() {
    let mut fx = fixture();
    let path = ".joedocs.toml";
    // As 0.7.3 could have written it: a file pattern listing `created_by`.
    std::fs::write(
        fx.paths.home.join(path),
        "version = 1\n[types.plans.files.\"notes\".keys.created_by]\ndescription = \"Who\"\n",
    )
    .unwrap();
    git_for(&fx.paths)
        .commit(&crate::history::Commit {
            paths: vec![path.into()],
            author: "admin".into(),
            at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
            message: format!("Update {path}\n\nJoeDocs-Revision: 1\nJoeDocs-Client: cli\n"),
        })
        .unwrap();
    fx.store.reindex().unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(report.key_files.len(), 1, "{:?}", report.key_files);
    assert!(
        report.key_files[0].starts_with(".joedocs.toml: left out of the key list: "),
        "{:?}",
        report.key_files
    );
}
