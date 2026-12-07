//! Store tests of a user's project sets (JD-100 STEP-01): reading the field
//! with its defaults, the name and project rules, the ID rule (D-05), and a
//! removed user's settings.

use std::cell::Cell;

use super::super::*;
use super::{Fixture, captured_logs, fixture};
use crate::auth::{CountingRandom, OsRandom, RandomError, RandomSource};

/// A random source whose every request starts one higher than the last.
struct Stepping(Cell<u8>);

impl RandomSource for Stepping {
    fn fill(&self, buf: &mut [u8]) -> Result<(), RandomError> {
        let seed = self.0.get();
        self.0.set(seed.wrapping_add(1));
        CountingRandom(seed).fill(buf)
    }
}

fn with_user() -> (Fixture, String) {
    let mut fx = fixture();
    fx.store.add_project("alpha", "AL", None).unwrap();
    fx.store.add_project("beta", "BE", None).unwrap();
    let user = fx
        .store
        .create_user("alice", "$argon2id$one-time", &OsRandom)
        .unwrap();
    (fx, user.row.id)
}

fn names(projects: &[&str]) -> Vec<String> {
    projects.iter().map(|p| (*p).to_owned()).collect()
}

fn write_field(fx: &Fixture, user: &str, text: &str) {
    fx.store
        .conn
        .execute(
            "UPDATE users SET web_ui_config = ?2 WHERE id = ?1",
            [user, text],
        )
        .unwrap();
}

fn field(fx: &Fixture, user: &str) -> String {
    crate::db::web_ui_config(&fx.store.conn, user)
        .unwrap()
        .unwrap()
}

#[test]
fn a_new_user_has_no_sets_and_all_projects() {
    let (fx, user) = with_user();
    assert_eq!(
        fx.store.project_sets(&user).unwrap(),
        ProjectSets::default()
    );
    assert!(matches!(
        fx.store.project_sets("nobody"),
        Err(Error::UserNotFound(_))
    ));
}

#[test]
fn a_set_is_saved_with_a_server_id_and_read_back_in_name_order() {
    let (mut fx, user) = with_user();
    let random = Stepping(Cell::new(1));
    let work = fx
        .store
        .create_project_set(&user, "  work  ", &names(&["beta", "alpha"]), &random)
        .unwrap();
    assert_eq!(work, "s010203040506");
    let home = fx
        .store
        .create_project_set(&user, "Home", &[], &random)
        .unwrap();
    fx.store.set_active_project_set(&user, Some(&work)).unwrap();
    let sets = fx.store.project_sets(&user).unwrap();
    assert_eq!(
        sets.sets,
        [
            ProjectSet {
                id: home,
                name: "Home".into(),
                projects: vec![],
            },
            ProjectSet {
                id: work.clone(),
                name: "work".into(),
                projects: names(&["alpha", "beta"]),
            },
        ]
    );
    assert_eq!(sets.active_set().map(|set| set.name.as_str()), Some("work"));
    fx.store.set_active_project_set(&user, None).unwrap();
    assert_eq!(fx.store.project_sets(&user).unwrap().active_set(), None);
}

#[test]
fn a_clashing_id_is_drawn_again_at_most_three_times() {
    let (mut fx, user) = with_user();
    let same = CountingRandom(7);
    fx.store
        .create_project_set(&user, "One", &[], &same)
        .unwrap();
    let error = fx
        .store
        .create_project_set(&user, "Two", &[], &same)
        .unwrap_err();
    assert!(
        error.to_string().contains("could not choose an ID"),
        "{error}"
    );
    let stepping = Stepping(Cell::new(7));
    fx.store
        .create_project_set(&user, "Two", &[], &stepping)
        .unwrap();
    assert_eq!(fx.store.project_sets(&user).unwrap().sets.len(), 2);
}

#[test]
fn names_and_projects_that_break_a_rule_are_refused_with_nothing_changed() {
    let (mut fx, user) = with_user();
    let id = fx
        .store
        .create_project_set(&user, "Work", &names(&["alpha"]), &OsRandom)
        .unwrap();
    let before = field(&fx, &user);
    let long = "x".repeat(MAX_SET_NAME_CHARS + 1);
    let cases: [(&str, Vec<String>, &str); 7] = [
        ("", vec![], "give the set a name"),
        ("   ", vec![], "give the set a name"),
        (&long, vec![], "at most 40 characters"),
        ("all PROJECTS", vec![], "is built in"),
        ("Tab\there", vec![], "control characters"),
        ("WORK", vec![], "already exists"),
        ("Other", names(&["alpha", "alpha"]), "once"),
    ];
    for (name, projects, message) in cases {
        let error = fx
            .store
            .create_project_set(&user, name, &projects, &OsRandom)
            .unwrap_err();
        assert!(error.is_user_error(), "{error}");
        assert!(error.to_string().contains(message), "{name:?}: {error}");
    }
    let error = fx
        .store
        .create_project_set(&user, "Other", &names(&["gamma"]), &OsRandom)
        .unwrap_err();
    assert!(matches!(error, Error::ProjectNotFound(ref p) if p == "gamma"));
    let error = fx
        .store
        .update_project_set(&user, "s000000000000", "Other", &[])
        .unwrap_err();
    assert!(error.to_string().contains("no such project set"), "{error}");
    assert!(fx.store.delete_project_set(&user, "s000000000000").is_err());
    assert!(
        fx.store
            .set_active_project_set(&user, Some("nope"))
            .is_err()
    );
    // A 40-character name is allowed.
    let forty = "y".repeat(MAX_SET_NAME_CHARS);
    assert_eq!(field(&fx, &user), before);
    fx.store
        .update_project_set(&user, &id, &forty, &names(&["alpha"]))
        .unwrap();
}

#[test]
fn the_twenty_first_set_is_refused() {
    let (mut fx, user) = with_user();
    for n in 0..crate::db::MAX_PROJECT_SETS {
        fx.store
            .create_project_set(&user, &format!("Set {n}"), &[], &OsRandom)
            .unwrap();
    }
    let error = fx
        .store
        .create_project_set(&user, "One more", &[], &OsRandom)
        .unwrap_err();
    assert!(
        error.to_string().contains("at most 20 project sets"),
        "{error}"
    );
}

#[test]
fn deleting_the_active_set_leaves_all_projects_active() {
    let (mut fx, user) = with_user();
    let id = fx
        .store
        .create_project_set(&user, "Work", &[], &OsRandom)
        .unwrap();
    fx.store.set_active_project_set(&user, Some(&id)).unwrap();
    assert!(fx.store.delete_project_set(&user, &id).unwrap());
    assert_eq!(
        fx.store.project_sets(&user).unwrap(),
        ProjectSets::default()
    );
}

#[test]
fn a_wrong_shape_reads_as_its_default_and_is_never_rewritten() {
    let (fx, user) = with_user();
    let text = r#"{"theme":"dark","project_sets":{
        "s000000000001":{"name":"Work","projects":["alpha","gone",3]},
        "s000000000002":{"name":7,"projects":[]},
        "not-an-id":{"name":"Odd","projects":[]},
        "s000000000003":{"name":"No projects key"}},
        "active_project_set":"s000000000009"}"#;
    write_field(&fx, &user, text);
    let sets = fx.store.project_sets(&user).unwrap();
    assert_eq!(
        sets,
        ProjectSets {
            sets: vec![ProjectSet {
                id: "s000000000001".into(),
                name: "Work".into(),
                projects: names(&["alpha"]),
            }],
            active: None,
        }
    );
    assert_eq!(field(&fx, &user), text);
}

#[test]
fn a_field_that_is_not_an_object_reads_as_defaults_with_one_warning() {
    let (fx, user) = with_user();
    write_field(&fx, &user, r#"["secret-looking content"]"#);
    let mut sets = None;
    let logs = captured_logs(|| sets = Some(fx.store.project_sets(&user).unwrap()));
    assert_eq!(sets, Some(ProjectSets::default()));
    assert_eq!(logs.matches("WARN").count(), 1, "{logs}");
    assert!(logs.contains(&user), "{logs}");
    assert!(!logs.contains("secret-looking"), "{logs}");
}

#[test]
fn removing_a_user_clears_their_settings() {
    let (mut fx, user) = with_user();
    fx.store
        .create_project_set(&user, "Work", &names(&["alpha"]), &OsRandom)
        .unwrap();
    fx.store.remove_user("alice").unwrap();
    assert_eq!(field(&fx, &user), "{}");
}

// --- Themes (JD-105 STEP-05) ---------------------------------------------

#[test]
fn themes_are_saved_one_key_each_keeping_sets_and_unknown_keys() {
    let (mut fx, user) = with_user();
    assert_eq!(fx.store.themes(&user).unwrap(), ThemeChoice::default());
    write_field(&fx, &user, r#"{"later": 1}"#);
    let id = fx
        .store
        .create_project_set(&user, "Mine", &names(&["alpha"]), &OsRandom)
        .unwrap();
    fx.store.set_active_project_set(&user, Some(&id)).unwrap();
    fx.store.set_themes(&user, None, Some("nord")).unwrap();
    assert_eq!(
        fx.store.themes(&user).unwrap(),
        ThemeChoice {
            light: None,
            dark: Some("nord".to_owned())
        }
    );
    fx.store
        .set_themes(&user, Some("catppuccin-latte"), Some("nord"))
        .unwrap();
    let text = field(&fx, &user);
    let stored: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(stored["later"], 1);
    assert_eq!(stored["active_project_set"], id.as_str());
    assert_eq!(stored["theme_light"], "catppuccin-latte");
    assert_eq!(stored["theme_dark"], "nord");
    assert_eq!(fx.store.project_sets(&user).unwrap().active, Some(id));
    // Server default removes the key.
    fx.store.set_themes(&user, None, Some("nord")).unwrap();
    let stored: serde_json::Value = serde_json::from_str(&field(&fx, &user)).unwrap();
    assert!(stored.get("theme_light").is_none(), "{stored}");
    assert_eq!(stored["theme_dark"], "nord");
}

#[test]
fn a_stored_theme_that_is_not_a_name_reads_as_the_default() {
    let (fx, user) = with_user();
    write_field(
        &fx,
        &user,
        r#"{"theme_light": 3, "theme_dark": "Not A Name"}"#,
    );
    assert_eq!(fx.store.themes(&user).unwrap(), ThemeChoice::default());
    write_field(&fx, &user, r#"{"theme_dark": "arctic"}"#);
    assert_eq!(
        fx.store.themes(&user).unwrap().dark.as_deref(),
        Some("arctic"),
        "a name the catalogue may not have is the web interface's to judge"
    );
    write_field(&fx, &user, "[1, 2]");
    assert_eq!(fx.store.themes(&user).unwrap(), ThemeChoice::default());
    assert!(matches!(
        fx.store.themes("nobody"),
        Err(Error::UserNotFound(_))
    ));
}

#[test]
fn a_theme_save_that_breaks_a_rule_changes_nothing() {
    let (mut fx, user) = with_user();
    for bad in ["Nord", "", "a b", &"a".repeat(41)] {
        assert!(
            matches!(
                fx.store.set_themes(&user, Some(bad), None),
                Err(Error::Invalid { .. })
            ),
            "{bad:?}"
        );
    }
    assert_eq!(field(&fx, &user), "{}");
    let pad = format!(
        r#"{{"pad": "{}"}}"#,
        "x".repeat(usize::try_from(crate::db::MAX_WEB_UI_CONFIG_BYTES).unwrap() - 20)
    );
    write_field(&fx, &user, &pad);
    assert!(matches!(
        fx.store
            .set_themes(&user, Some("catppuccin-latte"), Some("tokyo-night")),
        Err(Error::Invalid { .. })
    ));
    assert_eq!(field(&fx, &user), pad);
    write_field(&fx, &user, "[1]");
    assert!(matches!(
        fx.store.set_themes(&user, None, Some("nord")),
        Err(Error::Invalid { .. })
    ));
    assert!(matches!(
        fx.store.set_themes("nobody", None, None),
        Err(Error::UserNotFound(_))
    ));
}
