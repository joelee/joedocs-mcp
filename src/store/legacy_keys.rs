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
use super::documents::STATUS_CHANGED_TRAILER;
use crate::db::{self, Connection, DocumentRow};
use crate::document::front_matter::{self, Fields};
use crate::document::keys::{self, Rules};
use crate::history::History;

/// The approval keys the server stamps in a main file.
pub(super) const PROVENANCE_KEYS: [&str; 2] = ["status_changed", "status_changed_by"];

/// The approval stamp a main file holds by the server's record: its
/// `status_changed` and `status_changed_by`, in [`PROVENANCE_KEYS`] order;
/// `None` where nothing was stamped.
pub(super) type Stamp = [Option<String>; 2];

/// The legacy keys of a main file whose front matter is `fields`, with
/// their values, in [`PROVENANCE_KEYS`] order.
pub(super) fn of_main(row: &DocumentRow, fields: &Fields) -> Vec<(String, Value)> {
    let stamp = [row.status_changed_at.clone(), row.status_changed_by.clone()];
    held_against(&stamp, fields)
}

/// The legacy keys of a main file `fields` holding `stamp`: each value but
/// a string equal to a set stamp (JD-128 AMD02-REQ-02).
fn held_against(stamp: &Stamp, fields: &Fields) -> Vec<(String, Value)> {
    PROVENANCE_KEYS
        .iter()
        .zip(stamp)
        .filter_map(|(key, column)| {
            let value = fields.get(*key)?;
            let stamped = column.is_some() && value.as_str() == column.as_deref();
            (!stamped).then(|| ((*key).to_owned(), value.clone()))
        })
        .collect()
}

/// The custom keys of a main file whose front matter is `fields`, its
/// legacy keys among them, in one pass over the file's keys so each keeps
/// its place (JD-128 AMD02-REQ-03); and the names of the legacy keys.
pub(super) fn main_custom_keys(row: &DocumentRow, fields: &Fields) -> (Fields, Vec<String>) {
    let stamp = [row.status_changed_at.clone(), row.status_changed_by.clone()];
    custom_keys(&stamp, fields)
}

/// [`main_custom_keys`] for a main file holding `stamp`.
fn custom_keys(stamp: &Stamp, fields: &Fields) -> (Fields, Vec<String>) {
    let legacy: Vec<String> = held_against(stamp, fields)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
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
pub(super) fn free_name<S: std::borrow::Borrow<str> + Ord>(
    rules: &Rules,
    key: &str,
    held: &BTreeSet<S>,
) -> Option<String> {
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

/// The stamp revision `source` of `row` holds (JD-128 AMD02-D-02): the
/// main file's two values at the latest revision at or before `source`
/// whose commit carries `JoeDocs-Status-Changed: <ID>`; none when no such
/// revision is there. One read of the history of the document's main file
/// paths.
pub(super) fn stamp_at(
    conn: &Connection,
    history: &dyn History,
    row: &DocumentRow,
    source: u64,
) -> Result<Stamp, Error> {
    let revisions: Vec<db::RevisionRow> = db::list_revisions(conn, &row.id, 0, row.revision)?
        .into_iter()
        .filter(|r| r.revision <= source)
        .collect();
    let mut paths: Vec<String> = revisions.iter().map(|r| r.path.clone()).collect();
    paths.sort();
    paths.dedup();
    let stamped: BTreeSet<String> = history
        .log_paths(&paths)?
        .into_iter()
        .filter(|commit| {
            commit
                .trailers
                .iter()
                .any(|(key, value)| key == STATUS_CHANGED_TRAILER && *value == row.id)
        })
        .map(|commit| commit.id)
        .collect();
    let Some(at) = revisions.iter().find(|r| stamped.contains(&r.commit_id)) else {
        return Ok([None, None]);
    };
    let bytes = history.show(&at.commit_id, &at.path)?;
    let text = String::from_utf8(bytes).map_err(|_| super::documents::integrity(row))?;
    let parsed = front_matter::parse(&text).map_err(|_| super::documents::integrity(row))?;
    Ok(PROVENANCE_KEYS.map(|key| {
        parsed
            .fields
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }))
}

/// The custom keys a restore or unarchive brings back from a main file
/// whose front matter is `fields`, at a revision holding `stamp`
/// ([`stamp_at`]): each legacy key under its free name, in its place
/// (JD-128 AMD02-D-02). A stamp is never brought back as a custom key.
pub(super) fn restored_main(
    rules: &Rules,
    fields: &Fields,
    stamp: &Stamp,
) -> Result<Fields, Error> {
    let (custom, legacy) = custom_keys(stamp, fields);
    renamed(rules, custom, &legacy)
}

/// The custom keys a restore or unarchive brings back from a sub-file
/// whose custom keys were `extra`: each legacy key under its free name, in
/// its place (JD-128 AMD02-D-02).
pub(super) fn restored_file(rules: &Rules, extra: Fields) -> Result<Fields, Error> {
    let legacy = of_file(&extra);
    renamed(rules, extra, &legacy)
}

/// `keys` with each of `legacy` under its free name ([`free_name`]), in
/// its place.
fn renamed(rules: &Rules, keys: Fields, legacy: &[String]) -> Result<Fields, Error> {
    if legacy.is_empty() {
        return Ok(keys);
    }
    let mut taken: Vec<String> = Vec::new();
    let mut names = Vec::with_capacity(legacy.len());
    for key in legacy {
        let held: BTreeSet<&str> = keys
            .keys()
            .map(String::as_str)
            .chain(taken.iter().map(String::as_str))
            .collect();
        let name = free_name(rules, key, &held).ok_or_else(|| {
            Error::invalid(
                "front_matter",
                format!(
                    "\"{key}\", a custom key from before JoeDocs 0.7.1, has no free \"x_\" name to come back under; rename the keys by hand"
                ),
            )
        })?;
        taken.push(name.clone());
        names.push((key, name));
    }
    Ok(keys
        .into_iter()
        .map(|(key, value)| {
            let key = names
                .iter()
                .find(|(from, _)| **from == key)
                .map_or(key, |(_, to)| to.clone());
            (key, value)
        })
        .collect())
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

/// Refuses client input `set` for a sub-file that sets either approval
/// key, in every key list mode (JD-128 AMD02-REQ-06): only a main file
/// holds them, written by the server, so a sub-file made on 0.7.1 never
/// holds a legacy key. Removing one is not input to refuse here: a
/// sub-file that holds one is refused by [`refuse_file`]. `at` starts the
/// message, naming the file among several (or is empty).
pub(super) fn refuse_file_input(set: &Fields, at: &str) -> Result<(), Error> {
    let Some(key) = PROVENANCE_KEYS.iter().find(|key| set.contains_key(**key)) else {
        return Ok(());
    };
    Err(Error::invalid(
        "front_matter",
        format!(
            "{at}\"{key}\" is the server's approval key, which only a document's main file holds; a sub-file cannot set it (use \"x_{key}\" for a key of your own)"
        ),
    ))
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
        let none: BTreeSet<&str> = BTreeSet::new();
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
