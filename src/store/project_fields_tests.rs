//! Store tests of the project fields (JD-124 STEP-08, REQ-10):
//! `git_origin` and `agent_profile` in the project key file's `[project]`
//! table (one commit), `owner` in the database, each set and cleared.

use super::super::*;
use super::{actor, fixture};
use crate::auth::OsRandom;

fn set<'a>(
    git_origin: FieldChange<'a>,
    agent_profile: FieldChange<'a>,
    owner: FieldChange<'a>,
) -> ProjectFieldsChange<'a> {
    ProjectFieldsChange {
        git_origin,
        agent_profile,
        owner,
    }
}

#[test]
fn fields_are_unset_on_a_new_project() {
    let fx = fixture();
    assert_eq!(
        fx.store.project_fields("joedocs").unwrap(),
        ProjectFields::default()
    );
    assert!(matches!(
        fx.store.project_fields("nope"),
        Err(Error::ProjectNotFound(_))
    ));
}

#[test]
fn key_file_fields_are_one_commit_and_keep_the_rest_of_the_file() {
    let mut fx = fixture();
    fx.store
        .write_key_file(
            &actor(),
            KeyScope::Project("joedocs"),
            "version = 1\n# Our keys\n[keys.team]\ndescription = \"t\"\n",
            0,
            None,
        )
        .unwrap();
    let outcome = fx
        .store
        .set_project_fields(
            &actor(),
            "joedocs",
            &set(
                FieldChange::Set("git@github.com:joelee/joedocs-mcp.git"),
                FieldChange::Set("Rust, test first"),
                FieldChange::Keep,
            ),
        )
        .unwrap();
    assert_eq!(outcome.revision, Some(2));
    assert_eq!(outcome.changed, ["git_origin", "agent_profile"]);
    let text = fx
        .store
        .key_file(KeyScope::Project("joedocs"))
        .unwrap()
        .1
        .unwrap();
    assert!(
        text.starts_with("version = 1\n# Our keys\n[keys.team]\n"),
        "{text}"
    );
    assert_eq!(
        fx.store.project_fields("joedocs").unwrap(),
        ProjectFields {
            git_origin: Some("git@github.com:joelee/joedocs-mcp.git".into()),
            agent_profile: Some("Rust, test first".into()),
            owner: None,
        }
    );
    // Clearing both removes the table.
    let cleared = fx
        .store
        .set_project_fields(
            &actor(),
            "joedocs",
            &set(FieldChange::Clear, FieldChange::Clear, FieldChange::Keep),
        )
        .unwrap();
    assert_eq!(cleared.revision, Some(3));
    let text = fx
        .store
        .key_file(KeyScope::Project("joedocs"))
        .unwrap()
        .1
        .unwrap();
    assert!(!text.contains("[project]"), "{text}");
    assert_eq!(fx.store.check().unwrap().problems(), 0);
}

#[test]
fn a_project_without_a_key_file_gains_one() {
    let mut fx = fixture();
    fx.store
        .set_project_fields(
            &actor(),
            "joedocs",
            &set(
                FieldChange::Set("https://github.com/a/b"),
                FieldChange::Keep,
                FieldChange::Keep,
            ),
        )
        .unwrap();
    let text = fx
        .store
        .key_file(KeyScope::Project("joedocs"))
        .unwrap()
        .1
        .unwrap();
    assert_eq!(
        text,
        "version = 1\n\n[project]\ngit_origin = \"https://github.com/a/b\"\n"
    );
}

#[test]
fn the_owner_is_a_user_set_by_name() {
    let mut fx = fixture();
    fx.store
        .create_user("alice", "$argon2id$one-time", &OsRandom)
        .unwrap();
    let outcome = fx
        .store
        .set_project_fields(
            &actor(),
            "joedocs",
            &set(
                FieldChange::Keep,
                FieldChange::Keep,
                FieldChange::Set("alice"),
            ),
        )
        .unwrap();
    assert_eq!((outcome.revision, outcome.changed), (None, vec!["owner"]));
    assert_eq!(
        fx.store.project_fields("joedocs").unwrap().owner.as_deref(),
        Some("alice")
    );
    // The project revision did not move: no commit for the owner.
    assert_eq!(
        fx.store.project_revisions().unwrap().get("joedocs"),
        Some(&0)
    );
    fx.store
        .set_project_fields(
            &actor(),
            "joedocs",
            &set(FieldChange::Keep, FieldChange::Keep, FieldChange::Clear),
        )
        .unwrap();
    assert_eq!(fx.store.project_fields("joedocs").unwrap().owner, None);
}

#[test]
fn bad_values_unknown_users_and_empty_changes_are_refused_before_writing() {
    let mut fx = fixture();
    fx.store
        .create_user("gone", "$argon2id$one-time", &OsRandom)
        .unwrap();
    fx.store.remove_user("gone").unwrap();
    let refused = |fx: &mut super::Fixture, change: ProjectFieldsChange<'_>| {
        fx.store
            .set_project_fields(&actor(), "joedocs", &change)
            .unwrap_err()
    };
    let field = |e: Error| match e {
        Error::Invalid { field, message } => format!("{field}: {message}"),
        Error::UserNotFound(name) => format!("user not found: {name}"),
        other => format!("{other:?}"),
    };
    let bad_url = refused(
        &mut fx,
        set(
            FieldChange::Set("https://user:token@github.com/a/b"),
            FieldChange::Set("Fine"),
            FieldChange::Keep,
        ),
    );
    assert!(field(bad_url).starts_with("git_origin: must not hold user information"));
    // A token in a query or fragment (JD-124 AMD01-REQ-01), not repeated back.
    for url in [
        "https://github.com/a/b.git?private_token=secret-value",
        "https://github.com/a/b#secret-value",
    ] {
        let message = field(refused(
            &mut fx,
            set(FieldChange::Set(url), FieldChange::Keep, FieldChange::Keep),
        ));
        assert!(
            message.starts_with("git_origin: must not hold a query or fragment"),
            "{message}"
        );
        assert!(!message.contains("secret-value"), "{message}");
    }
    let key_file = fx
        .store
        .write_key_file(
            &actor(),
            KeyScope::Project("joedocs"),
            "version = 1\n[project]\ngit_origin = \"https://github.com/a/b?private_token=secret-value\"\n",
            0,
            None,
        )
        .unwrap_err();
    let message = field(key_file);
    assert!(
        message.contains("must not hold a query or fragment"),
        "{message}"
    );
    assert!(!message.contains("secret-value"), "{message}");
    let bad_profile = refused(
        &mut fx,
        set(
            FieldChange::Keep,
            FieldChange::Set("two\nlines"),
            FieldChange::Keep,
        ),
    );
    assert!(field(bad_profile).starts_with("agent_profile: must be one line"));
    let unknown = refused(
        &mut fx,
        set(
            FieldChange::Set("https://github.com/a/b"),
            FieldChange::Keep,
            FieldChange::Set("nobody"),
        ),
    );
    assert_eq!(field(unknown), "user not found: nobody");
    let removed = refused(
        &mut fx,
        set(
            FieldChange::Keep,
            FieldChange::Keep,
            FieldChange::Set("gone"),
        ),
    );
    assert!(field(removed).contains("was removed"));
    let nothing = refused(
        &mut fx,
        set(FieldChange::Keep, FieldChange::Keep, FieldChange::Keep),
    );
    assert!(field(nothing).contains("nothing to change"));
    // Nothing was written.
    assert_eq!(
        fx.store.project_revisions().unwrap().get("joedocs"),
        Some(&0)
    );
    assert_eq!(
        fx.store.project_fields("joedocs").unwrap(),
        ProjectFields::default()
    );
}
