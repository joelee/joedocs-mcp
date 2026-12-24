//! Server-filled variables in front matter (JD-102 REQ-10, D-03).
//!
//! A client may write `${name}` in a front matter string value, or in a
//! string inside a list, and the server replaces it with the variable's value
//! for that write: `${api_key_name}` with the key the write is made with, for
//! example. `$${` writes a literal `${`; any other `${` is refused, so a new
//! variable never changes what an older value meant.
//!
//! [`VARIABLES`] is the one list of variables. A new variable is one entry
//! there, its tests, and its row in `docs/reference/documents.md` § Front matter (a
//! test fails when the two differ). Keys, bodies, titles and project files
//! are never filled, and neither is anything `reindex` reads.

use serde_json::Value;

use super::{Actor, Error};
use crate::document::front_matter::Fields;

/// What a variable is filled from: the write it is part of.
pub(crate) struct WriteContext<'a> {
    /// Who makes the write.
    pub actor: &'a Actor,
    /// The write's time, as the revision's `updated` records it.
    pub now: &'a str,
    /// The key list check for the write, when it sets front matter that
    /// is checked (JD-124).
    pub keys: Option<&'a super::key_files::KeyGuard>,
    /// For a restore, the key list read under the write lock, which names
    /// its legacy keys (JD-131).
    pub restore_keys: Option<&'a crate::document::keys::KeyList>,
}

/// One server-filled variable.
pub(crate) struct Variable {
    /// The name inside `${...}`.
    pub name: &'static str,
    /// One line for `docs/reference/documents.md`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "a test checks it against docs/reference/documents.md"
        )
    )]
    pub description: &'static str,
    fill: fn(&WriteContext<'_>) -> String,
}

/// Every variable, in the order the reference lists them.
pub(crate) const VARIABLES: &[Variable] = &[
    Variable {
        name: "api_key_name",
        description: "The name of the API key the write is made with, as `updated_by` records it.",
        fill: |ctx| ctx.actor.name().to_owned(),
    },
    Variable {
        name: "client",
        description: "The client name the revision records in `client`.",
        fill: |ctx| ctx.actor.client().to_owned(),
    },
    Variable {
        name: "now",
        description: "The write's UTC time, as the revision's `updated` records it.",
        fill: |ctx| ctx.now.to_owned(),
    },
];

/// `fields` with every variable in its string values (and the strings in
/// its lists) filled for the write `ctx`.
///
/// # Errors
///
/// [`Error::Invalid`] (field `front_matter`) for a `${` that is not a
/// variable: an unknown or malformed name, or no closing `}`.
pub(crate) fn fill(fields: &Fields, ctx: &WriteContext<'_>) -> Result<Fields, Error> {
    fields
        .iter()
        .map(|(key, value)| Ok((key.clone(), fill_value(key, value, ctx)?)))
        .collect()
}

fn fill_value(key: &str, value: &Value, ctx: &WriteContext<'_>) -> Result<Value, Error> {
    match value {
        Value::String(text) => Ok(Value::String(fill_text(key, text, ctx)?)),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => Ok(Value::String(fill_text(key, text, ctx)?)),
                other => Ok(other.clone()),
            })
            .collect::<Result<_, _>>()
            .map(Value::Array),
        other => Ok(other.clone()),
    }
}

fn fill_text(key: &str, text: &str, ctx: &WriteContext<'_>) -> Result<String, Error> {
    if !text.contains("${") {
        return Ok(text.to_owned());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("$${") {
            out.push_str("${");
            rest = after;
        } else if let Some(after) = rest.strip_prefix("${") {
            let Some(end) = after.find('}') else {
                return Err(refused(
                    key,
                    &format!("{} has no closing }}", snippet(rest)),
                ));
            };
            let name = &after[..end];
            let Some(variable) = VARIABLES.iter().find(|v| v.name == name) else {
                return Err(refused(
                    key,
                    &format!("${{{}}} is not a variable", snippet(name)),
                ));
            };
            out.push_str(&(variable.fill)(ctx));
            rest = &after[end + 1..];
        } else {
            out.push('$');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// At most 40 characters of `text`, for an error message.
fn snippet(text: &str) -> String {
    let mut short: String = text.chars().take(40).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

fn refused(key: &str, problem: &str) -> Error {
    let names: Vec<String> = VARIABLES
        .iter()
        .map(|v| format!("${{{}}}", v.name))
        .collect();
    Error::invalid(
        "front_matter",
        format!(
            "\"{key}\": {problem}; the variables are {}, and $${{ writes a literal ${{",
            names.join(", ")
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx_fill(fields: &Value) -> Result<Value, Error> {
        let actor = Actor::new("laptop", "claude-code");
        let ctx = WriteContext {
            actor: &actor,
            now: "2026-12-05T17:00:00Z",
            keys: None,
            restore_keys: None,
        };
        let fields: Fields = serde_json::from_value(fields.clone()).unwrap();
        fill(&fields, &ctx).map(|f| serde_json::to_value(f).unwrap())
    }

    fn message(error: &Error) -> String {
        match error {
            Error::Invalid { field, message } => {
                assert_eq!(*field, "front_matter");
                message.clone()
            }
            other => panic!("not invalid_argument: {other:?}"),
        }
    }

    #[test]
    fn each_variable_is_filled_from_the_write() {
        let filled = ctx_fill(&json!({
            "signed_off_via": "${api_key_name}",
            "tool": "${client}",
            "approved_at": "${now}",
        }))
        .unwrap();
        assert_eq!(
            filled,
            json!({
                "signed_off_via": "laptop",
                "tool": "claude-code",
                "approved_at": "2026-12-05T17:00:00Z",
            })
        );
    }

    #[test]
    fn variables_fill_inside_text_and_lists_and_dollar_dollar_is_literal() {
        let filled = ctx_fill(&json!({
            "note": "by ${api_key_name} at ${now} (${client})",
            "people": ["${api_key_name}", "joe", 3, true],
            "literal": "costs $5, write $${now} for ${now}",
            "dollars": "$$ and $ and $}",
            "count": 7,
            "flag": false,
            "${api_key_name}": "keys are never filled",
        }))
        .unwrap();
        assert_eq!(
            filled,
            json!({
                "note": "by laptop at 2026-12-05T17:00:00Z (claude-code)",
                "people": ["laptop", "joe", 3, true],
                "literal": "costs $5, write ${now} for 2026-12-05T17:00:00Z",
                "dollars": "$$ and $ and $}",
                "count": 7,
                "flag": false,
                "${api_key_name}": "keys are never filled",
            })
        );
    }

    #[test]
    fn a_dollar_brace_that_is_not_a_variable_is_refused_naming_the_key() {
        for (value, expected) in [
            ("${unknown}", "\"k\": ${unknown} is not a variable"),
            ("x ${Bad} y", "\"k\": ${Bad} is not a variable"),
            ("${}", "\"k\": ${} is not a variable"),
            ("${ now }", "\"k\": ${ now } is not a variable"),
            ("open ${now", "\"k\": ${now has no closing }"),
        ] {
            let error = ctx_fill(&json!({ "k": value })).unwrap_err();
            let text = message(&error);
            assert!(text.starts_with(expected), "{value}: {text}");
            assert!(
                text.ends_with(
                    "the variables are ${api_key_name}, ${client}, ${now}, and $${ writes a literal ${"
                ),
                "{text}"
            );
        }
        let error = ctx_fill(&json!({ "list": ["fine", "${nope}"] })).unwrap_err();
        assert!(message(&error).starts_with("\"list\": ${nope} is not a variable"));
        let long = format!("${{{}", "a".repeat(100));
        let error = ctx_fill(&json!({ "k": long })).unwrap_err();
        assert!(message(&error).contains('…'));
    }

    #[test]
    fn the_reference_lists_exactly_the_variables() {
        let reference = include_str!("../../docs/reference/documents.md");
        let section = reference
            .split_once("#### Server-filled variables")
            .expect("docs/reference/documents.md has a Server-filled variables section")
            .1;
        let listed: Vec<(&str, &str)> = section
            .lines()
            .skip_while(|line| !line.starts_with("| `${"))
            .take_while(|line| line.starts_with("| `${"))
            .filter_map(|line| {
                let mut cells = line.trim_matches('|').split(" | ");
                let name = cells
                    .next()?
                    .trim()
                    .strip_prefix("`${")?
                    .strip_suffix("}`")?;
                Some((name, cells.next()?.trim()))
            })
            .collect();
        let registry: Vec<(&str, &str)> =
            VARIABLES.iter().map(|v| (v.name, v.description)).collect();
        assert_eq!(listed, registry);
    }
}
