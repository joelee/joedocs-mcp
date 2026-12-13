//! Legacy approval keys (JD-128 AMD01-D-02): before 0.7.1, `status_changed`
//! and `status_changed_by` were ordinary custom keys. A main file whose
//! value for either differs from the document's column (none counts as
//! different), and a sub-file that holds either, holds a legacy key.
//!
//! The server writes the two keys of a main file from its columns, so a
//! write would drop a legacy value: every write to a file that holds one is
//! refused, naming the key and `joedocs front-matter check --fix`, which
//! keeps it as an `x_` key.

use serde_json::Value;

use super::Error;
use crate::db::DocumentRow;
use crate::document::front_matter::Fields;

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
            (value.as_str() != column.as_deref()).then(|| ((*key).to_owned(), value.clone()))
        })
        .collect()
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
             run `joedocs front-matter check --fix` to keep it as \"x_{key}\", then write again"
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
