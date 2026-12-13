//! Store tests of comments (JD-137 STEP-06): adding one, its number, its
//! file and its commit, and what is refused.

use super::super::*;
use super::{Fixture, actor, fixture, git_for, new_doc, read};
use crate::document::front_matter;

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
