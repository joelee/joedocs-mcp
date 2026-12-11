//! The agent skills in `docs/skills/` match the built-in front matter key
//! list (JD-124 REQ-14): every key their front matter examples write is on
//! the list for the place it is written, with a value the list allows; no
//! skill sends `multifile`; every skill says which `JoeDocs` release it needs.

use std::fs;
use std::path::{Path, PathBuf};

use joedocs::document::front_matter::{FILE_SERVER_OWNED, KEY_IDS, is_reserved};
use joedocs::document::keys::{KeyList, Rules, ValueKind};
use serde_json::Value;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A document type, and a file of it (`None` for the main file).
type Place = (&'static str, Option<&'static str>);

/// Where each skill's `yaml` front matter blocks are written, in order.
const PLACES: &[(&str, &[Place])] = &[
    ("joedocs-builder", &[]),
    ("joedocs-code-review", &[("reviews", None)]),
    ("joedocs-idea-architect", &[("ideas", None)]),
    (
        "joedocs-idea-critic",
        &[("ideas", Some("critique/evidence"))],
    ),
    ("joedocs-issue-log", &[]),
    (
        "joedocs-planner",
        &[("plans", None), ("plans", Some("amendments/01-fixes"))],
    ),
    ("joedocs-research-coordinator", &[("research", None)]),
    (
        "joedocs-research-critic",
        &[("research", Some("critiques/methodology"))],
    ),
    (
        "joedocs-research-scout",
        &[("research", Some("sources/S-001"))],
    ),
    (
        "joedocs-research-writer",
        &[
            ("research", Some("synthesis")),
            ("research", Some("report")),
        ],
    ),
];

fn skills_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/skills")
}

fn skill(name: &str) -> TestResult<String> {
    Ok(fs::read_to_string(
        skills_dir().join(name).join("SKILL.md"),
    )?)
}

/// The `yaml` code blocks of `text`, each as its lines.
fn yaml_blocks(text: &str) -> Vec<Vec<&str>> {
    let mut blocks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        match (&mut current, line.trim()) {
            (None, "```yaml") => current = Some(Vec::new()),
            (Some(_), "```") => blocks.extend(current.take()),
            (Some(block), _) => block.push(line),
            (None, _) => {}
        }
    }
    blocks
}

/// One front matter line of an example: the key, the example value and
/// the alternatives its comment lists (`# a | b | c`).
fn example_line(line: &str) -> Option<(&str, &str, Vec<&str>)> {
    let (key, rest) = line.split_once(':')?;
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return None;
    }
    let (value, comment) = rest.split_once(" #").unwrap_or((rest, ""));
    let alternatives = if comment.contains('|') {
        comment
            .split('|')
            .filter_map(|choice| choice.split_whitespace().next())
            .collect()
    } else {
        Vec::new()
    };
    Some((key, value.trim(), alternatives))
}

fn is_placeholder(value: &str) -> bool {
    value.is_empty() || value.starts_with(['<', '"', '['])
}

fn allowed_value(allowed: &[Value], value: &str) -> bool {
    allowed.iter().any(|v| match v {
        Value::String(s) => s == value,
        Value::Number(n) => value.parse::<f64>().ok() == n.as_f64(),
        Value::Bool(b) => value.parse::<bool>().ok() == Some(*b),
        _ => false,
    })
}

/// The problems with one example line written to `place`.
fn line_problems(rules: &Rules, main: bool, place: &str, line: &str) -> Vec<String> {
    let Some((key, value, alternatives)) = example_line(line) else {
        return Vec::new();
    };
    let own = key.starts_with("x_");
    let server = if main {
        is_reserved(key)
    } else {
        FILE_SERVER_OWNED.contains(&key) || KEY_IDS.contains(&key)
    };
    if own || server {
        return Vec::new();
    }
    let Some(rule) = rules.get(key) else {
        let hint = rules
            .replacement(key)
            .map_or(String::new(), |official| format!(" (use {official})"));
        return vec![format!("{place}: {key} is not on the key list{hint}")];
    };
    let mut problems = Vec::new();
    if !rule.values.is_empty() {
        let shown = (!is_placeholder(value)).then_some(value);
        for choice in shown.into_iter().chain(alternatives) {
            if !allowed_value(&rule.values, choice) {
                problems.push(format!("{place}: {key} does not allow {choice}"));
            }
        }
    }
    if matches!(rule.value, Some(ValueKind::List | ValueKind::Ids)) && !is_placeholder(value) {
        problems.push(format!("{place}: {key} is a list, not {value}"));
    }
    problems
}

#[test]
fn the_skills_front_matter_examples_use_the_key_list() -> TestResult<()> {
    let list = KeyList::built_in()?;
    let mut problems = Vec::new();
    for (name, places) in PLACES {
        let text = skill(name)?;
        let blocks = yaml_blocks(&text);
        assert_eq!(
            blocks.len(),
            places.len(),
            "{name}: name the place of each yaml block in PLACES"
        );
        for (block, (doc_type, file)) in blocks.iter().zip(places.iter()) {
            let rules = list.rules_for(doc_type, *file);
            let place = format!("{name} {doc_type} {}", file.unwrap_or("main file"));
            for line in block {
                problems.extend(line_problems(&rules, file.is_none(), &place, line));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    Ok(())
}

#[test]
fn every_skill_is_listed_and_needs_joedocs_0_7_0() -> TestResult<()> {
    let mut found = Vec::new();
    for entry in fs::read_dir(skills_dir())? {
        let path = entry?.path();
        if path.join("SKILL.md").is_file() {
            found.extend(path.file_name().and_then(|n| n.to_str()).map(String::from));
        }
    }
    found.sort();
    let listed: Vec<String> = PLACES.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(found, listed);
    for name in &found {
        let text = skill(name)?;
        assert!(
            text.contains("needs JoeDocs 0.7.0 or later"),
            "{name} does not say it needs JoeDocs 0.7.0 or later"
        );
        assert!(
            text.contains("list_front_matter_keys"),
            "{name} does not point at list_front_matter_keys"
        );
        assert!(!text.contains("multifile"), "{name} still sends multifile");
    }
    let readme = fs::read_to_string(skills_dir().join("README.md"))?;
    assert!(readme.contains("JoeDocs 0.7.0 or later"));
    Ok(())
}
