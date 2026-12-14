//! Store tests of JD-137 amendment 01 (AMD01-REQ-01, JD-139 MAJ-01): a
//! comment file changed by hand stops every write that makes a revision of
//! its document, as a sub-file changed by hand does, so no revision commits
//! it under the writer's name.

use super::super::*;
use super::{Fixture, actor, fixture, git_for, new_doc};
use crate::document::front_matter::Fields;

const FOLDER: &str = "joedocs/plans/Plan";
const COMMENT: &str = "joedocs/plans/Plan/~comments/1.md";

/// JD-1 "Plan" (revision 2) with a sub-file `notes` and one comment.
fn commented(fx: &mut Fixture) {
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
        .add_comment(
            &Actor::new("laptop", "claude-code").with_key("k1"),
            &NewComment {
                document_id: &id,
                content: "First.",
                reply_to: None,
            },
        )
        .unwrap();
}

/// A write that makes a new revision of JD-1.
type Write = fn(&mut Store) -> Result<(), Error>;

/// Every kind of write the amendment names, by name.
fn writes() -> Vec<(&'static str, Write)> {
    vec![
        ("update", |s| {
            s.update(
                &actor(),
                Update {
                    id: "JD-1".into(),
                    content: "New body.\n".into(),
                    expected_revision: 2,
                    front_matter: Fields::new(),
                    summary: None,
                },
            )
            .map(drop)
        }),
        ("rename", |s| {
            s.rename(&actor(), "JD-1", "Renamed", None).map(drop)
        }),
        ("case-only rename", |s| {
            s.rename(&actor(), "JD-1", "plan", None).map(drop)
        }),
        ("type move", |s| {
            s.move_document(&actor(), "JD-1", "ideas", None).map(drop)
        }),
        ("sub-file write", |s| {
            s.write_files(
                &actor(),
                &WriteFiles {
                    document_id: "JD-1".into(),
                    files: vec![FileWrite {
                        file: "notes".into(),
                        content: "Notes v2\n".into(),
                        front_matter: Fields::new(),
                    }],
                    ..WriteFiles::default()
                },
            )
            .map(drop)
        }),
        ("sub-file update", |s| {
            s.update_file(
                &actor(),
                "JD-1",
                "notes",
                "Notes v3\n",
                &Fields::new(),
                None,
                None,
            )
            .map(drop)
        }),
        ("new file", |s| {
            s.create_file(
                &actor(),
                &NewFile {
                    document_id: "JD-1".into(),
                    file: "more".into(),
                    content: "More\n".into(),
                    ..NewFile::default()
                },
            )
            .map(drop)
        }),
        ("file archive", |s| {
            s.archive_file(&actor(), "JD-1", "notes", None, None)
                .map(drop)
        }),
        ("folder restore", |s| {
            s.restore_version(&actor(), "JD-1", 1, None, None).map(drop)
        }),
    ]
}

fn head(fx: &Fixture) -> usize {
    git_for(&fx.paths).log().unwrap().len()
}

fn drifted(fx: &Fixture) -> Vec<(String, String)> {
    fx.store.check().unwrap().drifted
}

#[test]
fn a_comment_changed_by_hand_stops_every_revision() {
    let tampered = [
        "---\nid: JD-1-1\n---\nChanged by hand.\n",
        "---\nid: [JD-1-1\nnot front matter\n",
    ];
    for text in tampered {
        for (name, write) in writes() {
            let mut fx = fixture();
            commented(&mut fx);
            fs::write(fx.paths.home.join(COMMENT), text).unwrap();
            let before = head(&fx);
            let refused = write(&mut fx.store);
            assert!(
                matches!(&refused, Err(Error::Integrity { path, .. }) if path == COMMENT),
                "{name}: {refused:?}"
            );
            assert_eq!(head(&fx), before, "{name}: a commit was made");
            assert_eq!(
                fs::read_to_string(fx.paths.home.join(COMMENT)).unwrap(),
                text,
                "{name}"
            );
            assert!(
                fx.paths.home.join(FOLDER).join("notes.md").exists(),
                "{name}"
            );
            let drift = vec![("JD-1".to_owned(), COMMENT.to_owned())];
            assert_eq!(drifted(&fx), drift, "{name}");
            fx.store.reindex().unwrap();
            assert_eq!(fx.store.comments_of("JD-1").unwrap().len(), 1, "{name}");
            assert_eq!(drifted(&fx), drift, "{name}: reindex took the hand edit");
        }
    }
}

#[test]
fn an_intact_comment_lets_every_revision_through() {
    for (name, write) in writes() {
        let mut fx = fixture();
        commented(&mut fx);
        let before = head(&fx);
        write(&mut fx.store).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(head(&fx), before + 1, "{name}");
        assert_eq!(drifted(&fx), Vec::<(String, String)>::new(), "{name}");
    }
}
