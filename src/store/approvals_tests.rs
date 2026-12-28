//! Store tests of approval records (JD-173 STEP-01): what one holds, how it
//! moves with its document and is rebuilt, and that nothing changes one.

use super::super::approvals::fields_of;
use super::super::documents::live_row;
use super::super::*;
use super::{Fixture, actor, fixture, git_for, new_doc, read};
use crate::db::{ApprovalAction, ApprovalRow};
use crate::document::front_matter::{self, Fields};
use crate::history::{Change, Commit};

const FOLDER: &str = "joedocs/plans/Plan";

/// A person signed in to the web interface.
fn person() -> Actor {
    Actor::new("alice", "joedocs-web").with_user("u1")
}

/// JD-1 "Plan" (revision 2) with a sub-file `amendments/01-more`.
fn plan(fx: &mut Fixture) {
    let id = fx
        .store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                ..new_doc("Plan")
            },
        )
        .unwrap()
        .id;
    let file = NewFile {
        document_id: id,
        file: "amendments/01-more".into(),
        content: "More.\n".into(),
        ..NewFile::default()
    };
    fx.store.create_file(&actor(), &file).unwrap();
}

/// Records `record` on JD-1, as the store's own writers do.
fn record(fx: &mut Fixture, actor: &Actor, record: ApprovalRow) -> Result<ApprovalRow, Error> {
    let _lock = begin_write(&fx.store.paths, &fx.store.conn, fx.store.history.as_ref())?;
    let row = live_row(&fx.store.conn, &"JD-1".parse().unwrap())?;
    fx.store.record_approval_locked(actor, &row, record)
}

/// An approval of JD-1's main file or of `file`, as it stands now.
fn approval_of(fx: &Fixture, file: Option<&str>) -> ApprovalRow {
    let row = live_row(&fx.store.conn, &"JD-1".parse().unwrap()).unwrap();
    let revision = match file {
        None => row.main_revision,
        Some(file) => {
            let files = fx.store.list_files("JD-1", None).unwrap();
            files.iter().find(|f| f.file == file).unwrap().revision
        }
    };
    let commit = db::get_revision(&fx.store.conn, "JD-1", revision)
        .unwrap()
        .unwrap()
        .commit_id;
    ApprovalRow {
        file: file.map(str::to_owned),
        revision: Some(revision),
        commit_id: Some(commit),
        text_sha256: fx.store.text_sha256(&row, file),
        request: Some("Approve this plan".into()),
        role: Some("admin".into()),
        verified: Some("code".into()),
        ..ApprovalRow::default()
    }
}

/// JD-1 with an approval of its main file by a person, the key's record
/// that follows it, an approval of the amendment by a key, and the
/// withdrawal of the first.
fn approved(fx: &mut Fixture) -> Vec<ApprovalRow> {
    plan(fx);
    let first = approval_of(fx, None);
    let key = actor().with_key("k1");
    let by_key = |of: ApprovalRow| ApprovalRow {
        role: None,
        verified: None,
        stated_approver: Some("Alice".into()),
        stated_in: Some("approved_by".into()),
        ..of
    };
    let follows = ApprovalRow {
        follows: Some(1),
        ..by_key(first.clone())
    };
    let amendment = by_key(approval_of(fx, Some("amendments/01-more")));
    let withdrawal = ApprovalRow {
        action: ApprovalAction::Withdraw,
        withdraws: Some(1),
        note: "Too early.".into(),
        role: Some("admin".into()),
        verified: Some("code".into()),
        ..ApprovalRow::default()
    };
    [
        (person(), first),
        (key.clone(), follows),
        (key, amendment),
        (person(), withdrawal),
    ]
    .into_iter()
    .map(|(who, what)| record(fx, &who, what).unwrap())
    .collect()
}

fn rows(fx: &Fixture) -> Vec<ApprovalRow> {
    db::document_approvals(&fx.store.conn, "JD-1").unwrap()
}

fn files(fx: &Fixture, folder: &str) -> Vec<String> {
    (1..=4)
        .map(|n| read(fx, &format!("{folder}/~approvals/{n}.md")))
        .collect()
}

fn clean(fx: &Fixture) {
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0, "{report:?}");
}

#[test]
fn an_approval_is_a_file_and_one_commit_with_no_revision() {
    let mut fx = fixture();
    plan(&mut fx);
    let before = fx.store.get("JD-1", None).unwrap().document;
    let commits = git_for(&fx.paths).log().unwrap().len();
    let mut what = approval_of(&fx, None);
    what.note = "Go ahead.".into();
    let written = record(&mut fx, &person(), what.clone()).unwrap();

    let text = read(&fx, &format!("{FOLDER}/~approvals/1.md"));
    let parsed = front_matter::parse(&text).unwrap();
    let keys: Vec<&str> = parsed.fields.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "id",
            "document",
            "approval",
            "action",
            "revision",
            "commit",
            "text_sha256",
            "request",
            "created",
            "created_by",
            "created_by_user",
            "client",
            "role",
            "verified"
        ]
    );
    assert_eq!(parsed.fields["id"], "JD-1-A1");
    assert_eq!(parsed.fields["document"], "JD-1");
    assert_eq!(parsed.fields["approval"], 1);
    assert_eq!(parsed.fields["action"], "approve");
    assert_eq!(parsed.fields["revision"], 1);
    assert_eq!(parsed.fields["created_by_user"], "u1");
    assert_eq!(parsed.body, "Go ahead.");
    let body = fx.store.get("JD-1", None).unwrap().markdown;
    let body = front_matter::parse(&body).unwrap().body.to_owned();
    assert_eq!(
        parsed.fields["text_sha256"],
        crate::auth::hex(&super::super::documents::sha256(body.as_bytes())).as_str()
    );
    assert_eq!(rows(&fx), [written]);

    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 1);
    let last = log.last().unwrap();
    assert_eq!(last.subject, "Approve JD-1 revision 1 (JD-1-A1)");
    assert_eq!(last.author, "alice");
    let trailers: Vec<(&str, &str)> = last
        .trailers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        trailers,
        [
            ("JoeDocs-Approval", "JD-1-A1"),
            ("JoeDocs-Client", "joedocs-web")
        ]
    );
    assert_eq!(
        last.changes,
        [(Change::Added, format!("{FOLDER}/~approvals/1.md"))]
    );
    let after = fx.store.get("JD-1", None).unwrap();
    assert_eq!(after.document.revision, before.revision);
    assert_eq!(after.document.updated, before.updated);
    assert!(after.files.iter().all(|f| !f.contains('~')));
    assert_eq!(fx.store.last_approval("JD-1").unwrap(), 1);
    clean(&fx);
}

#[test]
fn a_record_that_cannot_be_written_leaves_nothing() {
    let mut fx = fixture();
    plan(&mut fx);
    let what = approval_of(&fx, None);
    fx.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(record(&mut fx, &person(), what.clone()).is_err());
    fx.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(!fx.paths.home.join(FOLDER).join("~approvals").exists());
    let big = usize::try_from(fx.store.settings().max_document_bytes).unwrap();
    let refused = record(
        &mut fx,
        &person(),
        ApprovalRow {
            note: "x".repeat(big),
            ..what.clone()
        },
    );
    assert!(
        matches!(refused, Err(Error::TooLarge { .. })),
        "{refused:?}"
    );
    let path = fx.paths.home.join(FOLDER).join("~approvals/1.md");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "someone's file").unwrap();
    let refused = record(&mut fx, &person(), what);
    assert!(
        matches!(refused, Err(Error::Integrity { .. })),
        "{refused:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "someone's file");
    assert_eq!(rows(&fx), []);
    assert_eq!(fx.store.last_approval("JD-1").unwrap(), 0);
}

#[test]
fn approvals_move_with_their_document_and_rebuild_the_same() {
    let mut fx = fixture();
    let written = approved(&mut fx);
    let before = files(&fx, FOLDER);
    clean(&fx);
    let same = |fx: &mut Fixture, folder: &str, at: &str| {
        assert_eq!(files(fx, folder), before, "{at}");
        clean(fx);
        fx.store.reindex().unwrap();
        assert_eq!(rows(fx), written, "{at}");
        assert_eq!(fx.store.last_approval("JD-1").unwrap(), 4, "{at}");
        assert!(!fx.store.needs_reindex().unwrap(), "{at}");
        clean(fx);
    };
    same(&mut fx, FOLDER, "as written");
    fx.store.rename(&actor(), "JD-1", "Renamed", None).unwrap();
    assert!(!fx.paths.home.join(FOLDER).exists());
    same(&mut fx, "joedocs/plans/Renamed", "renamed");
    fx.store.rename(&actor(), "JD-1", "renamed", None).unwrap();
    same(&mut fx, "joedocs/plans/renamed", "renamed in case only");
    fx.store
        .move_document(&actor(), "JD-1", "ideas", None)
        .unwrap();
    same(&mut fx, "joedocs/ideas/renamed", "moved to another type");

    fx.store.archive(&actor(), "JD-1", "done").unwrap();
    assert!(!fx.paths.home.join("joedocs/ideas/renamed").exists());
    assert_eq!(rows(&fx), written);
    clean(&fx);
    fx.store.reindex().unwrap();
    assert_eq!(rows(&fx), written);
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    same(&mut fx, "joedocs/ideas/renamed", "archived and back");
    let next = approval_of(&fx, None);
    let next = record(&mut fx, &person(), next).unwrap();
    assert_eq!(next.number, 5);
}

#[test]
fn a_lost_table_comes_back_from_the_history() {
    let mut fx = fixture();
    let written = approved(&mut fx);
    fx.store
        .conn
        .execute_batch("DELETE FROM approvals; UPDATE documents SET last_approval_seq = 0;")
        .unwrap();
    fx.store.reindex().unwrap();
    assert_eq!(rows(&fx), written);
    assert_eq!(fx.store.last_approval("JD-1").unwrap(), 4);
}

#[test]
fn a_backup_restored_elsewhere_has_the_approvals() {
    let mut fx = fixture();
    let written = approved(&mut fx);
    let elsewhere = tempfile::TempDir::new().unwrap();
    let file = elsewhere.path().join("b.tgz");
    crate::backup::create(&fx.store, &file).unwrap();
    let paths = Paths {
        home: elsewhere.path().join("vault"),
        state_dir: elsewhere.path().join("state"),
    };
    let manifest = crate::backup::extract(&file, &paths.state_dir, &paths.home)
        .unwrap()
        .commit();
    assert_eq!(manifest.schema_version, db::SCHEMA_VERSION);
    let mut restored = Store::open(
        paths.clone(),
        Settings::from_config(&Config::default()),
        Box::new(git_for(&paths)),
        Arc::clone(&fx.clock) as Arc<dyn Clock>,
    )
    .unwrap();
    let rows = |store: &Store| db::document_approvals(&store.conn, "JD-1").unwrap();
    assert_eq!(rows(&restored), written);
    assert_eq!(restored.check().unwrap().problems(), 0);
    restored.reindex().unwrap();
    assert_eq!(rows(&restored), written);
}

#[test]
fn an_approval_changed_by_hand_is_found_and_stops_writes() {
    let path = format!("{FOLDER}/~approvals/1.md");
    let by_hand: [fn(&std::path::Path); 2] = [
        |path| {
            let text = fs::read_to_string(path).unwrap();
            fs::write(path, text.replace("alice", "mallory")).unwrap();
        },
        |path| fs::remove_file(path).unwrap(),
    ];
    for change in by_hand {
        let mut fx = fixture();
        approved(&mut fx);
        change(&fx.paths.home.join(&path));
        let report = fx.store.check().unwrap();
        assert_eq!(report.drifted, [("JD-1".to_owned(), path.clone())]);
        let commits = git_for(&fx.paths).log().unwrap().len();
        let update = Update {
            id: "JD-1".into(),
            content: "New.\n".into(),
            expected_revision: 2,
            front_matter: Fields::new(),
            summary: None,
        };
        let refused = [
            fx.store.update(&actor(), update).map(drop),
            fx.store.rename(&actor(), "JD-1", "Other", None).map(drop),
            fx.store
                .update_file(
                    &actor(),
                    "JD-1",
                    "amendments/01-more",
                    "Other.\n",
                    &Fields::new(),
                    None,
                    None,
                )
                .map(drop),
            fx.store.archive(&actor(), "JD-1", "done").map(drop),
        ];
        for refused in refused {
            assert!(
                matches!(&refused, Err(Error::Integrity { path: at, .. }) if *at == path),
                "{refused:?}"
            );
        }
        assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits);
    }
    let mut fx = fixture();
    approved(&mut fx);
    let added = format!("{FOLDER}/~approvals/9.md");
    fs::write(fx.paths.home.join(&added), "---\nid: JD-1-A9\n---\n").unwrap();
    assert_eq!(fx.store.check().unwrap().unknown_files, [added]);
}

#[test]
fn an_approval_commit_that_does_anything_else_is_refused_by_reindex() {
    let commit = |fx: &Fixture, files: &[(&str, &str)], id: &str| {
        for (path, text) in files {
            let full = fx.paths.home.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, text).unwrap();
        }
        git_for(&fx.paths)
            .commit(&Commit {
                paths: files.iter().map(|(path, _)| (*path).to_owned()).collect(),
                author: "mallory".into(),
                at: jiff::Timestamp::from_second(1_793_000_100).unwrap(),
                message: format!("Approve\n\nJoeDocs-Approval: {id}\nJoeDocs-Client: x\n"),
            })
            .unwrap();
    };
    let five = "joedocs/plans/Plan/~approvals/5.md";
    let one = "joedocs/plans/Plan/~approvals/1.md";
    let main = "joedocs/plans/Plan/Plan.md";
    for (files, id, why) in [
        (vec![(five, "x"), (main, "y")], "JD-1-A5", "nothing else"),
        (vec![(one, "x")], "JD-1-A1", "is not above"),
        (vec![(five, "x")], "JD-1-5", "is not an approval ID"),
        (vec![(five, "x")], "JD-9-A5", "is not a live"),
        (
            vec![(five, "no front matter")],
            "JD-1-A5",
            "~approvals/5.md",
        ),
        (
            vec![(five, "---\nid: JD-1-A4\n---\n")],
            "JD-1-A5",
            "does not have id JD-1-A5",
        ),
        (
            vec![(five, "---\nid: JD-1-A5\naction: bless\n---\n")],
            "JD-1-A5",
            "unknown action bless",
        ),
    ] {
        let mut fx = fixture();
        let written = approved(&mut fx);
        commit(&fx, &files, id);
        let refused = fx.store.reindex().unwrap_err().to_string();
        assert!(refused.contains(why), "{id}: {refused}");
        assert_eq!(rows(&fx), written);
    }
}

#[test]
fn no_client_can_name_an_approval_file() {
    let mut fx = fixture();
    approved(&mut fx);
    let file = "~approvals/1";
    let refused = [
        fx.store
            .create_file(
                &actor(),
                &NewFile {
                    document_id: "JD-1".into(),
                    file: "~approvals/9".into(),
                    content: "x".into(),
                    ..NewFile::default()
                },
            )
            .map(drop),
        fx.store
            .update_file(&actor(), "JD-1", file, "x", &Fields::new(), None, None)
            .map(drop),
        fx.store
            .rename_file(&actor(), "JD-1", "amendments/01-more", "~approvals/9", None)
            .map(drop),
        fx.store
            .archive_file(&actor(), "JD-1", file, None, None)
            .map(drop),
        fx.store.get_file("JD-1", file, None).map(drop),
    ];
    for refused in refused {
        assert!(
            matches!(&refused, Err(Error::Invalid { message, .. })
                if message.contains("comments and approvals")),
            "{refused:?}"
        );
    }
    let view = fx
        .store
        .key_list_view(Some("joedocs"), "plans", Some(file))
        .unwrap();
    assert_eq!(view.pattern.as_deref(), Some("~approvals/*"));
    assert!(view.rules.keys.is_empty());
    assert_eq!(view.reserved, APPROVAL_KEYS);
    let known = fields_of(&rows(&fx)[1]);
    assert!(
        known
            .keys()
            .all(|key| APPROVAL_KEYS.contains(&key.as_str()))
    );
}

#[test]
fn approval_ids_parse_only_in_their_one_form() {
    let id: ApprovalId = "JD-89-A12".parse().unwrap();
    assert_eq!(
        (id.document().to_string(), id.number()),
        ("JD-89".to_owned(), 12)
    );
    assert_eq!(id.to_string(), "JD-89-A12");
    for bad in [
        "JD-89-12",
        "JD-89-A",
        "JD-89-A0",
        "JD-89-A01",
        "JD-89-a1",
        "jd-89-A1",
        "JD-A1",
        "JD-89",
        "-A1",
        "",
    ] {
        assert!(bad.parse::<ApprovalId>().is_err(), "{bad}");
    }
    assert!("JD-89-A12".parse::<CommentId>().is_err());
}

#[test]
fn a_withdrawal_ends_an_approval_and_what_follows_it() {
    let mut fx = fixture();
    approved(&mut fx);
    let list = fx.store.approvals("JD-1").unwrap();
    let seen: Vec<(&str, bool, Option<u64>)> = list
        .iter()
        .map(|a| (a.id.as_str(), a.stands(), a.withdrawn_by))
        .collect();
    assert_eq!(
        seen,
        [
            ("JD-1-A1", false, Some(4)),
            ("JD-1-A2", false, Some(4)),
            ("JD-1-A3", true, None),
            ("JD-1-A4", false, None),
        ]
    );
    assert_eq!(list[3].text, None);
    assert_eq!(fx.store.standing_approvals("JD-1").unwrap(), 1);
}

#[test]
fn an_approval_says_what_became_of_its_text() {
    let mut fx = fixture();
    approved(&mut fx);
    let text = |fx: &Fixture, n: usize| {
        let approval = fx.store.approvals("JD-1").unwrap().remove(n - 1);
        (approval.text.unwrap(), approval.renamed_to)
    };
    assert_eq!(text(&fx, 1), (ApprovedText::Unchanged, None));
    // Front matter is not the text.
    fx.store
        .change_front_matter(
            &actor(),
            "JD-1",
            &[("status".to_owned(), "approved".into())]
                .into_iter()
                .collect(),
            &[],
            None,
        )
        .unwrap();
    assert_eq!(text(&fx, 1), (ApprovedText::Unchanged, None));
    fx.store
        .append(&actor(), "JD-1", "One more line.\n", None, None)
        .unwrap();
    assert_eq!(text(&fx, 1), (ApprovedText::Changed, None));

    assert_eq!(text(&fx, 3), (ApprovedText::Unchanged, None));
    fx.store
        .rename_file(
            &actor(),
            "JD-1",
            "amendments/01-more",
            "amendments/02",
            None,
        )
        .unwrap();
    let renamed = Some("amendments/02".to_owned());
    assert_eq!(text(&fx, 3), (ApprovedText::Unchanged, renamed.clone()));
    let gone = fx
        .store
        .archive_file(&actor(), "JD-1", "amendments/02", None, None)
        .unwrap()
        .revision;
    assert_eq!(text(&fx, 3), (ApprovedText::Gone(gone), None));
    fx.store
        .restore_file(&actor(), "JD-1", "amendments/02", gone - 1)
        .unwrap();
    assert_eq!(text(&fx, 3), (ApprovedText::Unchanged, renamed));
    let refused = fx.store.approvals("JD-9");
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
}
