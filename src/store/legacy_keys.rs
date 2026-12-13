//! Legacy approval keys (JD-128 AMD01-D-02, AMD02-REQ-02): before 0.7.1,
//! `status_changed` and `status_changed_by` were ordinary custom keys. A
//! main file holds a legacy key when its value for either is anything but
//! a string equal to the document's column (a number, a boolean, a list, a
//! string while the column is empty, or a differing string); a sub-file
//! that holds either holds a legacy key.
//!
//! The server writes the two keys of a main file from its columns, so a
//! write would drop a legacy value: every write to a file that holds one is
//! refused, naming the key and `joedocs front-matter check --fix`, which
//! keeps it under its free `x_` name ([`free_name`], AMD02-D-01).

use std::collections::BTreeSet;

use serde_json::Value;

use super::Error;
use crate::db::DocumentRow;
use crate::document::front_matter::{self, Fields};
use crate::document::keys::{self, Rules};

/// The approval keys the server stamps in a main file.
pub(super) const PROVENANCE_KEYS: [&str; 2] = ["status_changed", "status_changed_by"];

/// The legacy keys of a main file whose front matter is `fields`, with
/// their values, in [`PROVENANCE_KEYS`] order.
pub(super) fn of_main(row: &DocumentRow, fields: &Fields) -> Vec<(String, Value)> {
    let columns = [&row.status_changed_at, &row.status_changed_by];
    PROVENANCE_KEYS
        .iter()
        .zip(columns)
        .filter_map(|(key, column)| {
            let value = fields.get(*key)?;
            let stamp = column.is_some() && value.as_str() == column.as_deref();
            (!stamp).then(|| ((*key).to_owned(), value.clone()))
        })
        .collect()
}

/// The custom keys of a main file whose front matter is `fields`, its
/// legacy keys among them, in one pass over the file's keys so each keeps
/// its place (JD-128 AMD02-REQ-03); and the names of the legacy keys.
pub(super) fn main_custom_keys(row: &DocumentRow, fields: &Fields) -> (Fields, Vec<String>) {
    let legacy: Vec<String> = of_main(row, fields).into_iter().map(|(k, _)| k).collect();
    let extras = front_matter::extras(fields);
    let custom = fields
        .iter()
        .filter(|(key, _)| extras.contains_key(*key) || legacy.contains(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (custom, legacy)
}

/// The name a legacy key `key` moves to (JD-128 AMD02-D-01): the first of
/// `x_<key>`, `x_<key>_2`, `x_<key>_3`, ... that `held` does not hold and
/// that `rules` allow (a key name, not a listed key or an old name). `None`
/// only when no free name fits a key name: one of the first `held`, listed
/// and old names plus one is always free, so the search ends there.
pub(super) fn free_name(rules: &Rules, key: &str, held: &BTreeSet<&str>) -> Option<String> {
    let bound = held.len() + rules.keys.len() + rules.aliases.len() + 1;
    (1..=bound)
        .map(|n| {
            if n == 1 {
                format!("{}{key}", keys::CUSTOM_PREFIX)
            } else {
                format!("{}{key}_{n}", keys::CUSTOM_PREFIX)
            }
        })
        .take_while(|name| front_matter::is_key_name(name))
        .find(|name| {
            !held.contains(name.as_str())
                && rules.get(name).is_none()
                && rules.replacement(name).is_none()
        })
}

/// The legacy keys of a sub-file whose custom keys are `extra`, in
/// [`PROVENANCE_KEYS`] order.
pub(super) fn of_file(extra: &Fields) -> Vec<String> {
    PROVENANCE_KEYS
        .iter()
        .filter(|key| extra.contains_key(**key))
        .map(|key| (*key).to_owned())
        .collect()
}

/// Why the fix renames the legacy key `key`, for its report.
pub(super) fn problem(key: &str, main: bool) -> String {
    if main {
        format!(
            "\"{key}\" holds a value the server did not stamp: a custom key from before JoeDocs 0.7.1"
        )
    } else {
        format!(
            "\"{key}\" is the server's approval key, so in a sub-file it is a custom key from before JoeDocs 0.7.1"
        )
    }
}

/// Refuses a write to the main file of `row` (front matter `fields`) while
/// it holds a legacy key.
pub(super) fn refuse_main(row: &DocumentRow, fields: &Fields) -> Result<(), Error> {
    let keys: Vec<String> = of_main(row, fields).into_iter().map(|(k, _)| k).collect();
    refuse(&row.id, &keys)
}

/// Refuses a write to the sub-file `file` of `row` (custom keys `extra`)
/// while it holds a legacy key.
pub(super) fn refuse_file(row: &DocumentRow, file: &str, extra: &Fields) -> Result<(), Error> {
    refuse(&format!("{} file {file}", row.id), &of_file(extra))
}

fn refuse(place: &str, keys: &[String]) -> Result<(), Error> {
    let Some(key) = keys.first() else {
        return Ok(());
    };
    Err(Error::invalid(
        "front_matter",
        format!(
            "{place} holds \"{key}\", a custom key from before JoeDocs 0.7.1 that the server's approval key would replace; \
             run `joedocs front-matter check --fix` to keep it as \"x_{key}\" (or the next free \"x_{key}_<n>\"), then write again"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(at: Option<&str>, by: Option<&str>) -> DocumentRow {
        let text = String::new;
        DocumentRow {
            id: "JD-1".into(),
            project_id: 1,
            project: "joedocs".into(),
            seq: 1,
            doc_type: "plans".into(),
            title: "Plan".into(),
            path: "joedocs/plans/Plan/Plan.md".into(),
            status: "draft".into(),
            revision: 1,
            created_at: text(),
            created_by: text(),
            updated_at: text(),
            updated_by: text(),
            client: text(),
            content_sha256: Vec::new(),
            archived_at: None,
            archived_by: None,
            archive_reason: None,
            multifile: true,
            main_revision: 1,
            status_changed_at: at.map(str::to_owned),
            status_changed_by: by.map(str::to_owned),
        }
    }

    fn fields(value: Value) -> Fields {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_main_file_value_that_is_not_the_column_is_legacy() {
        let stamped = fields(json!({"status_changed": "t", "status_changed_by": "a"}));
        assert_eq!(of_main(&row(Some("t"), Some("a")), &stamped), []);
        assert_eq!(
            of_main(&row(None, None), &stamped),
            [
                ("status_changed".to_owned(), json!("t")),
                ("status_changed_by".to_owned(), json!("a"))
            ]
        );
        let odd = fields(json!({"status_changed": 1}));
        assert_eq!(of_main(&row(Some("1"), None), &odd).len(), 1);
        // JD-128 AMD02-REQ-02: only a string equal to a set column is a
        // stamp; any other value is legacy, whatever the column.
        for value in [json!(3), json!(true), json!(["a"]), json!(null)] {
            let odd = fields(json!({"status_changed": value, "status_changed_by": value}));
            assert_eq!(of_main(&row(None, None), &odd).len(), 2, "{value}");
            assert_eq!(
                of_main(&row(Some("3"), Some("true")), &odd).len(),
                2,
                "{value}"
            );
        }
        let differing = fields(json!({"status_changed": "u"}));
        assert_eq!(of_main(&row(Some("t"), None), &differing).len(), 1);
        assert_eq!(of_main(&row(Some("t"), Some("a")), &Fields::new()), []);
        assert!(refuse_main(&row(Some("t"), Some("a")), &stamped).is_ok());
        let refused = refuse_main(&row(None, None), &stamped).unwrap_err();
        assert!(matches!(
            refused,
            Error::Invalid {
                field: "front_matter",
                ..
            }
        ));
        assert!(
            refused
                .to_string()
                .contains("JD-1 holds \"status_changed\""),
            "{refused}"
        );
    }

    #[test]
    fn main_custom_keys_keep_their_place() {
        // In file order (`json!` would sort the keys).
        let held: Fields = [
            ("id", json!("JD-1")),
            ("x_a", json!(1)),
            ("status_changed", json!(3)),
            ("tags", json!(["t"])),
            ("status_changed_by", json!("a")),
            ("x_b", json!(2)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        let (custom, legacy) = main_custom_keys(&row(None, Some("a")), &held);
        assert_eq!(legacy, ["status_changed"]);
        let order: Vec<&str> = custom.keys().map(String::as_str).collect();
        assert_eq!(order, ["x_a", "status_changed", "tags", "x_b"]);
    }

    #[test]
    fn a_legacy_key_moves_to_the_first_free_name() {
        let mut rules = Rules::default();
        let none = BTreeSet::new();
        assert_eq!(
            free_name(&rules, "status_changed", &none).as_deref(),
            Some("x_status_changed")
        );
        let taken = BTreeSet::from(["x_status_changed", "x_status_changed_2"]);
        assert_eq!(
            free_name(&rules, "status_changed", &taken).as_deref(),
            Some("x_status_changed_3")
        );
        rules
            .aliases
            .insert("x_status_changed_3".into(), "owner".into());
        assert_eq!(
            free_name(&rules, "status_changed", &taken).as_deref(),
            Some("x_status_changed_4"),
            "an old name is not free"
        );
        let long = "k".repeat(front_matter::MAX_KEY_LEN - 2);
        let first = format!("x_{long}");
        assert_eq!(
            free_name(&rules, &long, &none).as_deref(),
            Some(first.as_str())
        );
        let held = BTreeSet::from([first.as_str()]);
        assert_eq!(free_name(&rules, &long, &held), None, "no name fits");
    }

    #[test]
    fn a_sub_file_holding_either_key_is_legacy() {
        let extra = fields(json!({"status_changed_by": "a", "x": 1}));
        assert_eq!(of_file(&extra), ["status_changed_by"]);
        let refused = refuse_file(&row(None, None), "notes", &extra).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("JD-1 file notes holds \"status_changed_by\"")
        );
        assert!(
            refused
                .to_string()
                .contains("joedocs front-matter check --fix")
        );
        assert!(refuse_file(&row(None, None), "notes", &Fields::new()).is_ok());
        assert!(problem("status_changed", true).contains("did not stamp"));
        assert!(problem("status_changed", false).contains("sub-file"));
    }
}
