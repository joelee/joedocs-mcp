//! Store tests of a user's email (JD-148 AMD01-REQ-12, AMD01-D-08).

use super::super::*;
use super::{Fixture, fixture};
use crate::auth::OsRandom;

fn with_bob() -> Fixture {
    let mut fx = fixture();
    fx.store
        .create_user_as("bob", GlobalRole::Reader, "$argon2id$x", &OsRandom)
        .unwrap();
    fx
}

/// Marks bob's email validated, as a later feature will.
fn validate(fx: &Fixture) {
    fx.store
        .conn
        .execute(
            "UPDATE users SET email_validated_on = '2026-12-19T00:00:00Z' WHERE name = 'bob'",
            [],
        )
        .unwrap();
}

fn refused_field(error: Error) -> String {
    match error {
        Error::Invalid { field, .. } => field.to_owned(),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_valid_email_is_trimmed_and_stored_as_given() {
    let mut fx = with_bob();
    assert_eq!(fx.store.user("bob").unwrap().email, None);
    let row = fx
        .store
        .set_user_email("bob", Some("  Bob.Smith+jd@Example.COM \n"))
        .unwrap();
    assert_eq!(row.email.as_deref(), Some("Bob.Smith+jd@Example.COM"));
    assert_eq!(row.email_validated_on, None);
    assert_eq!(
        fx.store.user("bob").unwrap().email.as_deref(),
        Some("Bob.Smith+jd@Example.COM")
    );
    // Emails are not unique.
    fx.store
        .create_user_as("carl", GlobalRole::Reader, "$argon2id$x", &OsRandom)
        .unwrap();
    fx.store
        .set_user_email("carl", Some("Bob.Smith+jd@Example.COM"))
        .unwrap();
}

#[test]
fn an_invalid_email_is_refused_naming_the_field_and_nothing_changes() {
    let mut fx = with_bob();
    fx.store
        .set_user_email("bob", Some("bob@example.com"))
        .unwrap();
    let long = format!("{}@example.com", "b".repeat(243));
    assert_eq!(long.chars().count(), 255);
    for bad in [
        "",
        "   ",
        "bob.example.com",
        "bob@@example.com",
        "bob@one@example.com",
        "@example.com",
        "bob@",
        "bob smith@example.com",
        "bob@exa\tmple.com",
        "bob@example.com\u{7}",
        long.as_str(),
    ] {
        let refused = fx.store.set_user_email("bob", Some(bad)).unwrap_err();
        assert_eq!(refused_field(refused), "email", "{bad:?}");
    }
    assert_eq!(
        fx.store.user("bob").unwrap().email.as_deref(),
        Some("bob@example.com")
    );
    let longest = format!("{}@example.com", "b".repeat(242));
    assert_eq!(longest.chars().count(), 254);
    fx.store.set_user_email("bob", Some(&longest)).unwrap();
}

#[test]
fn the_same_email_keeps_its_validation_and_a_change_or_clear_drops_it() {
    let mut fx = with_bob();
    fx.store
        .set_user_email("bob", Some("bob@example.com"))
        .unwrap();
    validate(&fx);
    let same = fx
        .store
        .set_user_email("bob", Some(" bob@example.com "))
        .unwrap();
    assert_eq!(
        same.email_validated_on.as_deref(),
        Some("2026-12-19T00:00:00Z")
    );
    let changed = fx
        .store
        .set_user_email("bob", Some("robert@example.com"))
        .unwrap();
    assert_eq!(changed.email.as_deref(), Some("robert@example.com"));
    assert_eq!(changed.email_validated_on, None);
    validate(&fx);
    let cleared = fx.store.set_user_email("bob", None).unwrap();
    assert_eq!((cleared.email, cleared.email_validated_on), (None, None));
}

#[test]
fn an_unknown_or_removed_user_has_no_email_to_set() {
    let mut fx = with_bob();
    assert!(matches!(
        fx.store.set_user_email("nobody", Some("a@example.com")),
        Err(Error::UserNotFound(_))
    ));
    fx.store.remove_user("bob").unwrap();
    assert!(
        fx.store
            .set_user_email("bob", Some("a@example.com"))
            .is_err()
    );
}
