//! Store tests of comments (JD-137 STEP-06): adding one, its number, its
//! file and its commit, and what is refused.

use super::super::*;
use super::{Fixture, actor, fixture, git_for, new_doc, read};
use crate::document::front_matter::{self, Fields};
use std::sync::atomic::Ordering;

/// A multi-file plan titled `title`; returns its ID.
fn plan(fx: &mut Fixture, title: &str) -> String {
    fx.store
        .create(
            &actor(),
            NewDocument {
                multifile: true,
                ..new_doc(title)
            },
        )
        .unwrap()
        .id
}

/// An agent writing with the API key `k1`.
fn keyed() -> Actor {
    Actor::new("laptop", "claude-code").with_key("k1")
}

fn comment<'a>(id: &'a str, content: &'a str) -> NewComment<'a> {
    NewComment {
        document_id: id,
        content,
        reply_to: None,
    }
}

fn invalid_field(result: Result<AddedComment, Error>) -> &'static str {
    match result {
        Err(Error::Invalid { field, .. }) => field,
        other => panic!("expected an invalid argument, got {other:?}"),
    }
}

#[test]
fn a_comment_is_a_file_and_one_commit_with_no_revision() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    let before = fx.store.get(&id, None).unwrap().document;
    let commits = git_for(&fx.paths).log().unwrap().len();

    let added = fx
        .store
        .add_comment(&keyed(), &comment(&id, "Looks good.\n\nOne question."))
        .unwrap();
    assert_eq!(added.comment_id, "JD-1-1");
    assert_eq!(added.number, 1);
    assert_eq!(added.document_id, id);
    assert_eq!(added.revision, before.revision);
    assert_eq!(added.created, fx.store.now());

    let text = read(&fx, "joedocs/plans/Plan/~comments/1.md");
    let parsed = front_matter::parse(&text).unwrap();
    let keys: Vec<&str> = parsed.fields.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "id",
            "document",
            "comment",
            "created",
            "created_by",
            "created_by_key",
            "client"
        ]
    );
    assert_eq!(parsed.fields["id"], "JD-1-1");
    assert_eq!(parsed.fields["document"], "JD-1");
    assert_eq!(parsed.fields["comment"], 1);
    assert_eq!(parsed.fields["created"], added.created.as_str());
    assert_eq!(parsed.fields["created_by"], "laptop");
    assert_eq!(parsed.fields["created_by_key"], "k1");
    assert_eq!(parsed.fields["client"], "claude-code");
    assert_eq!(parsed.body, "Looks good.\n\nOne question.");

    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 1);
    let last = log.last().unwrap();
    assert_eq!(last.subject, "Comment JD-1-1 on JD-1");
    assert_eq!(last.author, "laptop");
    assert_eq!(last.trailer("JoeDocs-Comment"), Some("JD-1-1"));
    assert_eq!(last.trailer("JoeDocs-Comment-Action"), Some("add"));
    assert_eq!(last.trailer("JoeDocs-Client"), Some("claude-code"));
    assert_eq!(last.trailer("JoeDocs-Document"), None);
    assert_eq!(last.trailer("JoeDocs-Revision"), None);
    assert_eq!(
        last.changes,
        [(
            crate::history::Change::Added,
            "joedocs/plans/Plan/~comments/1.md".to_owned()
        )]
    );

    let after = fx.store.get(&id, None).unwrap();
    assert_eq!(after.document.revision, before.revision);
    assert_eq!(after.document.updated, before.updated);
    assert_eq!(after.document.updated_by, before.updated_by);
    assert!(
        after.files.iter().all(|f| !f.contains('~')),
        "{:?}",
        after.files
    );
    assert!(fx.store.list_files(&id, None).unwrap().len() <= 1);
    assert_eq!(fx.store.history(&id, 1, 50).unwrap().total, before.revision);
    assert_eq!(
        fx.store.check().unwrap().unknown_history,
        Vec::<String>::new()
    );
}

#[test]
fn comments_are_numbered_per_document_and_a_reply_names_its_comment() {
    let mut fx = fixture();
    let one = plan(&mut fx, "One");
    let two = plan(&mut fx, "Two");
    let first = fx.store.add_comment(&keyed(), &comment(&one, "a")).unwrap();
    let other = fx.store.add_comment(&keyed(), &comment(&two, "b")).unwrap();
    assert_eq!((first.number, other.number), (1, 1));
    let reply = fx
        .store
        .add_comment(
            &keyed(),
            &NewComment {
                reply_to: Some("JD-1-1"),
                ..comment(&one, "c")
            },
        )
        .unwrap();
    assert_eq!(reply.comment_id, "JD-1-2");
    let text = read(&fx, "joedocs/plans/One/~comments/2.md");
    let parsed = front_matter::parse(&text).unwrap();
    assert_eq!(parsed.fields["reply_to"], "JD-1-1");
    let keys: Vec<&str> = parsed.fields.keys().map(String::as_str).collect();
    assert_eq!(&keys[..4], ["id", "document", "comment", "reply_to"]);
    assert_eq!(fx.store.last_comment(&one).unwrap(), 2);
    assert_eq!(fx.store.last_comment(&two).unwrap(), 1);

    let rows = fx.store.comments_of(&one).unwrap();
    let numbers: Vec<(u64, Option<u64>)> = rows.iter().map(|r| (r.number, r.reply_to)).collect();
    assert_eq!(numbers, [(1, None), (2, Some(1))]);
    assert_eq!(rows[0].author_key.as_deref(), Some("k1"));
}

#[test]
fn a_users_comment_records_the_user_and_a_keyless_actor_is_refused() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    let user = Actor::new("joe", "web").with_user("u-1");
    fx.store
        .add_comment(&user, &comment(&id, "From the web."))
        .unwrap();
    let parsed_text = read(&fx, "joedocs/plans/Plan/~comments/1.md");
    let parsed = front_matter::parse(&parsed_text).unwrap();
    assert_eq!(parsed.fields["created_by"], "joe");
    assert_eq!(parsed.fields["created_by_user"], "u-1");
    assert!(!parsed.fields.contains_key("created_by_key"));

    let refused = fx
        .store
        .add_comment(&actor(), &comment(&id, "x"))
        .unwrap_err();
    assert!(matches!(refused, Error::CommentDenied(_)), "{refused:?}");
    assert_eq!(fx.store.last_comment(&id).unwrap(), 1);
}

#[test]
fn bad_comments_are_refused_and_write_nothing() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    let other = plan(&mut fx, "Other");
    fx.store
        .add_comment(&keyed(), &comment(&other, "o"))
        .unwrap();
    let commits = git_for(&fx.paths).log().unwrap().len();

    for content in ["", "  \n\t"] {
        assert_eq!(
            invalid_field(fx.store.add_comment(&keyed(), &comment(&id, content))),
            "content"
        );
    }
    for reply_to in ["JD-2-1", "JD-1-1", "JD-1-0", "JD-1-", "jd-1-1", "JD-1", "x"] {
        let request = NewComment {
            reply_to: Some(reply_to),
            ..comment(&id, "c")
        };
        assert_eq!(
            invalid_field(fx.store.add_comment(&keyed(), &request)),
            "reply_to",
            "{reply_to}"
        );
    }
    let big = "x".repeat(usize::try_from(fx.store.settings().max_document_bytes).unwrap());
    let refused = fx.store.add_comment(&keyed(), &comment(&id, &big));
    assert!(
        matches!(refused, Err(Error::TooLarge { .. })),
        "{refused:?}"
    );
    let refused = fx.store.add_comment(&keyed(), &comment("JD-9", "c"));
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
    assert_eq!(git_for(&fx.paths).log().unwrap().len(), commits);
    assert!(!fx.paths.home.join("joedocs/plans/Plan/~comments").exists());
    assert_eq!(fx.store.last_comment(&id).unwrap(), 0);
}

#[test]
fn archived_and_single_file_documents_take_no_comments() {
    let mut fx = fixture();
    let archived = plan(&mut fx, "Gone");
    fx.store.archive(&actor(), &archived, "done").unwrap();
    let refused = fx.store.add_comment(&keyed(), &comment(&archived, "c"));
    assert!(matches!(refused, Err(Error::Archived(_))), "{refused:?}");

    let single = fx.store.create(&actor(), new_doc("Single")).unwrap().id;
    assert_eq!(
        invalid_field(fx.store.add_comment(&keyed(), &comment(&single, "c"))),
        "document_id"
    );
}

#[test]
fn a_failed_commit_leaves_no_comment_file_and_no_number_used() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    fx.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(fx.store.add_comment(&keyed(), &comment(&id, "c")).is_err());
    fx.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(!fx.paths.home.join("joedocs/plans/Plan/~comments").exists());
    assert_eq!(fx.store.last_comment(&id).unwrap(), 0);
    let added = fx.store.add_comment(&keyed(), &comment(&id, "c")).unwrap();
    assert_eq!(added.number, 1);
}

#[test]
fn two_store_handles_adding_at_once_get_different_numbers() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    let open = |paths: &Paths| {
        Store::open(
            paths.clone(),
            Settings::from_config(&Config::default()),
            Box::new(git_for(paths)),
            Arc::clone(&fx.clock) as Arc<dyn Clock>,
        )
        .unwrap()
    };
    let (mut a, mut b) = (open(&fx.paths), open(&fx.paths));
    let numbers = std::thread::scope(|scope| {
        let id = id.as_str();
        let one = scope.spawn(move || a.add_comment(&keyed(), &comment(id, "a")).unwrap().number);
        let two = scope.spawn(move || b.add_comment(&keyed(), &comment(id, "b")).unwrap().number);
        let mut numbers = [one.join().unwrap(), two.join().unwrap()];
        numbers.sort_unstable();
        numbers
    });
    assert_eq!(numbers, [1, 2]);
    assert_eq!(fx.store.last_comment(&id).unwrap(), 2);
}

#[test]
fn comment_ids_parse_only_in_their_one_form() {
    let id: CommentId = "JD-89-12".parse().unwrap();
    assert_eq!(
        (id.document().to_string(), id.number()),
        ("JD-89".to_owned(), 12)
    );
    assert_eq!(id.to_string(), "JD-89-12");
    for bad in [
        "JD-89-",
        "JD-89-0",
        "jd-89-1",
        "JD-89-01",
        "JD-89",
        "JD--1",
        "JD-89-1-2",
        "",
    ] {
        assert!(bad.parse::<CommentId>().is_err(), "{bad}");
    }
}

#[test]
fn the_key_list_describes_comment_files_and_a_key_file_cannot() {
    let mut fx = fixture();
    let view = fx
        .store
        .key_list_view(Some("joedocs"), "plans", Some("~comments/1"))
        .unwrap();
    assert_eq!(view.pattern.as_deref(), Some("~comments/*"));
    assert!(view.rules.keys.is_empty(), "{:?}", view.rules.keys);
    for key in [
        "id",
        "document",
        "comment",
        "reply_to",
        "created",
        "created_by",
        "created_by_key",
        "created_by_user",
        "client",
        "edited_at",
        "edited_by",
    ] {
        assert!(view.reserved.contains(&key), "{key}: {:?}", view.reserved);
    }
    assert_eq!(view.validated, Vec::<&str>::new());

    let text = "version = 1\n[types.plans.files.\"~comments/*\".keys.note]\ndescription = \"n\"\n";
    let refused = fx
        .store
        .write_key_file(&actor(), KeyScope::Project("joedocs"), text, 0, None);
    assert!(
        matches!(&refused, Err(Error::Invalid { message, .. }) if message.contains('~')),
        "{refused:?}"
    );
}

/// JD-1 "Plan" with a sub-file `notes` (revision 2) and two comments, the
/// second a reply; returns the comment files' bytes.
fn commented(fx: &mut Fixture) -> Vec<Vec<u8>> {
    let id = plan(fx, "Plan");
    fx.store
        .create_file(
            &actor(),
            &NewFile {
                document_id: id.clone(),
                file: "notes".into(),
                content: "Notes\n".into(),
                ..NewFile::default()
            },
        )
        .unwrap();
    fx.store
        .add_comment(&keyed(), &comment(&id, "First."))
        .unwrap();
    fx.store
        .add_comment(
            &keyed(),
            &NewComment {
                reply_to: Some("JD-1-1"),
                ..comment(&id, "A reply.")
            },
        )
        .unwrap();
    comment_bytes(fx, "joedocs/plans/Plan")
}

fn comment_bytes(fx: &Fixture, folder: &str) -> Vec<Vec<u8>> {
    (1..=2)
        .map(|n| fs::read(fx.paths.home.join(format!("{folder}/~comments/{n}.md"))).unwrap())
        .collect()
}

fn clean(fx: &Fixture) {
    let report = fx.store.check().unwrap();
    assert_eq!(report.problems(), 0, "{report:?}");
}

#[test]
fn renaming_and_moving_carry_the_comments_in_their_one_commit() {
    let mut fx = fixture();
    let before = commented(&mut fx);
    clean(&fx);
    fx.store.rename(&actor(), "JD-1", "Renamed", None).unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/plans/Renamed"), before);
    assert!(!fx.paths.home.join("joedocs/plans/Plan").exists());
    let log = git_for(&fx.paths).log().unwrap();
    let changes = &log.last().unwrap().changes;
    for n in [1, 2] {
        for path in [
            format!("joedocs/plans/Plan/~comments/{n}.md"),
            format!("joedocs/plans/Renamed/~comments/{n}.md"),
        ] {
            assert!(
                changes.iter().any(|(_, p)| *p == path),
                "{path}: {changes:?}"
            );
        }
    }
    clean(&fx);
    fx.store
        .move_document(&actor(), "JD-1", "ideas", None)
        .unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/ideas/Renamed"), before);
    clean(&fx);
    fx.store.rename(&actor(), "JD-1", "renamed", None).unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/ideas/renamed"), before);
    clean(&fx);
    assert_eq!(fx.store.comments_of("JD-1").unwrap().len(), 2);
}

#[test]
fn archiving_takes_the_comments_out_and_unarchiving_brings_them_back() {
    let mut fx = fixture();
    let before = commented(&mut fx);
    fx.store.archive(&actor(), "JD-1", "done").unwrap();
    assert!(!fx.paths.home.join("joedocs/plans/Plan").exists());
    assert_eq!(fx.store.comments_of("JD-1").unwrap().len(), 2);
    clean(&fx);
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/plans/Plan"), before);
    clean(&fx);
    let refused = fx.store.add_comment(&keyed(), &comment("JD-1", "Third."));
    assert_eq!(refused.unwrap().number, 3);
}

#[test]
fn an_unarchived_document_in_another_folder_takes_its_comments_there() {
    let mut fx = fixture();
    let before = commented(&mut fx);
    fx.store.archive(&actor(), "JD-1", "done").unwrap();
    plan(&mut fx, "Plan");
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/plans/Plan (JD-1)"), before);
    clean(&fx);
}

#[test]
fn restores_leave_the_comments_as_they_are() {
    let mut fx = fixture();
    let before = commented(&mut fx);
    fx.store
        .update_file(
            &actor(),
            "JD-1",
            "notes",
            "Notes v2\n",
            &Fields::new(),
            None,
            None,
        )
        .unwrap();
    fx.store
        .restore_version(&actor(), "JD-1", 1, None, None)
        .unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/plans/Plan"), before);
    clean(&fx);
    fx.store.restore_file(&actor(), "JD-1", "notes", 2).unwrap();
    assert_eq!(comment_bytes(&fx, "joedocs/plans/Plan"), before);
    clean(&fx);
}

#[test]
fn check_knows_comment_files_and_reports_one_changed_or_gone() {
    let mut fx = fixture();
    commented(&mut fx);
    clean(&fx);
    let one = "joedocs/plans/Plan/~comments/1.md";
    let two = "joedocs/plans/Plan/~comments/2.md";
    fs::write(fx.paths.home.join(one), "---\nid: JD-1-1\n---\nChanged.\n").unwrap();
    fs::remove_file(fx.paths.home.join(two)).unwrap();
    let report = fx.store.check().unwrap();
    assert_eq!(
        report.drifted,
        [
            ("JD-1".to_owned(), one.to_owned()),
            ("JD-1".to_owned(), two.to_owned())
        ]
    );
    assert_eq!(report.unknown_files, Vec::<String>::new());
}

fn admin() -> Actor {
    Actor::new("ops", "joedocs-cli")
}

fn fields_of(fx: &Fixture, path: &str) -> (Fields, String) {
    let text = read(fx, path);
    let parsed = front_matter::parse(&text).unwrap();
    (parsed.fields, parsed.body.to_owned())
}

#[test]
fn only_the_author_edits_a_comment_matched_by_id() {
    let mut fx = fixture();
    commented(&mut fx);
    let path = "joedocs/plans/Plan/~comments/1.md";
    let (before, _) = fields_of(&fx, path);
    let commits = git_for(&fx.paths).log().unwrap().len();
    let renamed_key = Actor::new("laptop-2", "claude-code").with_key("k1");
    let edited = fx
        .store
        .edit_comment(&renamed_key, "JD-1-1", "First, edited.")
        .unwrap();
    assert_eq!(edited.comment_id, "JD-1-1");
    assert_eq!(edited.edited_at, fx.store.now());
    let (after, body) = fields_of(&fx, path);
    assert_eq!(body, "First, edited.");
    assert_eq!(after["edited_at"], edited.edited_at.as_str());
    assert_eq!(after["edited_by"], "laptop-2");
    for key in [
        "id",
        "document",
        "comment",
        "created",
        "created_by",
        "created_by_key",
        "client",
    ] {
        assert_eq!(after[key], before[key], "{key}");
    }
    let log = git_for(&fx.paths).log().unwrap();
    assert_eq!(log.len(), commits + 1);
    let last = log.last().unwrap();
    assert_eq!(last.subject, "Edit comment JD-1-1");
    assert_eq!(last.trailer("JoeDocs-Comment-Action"), Some("edit"));
    assert_eq!(last.trailer("JoeDocs-Document"), None);
    assert_eq!(fx.store.get("JD-1", None).unwrap().document.revision, 2);
    let row = &fx.store.comments_of("JD-1").unwrap()[0];
    assert_eq!(row.edited_by.as_deref(), Some("laptop-2"));

    for other in [
        Actor::new("laptop", "claude-code").with_key("k2"),
        Actor::new("laptop", "web").with_user("u-1"),
        admin(),
    ] {
        let refused = fx.store.edit_comment(&other, "JD-1-1", "Hijacked.");
        assert!(
            matches!(refused, Err(Error::CommentDenied(_))),
            "{refused:?}"
        );
    }
    let refused = fx.store.edit_comment(&keyed(), "JD-1-1", "First, edited.");
    assert!(
        matches!(
            &refused,
            Err(Error::Invalid {
                field: "content",
                ..
            })
        ),
        "{refused:?}"
    );
    for missing in ["JD-1-9", "JD-7-1"] {
        let refused = fx.store.edit_comment(&keyed(), missing, "x");
        assert!(
            matches!(refused, Err(Error::CommentNotFound(_))),
            "{refused:?}"
        );
    }
    let refused = fx.store.edit_comment(&keyed(), "JD-1-x", "x");
    assert!(
        matches!(
            &refused,
            Err(Error::Invalid {
                field: "comment_id",
                ..
            })
        ),
        "{refused:?}"
    );
    fs::write(fx.paths.home.join(path), "by hand").unwrap();
    let refused = fx.store.edit_comment(&keyed(), "JD-1-1", "Again.");
    assert!(
        matches!(refused, Err(Error::Integrity { .. })),
        "{refused:?}"
    );
}

#[test]
fn a_user_edits_their_own_web_comment_and_no_one_elses() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    let joe = Actor::new("joe", "web").with_user("u-1");
    fx.store.add_comment(&joe, &comment(&id, "Mine.")).unwrap();
    let ann = Actor::new("ann", "web").with_user("u-2");
    let refused = fx.store.edit_comment(&ann, "JD-1-1", "Hers.");
    assert!(
        matches!(refused, Err(Error::CommentDenied(_))),
        "{refused:?}"
    );
    fx.store
        .edit_comment(&joe, "JD-1-1", "Still mine.")
        .unwrap();
}

#[test]
fn removing_archives_the_comment_and_restoring_brings_it_back() {
    let mut fx = fixture();
    commented(&mut fx);
    fx.store
        .edit_comment(&keyed(), "JD-1-1", "Edited first.")
        .unwrap();
    let path = "joedocs/plans/Plan/~comments/1.md";
    let edited = fs::read(fx.paths.home.join(path)).unwrap();
    for refused in [
        fx.store.remove_comment(&keyed(), "JD-1-1", "spam"),
        fx.store.remove_comment(&admin(), "JD-1-1", "  "),
    ] {
        assert!(
            matches!(
                &refused,
                Err(Error::CommentDenied(_)
                    | Error::Invalid {
                        field: "reason",
                        ..
                    })
            ),
            "{refused:?}"
        );
    }
    let removed = fx
        .store
        .remove_comment(&admin(), "JD-1-1", "off topic")
        .unwrap();
    assert_eq!(removed.comment_id, "JD-1-1");
    assert!(!fx.paths.home.join(path).exists());
    let last = git_for(&fx.paths).log().unwrap().pop().unwrap();
    assert_eq!(last.subject, "Remove comment JD-1-1: off topic");
    assert_eq!(last.author, "ops");
    assert_eq!(last.trailer("JoeDocs-Comment-Action"), Some("remove"));
    let rows = fx.store.comments_of("JD-1").unwrap();
    assert_eq!(rows[0].removed_by.as_deref(), Some("ops"));
    assert_eq!(rows[0].removed_reason.as_deref(), Some("off topic"));
    assert_eq!((rows[1].number, rows[1].reply_to), (2, Some(1)));
    clean(&fx);

    let refused = fx.store.edit_comment(&keyed(), "JD-1-1", "Back?");
    assert!(
        matches!(refused, Err(Error::CommentRemoved(_))),
        "{refused:?}"
    );
    let reply = NewComment {
        reply_to: Some("JD-1-1"),
        ..comment("JD-1", "To a removed one.")
    };
    let refused = fx.store.add_comment(&keyed(), &reply);
    assert!(
        matches!(refused, Err(Error::CommentRemoved(_))),
        "{refused:?}"
    );
    let refused = fx.store.remove_comment(&admin(), "JD-1-1", "again");
    assert!(
        matches!(refused, Err(Error::CommentRemoved(_))),
        "{refused:?}"
    );
    let next = fx
        .store
        .add_comment(&keyed(), &comment("JD-1", "Third."))
        .unwrap();
    assert_eq!(next.number, 3);

    let refused = fx.store.restore_comment(&keyed(), "JD-1-1");
    assert!(
        matches!(refused, Err(Error::CommentDenied(_))),
        "{refused:?}"
    );
    let refused = fx.store.restore_comment(&admin(), "JD-1-2");
    assert!(
        matches!(
            &refused,
            Err(Error::Invalid {
                field: "comment_id",
                ..
            })
        ),
        "{refused:?}"
    );
    fx.store.rename(&actor(), "JD-1", "Renamed", None).unwrap();
    let restored = fx.store.restore_comment(&admin(), "JD-1-1").unwrap();
    assert_eq!(restored.comment_id, "JD-1-1");
    let back = "joedocs/plans/Renamed/~comments/1.md";
    assert_eq!(fs::read(fx.paths.home.join(back)).unwrap(), edited);
    let last = git_for(&fx.paths).log().unwrap().pop().unwrap();
    assert_eq!(last.subject, "Restore comment JD-1-1");
    assert_eq!(last.trailer("JoeDocs-Comment-Action"), Some("restore"));
    assert_eq!(fx.store.comments_of("JD-1").unwrap()[0].removed_at, None);
    clean(&fx);
    fx.store
        .edit_comment(&keyed(), "JD-1-1", "Edited again.")
        .unwrap();
    fx.store.add_comment(&keyed(), &reply).unwrap();
}

#[test]
fn restoring_is_refused_for_an_archived_document_or_an_unknown_file() {
    let mut fx = fixture();
    commented(&mut fx);
    fx.store.remove_comment(&admin(), "JD-1-2", "dup").unwrap();
    let path = fx.paths.home.join("joedocs/plans/Plan/~comments/2.md");
    fs::write(&path, "someone's file").unwrap();
    let refused = fx.store.restore_comment(&admin(), "JD-1-2");
    assert!(
        matches!(refused, Err(Error::Integrity { .. })),
        "{refused:?}"
    );
    fs::remove_file(&path).unwrap();
    fx.store.archive(&actor(), "JD-1", "done").unwrap();
    let refused = fx.store.restore_comment(&admin(), "JD-1-2");
    assert!(matches!(refused, Err(Error::Archived(_))), "{refused:?}");
    fx.store.unarchive(&actor(), "JD-1").unwrap();
    assert!(!path.exists(), "a removed comment stays removed");
    fx.store.restore_comment(&admin(), "JD-1-2").unwrap();
    assert!(path.exists());
    clean(&fx);
}

/// JD-137 AMD01-04 (JD-139 MED-04): the Comments tab's removed comments
/// are read from one pass over the history, each as it was just before its
/// latest removal, through renames of the document's folder.
#[test]
fn every_removed_comment_is_read_from_one_history_log() {
    let mut fx = fixture();
    let id = plan(&mut fx, "Plan");
    for text in ["One.", "Two.", "Three.", "Four."] {
        fx.store.add_comment(&keyed(), &comment(&id, text)).unwrap();
    }
    fx.store
        .remove_comment(&admin(), "JD-1-1", "first")
        .unwrap();
    fx.store.rename(&actor(), "JD-1", "Renamed", None).unwrap();
    fx.store
        .remove_comment(&admin(), "JD-1-2", "second")
        .unwrap();
    fx.store.restore_comment(&admin(), "JD-1-1").unwrap();
    fx.store
        .edit_comment(&keyed(), "JD-1-1", "One, edited.")
        .unwrap();
    fx.store.rename(&actor(), "JD-1", "Again", None).unwrap();
    fx.store
        .remove_comment(&admin(), "JD-1-1", "again")
        .unwrap();
    fx.store
        .remove_comment(&admin(), "JD-1-3", "third")
        .unwrap();
    let one_by_one: Vec<String> = ["JD-1-1", "JD-1-2", "JD-1-3"]
        .into_iter()
        .map(|c| fx.store.removed_comment_text(c).unwrap())
        .collect();
    fx.logs.store(0, Ordering::SeqCst);
    let texts = fx.store.removed_comment_texts("JD-1").unwrap();
    assert_eq!(fx.logs.load(Ordering::SeqCst), 1, "one history log");
    assert_eq!(texts.keys().copied().collect::<Vec<_>>(), [1, 2, 3]);
    for (n, expected) in (1..=3).zip(&one_by_one) {
        let text = texts[&n].as_ref().unwrap();
        assert_eq!(text, expected, "comment {n}");
    }
    let bodies: Vec<String> = (1..=3)
        .map(|n| {
            let text = texts[&n].as_ref().unwrap();
            front_matter::parse(text).unwrap().body.to_owned()
        })
        .collect();
    assert_eq!(bodies, ["One, edited.", "Two.", "Three."]);
    // None removed: no history read at all.
    let other = plan(&mut fx, "Other");
    fx.store
        .add_comment(&keyed(), &comment(&other, "Live."))
        .unwrap();
    fx.logs.store(0, Ordering::SeqCst);
    assert!(fx.store.removed_comment_texts(&other).unwrap().is_empty());
    assert_eq!(fx.logs.load(Ordering::SeqCst), 0);
}

/// JD-138 STEP-05 (D-11): live comment counts for many documents, removed
/// comments not counted, read with the comments table's unique index in
/// one grouped query per 500 IDs.
#[test]
fn comment_counts_are_grouped_and_leave_out_removed_comments() {
    let mut fx = fixture();
    let one = plan(&mut fx, "One");
    let two = plan(&mut fx, "Two");
    let none = plan(&mut fx, "None");
    for (id, text) in [(&one, "a"), (&one, "b"), (&two, "c"), (&two, "d")] {
        fx.store.add_comment(&keyed(), &comment(id, text)).unwrap();
    }
    let admin = Actor::new("ops", "joedocs-cli");
    fx.store
        .remove_comment(&admin, &format!("{two}-2"), "off topic")
        .unwrap();
    // More IDs than one chunk: the documents' own, past the 500th.
    let mut ids: Vec<String> = (1..=1200).map(|n| format!("JD-{}", n + 1000)).collect();
    ids.extend([one.clone(), two.clone(), none.clone()]);
    let counts = fx.store.comment_counts(&ids).unwrap();
    assert_eq!(
        counts,
        [(one, 2), (two, 1)]
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>()
    );
    assert_eq!(fx.store.comment_counts(&[]).unwrap().len(), 0);
    // The plan: a search of the unique (document_id, number) index.
    let plan: Vec<String> = fx
        .store
        .conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT document_id, count(*) FROM comments
             WHERE removed_at IS NULL AND document_id IN (?, ?) GROUP BY document_id",
        )
        .unwrap()
        .query_map(["JD-1", "JD-2"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("USING INDEX sqlite_autoindex_comments_1")),
        "{plan:?}"
    );
}
