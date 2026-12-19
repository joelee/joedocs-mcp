//! Store tests of the roles (JD-148 STEP-01): global and project roles,
//! the effective role, the last active global admin (REQ-08) and the
//! owner rule (REQ-06).

use super::super::*;
use super::{Fixture, actor, fixture, new_doc};
use crate::auth::OsRandom;

/// Creates `name` with `role`, set up so they can sign in (an active user).
fn active(fx: &mut Fixture, name: &str, role: GlobalRole) {
    fx.store
        .create_user_as(name, role, "$argon2id$one-time", &OsRandom)
        .unwrap();
    fx.store
        .conn
        .execute(
            "UPDATE users SET totp_enrolled_at = 't', must_change_password = 0,
                 initial_password_until = NULL WHERE name = ?1",
            [name],
        )
        .unwrap();
}

fn message(error: Error) -> String {
    match error {
        Error::Invalid { field, message } => format!("{field}: {message}"),
        other => format!("{other:?}"),
    }
}

fn owner(name: &str) -> ProjectFieldsChange<'_> {
    ProjectFieldsChange {
        owner: FieldChange::Set(name),
        ..ProjectFieldsChange::default()
    }
}

#[test]
fn users_are_created_with_a_role_and_admin_by_default() {
    let mut fx = fixture();
    let made = fx
        .store
        .create_user("alice", "$argon2id$x", &OsRandom)
        .unwrap();
    assert_eq!(made.row.role, GlobalRole::Admin);
    let made = fx
        .store
        .create_user_as("bob", GlobalRole::Reader, "$argon2id$x", &OsRandom)
        .unwrap();
    assert_eq!(made.row.role, GlobalRole::Reader);
    assert_eq!(fx.store.user("bob").unwrap().role, GlobalRole::Reader);
}

#[test]
fn a_users_roles_are_their_global_role_and_project_roles() {
    let mut fx = fixture();
    fx.store.add_project("beta", "BE", None).unwrap();
    active(&mut fx, "root", GlobalRole::Admin);
    active(&mut fx, "bob", GlobalRole::Reader);
    fx.store
        .set_project_role("root", "beta", "bob", Some(Role::NoAccess))
        .unwrap();
    let bob = Admin::User(fx.store.user("bob").unwrap());
    let roles = fx.store.roles(&bob).unwrap();
    assert_eq!(roles.global(), GlobalRole::Reader);
    assert_eq!(roles.on("joedocs"), Role::Reader);
    assert_eq!(roles.on("beta"), Role::NoAccess);
    assert_eq!(roles.visible().into_iter().collect::<Vec<_>>(), ["joedocs"]);
    // A project role on a project is replaced, then cleared.
    let listing = fx
        .store
        .set_project_role("root", "beta", "bob", Some(Role::Writer))
        .unwrap();
    assert_eq!(
        (listing.project_role, listing.role),
        (Some(Role::Writer), Role::Writer)
    );
    let cleared = fx
        .store
        .set_project_role("root", "beta", "bob", None)
        .unwrap();
    assert_eq!((cleared.project_role, cleared.role), (None, Role::Reader));
    assert!(fx.store.roles(&bob).unwrap().sees_all());
    // An admin token is a global admin.
    let token = Admin::Token(crate::db::AdminTokenRow {
        id: "t".into(),
        name: "ops".into(),
        created_at: "t".into(),
        last_used_at: None,
        revoked_at: None,
        failed_logins: 0,
        locked_until: None,
    });
    assert!(fx.store.roles(&token).unwrap().is_global_admin());
    assert_eq!(token.global_role(), GlobalRole::Admin);
}

#[test]
fn a_projects_roles_list_everyone_but_global_admins_and_removed_users() {
    let mut fx = fixture();
    active(&mut fx, "root", GlobalRole::Admin);
    for (name, role) in [
        ("bob", GlobalRole::Reader),
        ("carol", GlobalRole::Writer),
        ("dan", GlobalRole::NoAccess),
        ("gone", GlobalRole::Reader),
    ] {
        fx.store
            .create_user_as(name, role, "$argon2id$x", &OsRandom)
            .unwrap();
    }
    fx.store.remove_user("gone").unwrap();
    fx.store
        .set_project_role("root", "joedocs", "dan", Some(Role::CommentOnly))
        .unwrap();
    let listed = fx.store.project_roles("joedocs").unwrap();
    let rows: Vec<_> = listed
        .iter()
        .map(|l| (l.user.as_str(), l.global, l.project_role, l.role))
        .collect();
    assert_eq!(
        rows,
        [
            ("bob", GlobalRole::Reader, None, Role::Reader),
            ("carol", GlobalRole::Writer, None, Role::Writer),
            (
                "dan",
                GlobalRole::NoAccess,
                Some(Role::CommentOnly),
                Role::CommentOnly
            ),
        ]
    );
    // A global admin is never given a project role; a removed user neither.
    assert!(
        message(
            fx.store
                .set_project_role("root", "joedocs", "root", Some(Role::Reader))
                .unwrap_err()
        )
        .starts_with("user: user root is a global admin")
    );
    assert!(
        fx.store
            .set_project_role("root", "joedocs", "gone", Some(Role::Reader))
            .is_err()
    );
    assert!(matches!(
        fx.store.project_roles("nope"),
        Err(Error::ProjectNotFound(_))
    ));
    assert!(matches!(
        fx.store.set_project_role("root", "nope", "bob", None),
        Err(Error::ProjectNotFound(_))
    ));
}

#[test]
fn the_last_active_global_admin_cannot_be_lowered_disabled_or_removed() {
    let mut fx = fixture();
    active(&mut fx, "root", GlobalRole::Admin);
    // A global admin still setting up is not active, so does not count.
    fx.store
        .create_user("pending", "$argon2id$x", &OsRandom)
        .unwrap();
    for refused in [
        fx.store
            .set_user_role("root", GlobalRole::Writer)
            .map(|set| set.user),
        fx.store.disable_user("root"),
        fx.store.remove_user("root"),
    ] {
        let text = message(refused.unwrap_err());
        assert!(text.contains("the last active global admin"), "{text}");
    }
    assert_eq!(fx.store.user("root").unwrap().role, GlobalRole::Admin);
    // Raising, or keeping, is always allowed.
    fx.store.set_user_role("root", GlobalRole::Admin).unwrap();
    // With another active admin, either may go.
    active(&mut fx, "second", GlobalRole::Admin);
    fx.store.set_user_role("root", GlobalRole::Reader).unwrap();
    assert!(fx.store.disable_user("second").is_err());
    fx.store.set_user_role("root", GlobalRole::Admin).unwrap();
    fx.store.disable_user("second").unwrap();
    // A disabled admin is not active either.
    assert!(fx.store.remove_user("root").is_err());
    // A user who is not an admin is never held back by the rule.
    fx.store
        .set_user_role("pending", GlobalRole::NoAccess)
        .unwrap();
    fx.store.remove_user("pending").unwrap();
}

#[test]
fn a_projects_owner_must_be_and_stay_one_of_its_admins() {
    let mut fx = fixture();
    active(&mut fx, "root", GlobalRole::Admin);
    active(&mut fx, "ann", GlobalRole::Writer);
    // A writer is not an admin of the project, so cannot own it.
    let text = message(
        fx.store
            .set_project_fields(&actor(), "joedocs", &owner("ann"))
            .unwrap_err(),
    );
    assert!(
        text.starts_with("owner: user ann is not an admin of project joedocs"),
        "{text}"
    );
    // A project admin can.
    fx.store
        .set_project_role("root", "joedocs", "ann", Some(Role::Admin))
        .unwrap();
    fx.store
        .set_project_fields(&actor(), "joedocs", &owner("ann"))
        .unwrap();
    // While she owns it, she stays its admin.
    for refused in [
        fx.store
            .set_project_role("root", "joedocs", "ann", Some(Role::Writer))
            .map(|_| ()),
        fx.store
            .set_project_role("root", "joedocs", "ann", None)
            .map(|_| ()),
        fx.store.disable_user("ann").map(|_| ()),
        fx.store.remove_user("ann").map(|_| ()),
    ] {
        let text = message(refused.unwrap_err());
        assert!(
            text.contains("owns project joedocs") && text.contains("change the project's owner"),
            "{text}"
        );
    }
    // A global role change that keeps her project role keeps her admin.
    fx.store.set_user_role("ann", GlobalRole::Reader).unwrap();
    // A global admin owner lowered to a role that leaves them below admin
    // there is refused.
    fx.store
        .set_project_fields(&actor(), "joedocs", &owner("root"))
        .unwrap();
    active(&mut fx, "other", GlobalRole::Admin);
    let text = message(
        fx.store
            .set_user_role("root", GlobalRole::Writer)
            .unwrap_err(),
    );
    assert!(
        text.starts_with("role: user root owns project joedocs"),
        "{text}"
    );
    // Once the owner changes, the old owner can go.
    fx.store
        .set_project_fields(&actor(), "joedocs", &owner("other"))
        .unwrap();
    fx.store.set_user_role("root", GlobalRole::Writer).unwrap();
    fx.store.disable_user("ann").unwrap();
}

#[test]
fn a_documents_project_is_found_live_or_archived_and_a_project_by_name_or_key() {
    let mut fx = fixture();
    let live = fx.store.create(&actor(), new_doc("Live")).unwrap();
    let gone = fx.store.create(&actor(), new_doc("Gone")).unwrap();
    fx.store.archive(&actor(), &gone.id, "old").unwrap();
    assert_eq!(
        fx.store.document_project(&live.id).unwrap().as_deref(),
        Some("joedocs")
    );
    assert_eq!(
        fx.store.document_project(&gone.id).unwrap().as_deref(),
        Some("joedocs")
    );
    assert_eq!(
        fx.store
            .document_project(&live.id.to_lowercase())
            .unwrap()
            .as_deref(),
        Some("joedocs"),
        "the ID in any case"
    );
    assert_eq!(fx.store.document_project("JD-999").unwrap(), None);
    assert_eq!(fx.store.document_project("not an id").unwrap(), None);
    assert_eq!(
        fx.store.project_name("joedocs").unwrap().as_deref(),
        Some("joedocs")
    );
    assert_eq!(
        fx.store.project_name("JD").unwrap().as_deref(),
        Some("joedocs")
    );
    assert_eq!(fx.store.project_name("nope").unwrap(), None);
}

// --- JD-148 amendment 01 ----------------------------------------------------

#[test]
fn becoming_a_global_admin_clears_the_users_project_roles() {
    let mut fx = fixture();
    fx.store.add_project("beta", "BE", None).unwrap();
    active(&mut fx, "root", GlobalRole::Admin);
    active(&mut fx, "bob", GlobalRole::Reader);
    fx.store
        .set_project_role("root", "joedocs", "bob", Some(Role::NoAccess))
        .unwrap();
    fx.store
        .set_project_role("root", "beta", "bob", Some(Role::Admin))
        .unwrap();
    let promoted = fx.store.set_user_role("bob", GlobalRole::Admin).unwrap();
    assert_eq!(promoted.cleared, 2);
    assert_eq!(promoted.user.role, GlobalRole::Admin);
    let lowered = fx.store.set_user_role("bob", GlobalRole::Reader).unwrap();
    assert_eq!(lowered.cleared, 0);
    let bob = Admin::User(fx.store.user("bob").unwrap());
    let roles = fx.store.roles(&bob).unwrap();
    assert_eq!(roles.on("joedocs"), Role::Reader);
    assert_eq!(roles.on("beta"), Role::Reader);
    assert_eq!(
        crate::db::project_roles_of(&fx.store.conn, &fx.store.user("bob").unwrap().id).unwrap(),
        []
    );
    // Setting admin again on an admin clears nothing.
    let again = fx.store.set_user_role("root", GlobalRole::Admin).unwrap();
    assert_eq!(again.cleared, 0);
}

#[test]
fn a_remote_reset_of_the_last_active_global_admin_is_refused() {
    let mut fx = fixture();
    active(&mut fx, "root", GlobalRole::Admin);
    active(&mut fx, "bob", GlobalRole::Reader);
    for what in ["reset the password of", "reset the authenticator of"] {
        let text = message(fx.store.refuse_remote_reset("root", what).unwrap_err());
        assert!(
            text.contains(&format!(
                "cannot {what} user root, the last active global admin"
            )),
            "{text}"
        );
        // Anyone else may be reset, and an unknown name is left to the reset.
        fx.store.refuse_remote_reset("bob", what).unwrap();
        fx.store.refuse_remote_reset("nobody", what).unwrap();
    }
    active(&mut fx, "second", GlobalRole::Admin);
    fx.store
        .refuse_remote_reset("root", "reset the password of")
        .unwrap();
}
