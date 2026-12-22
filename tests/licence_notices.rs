//! The Rust crates' licence notices (JD-153 REQ-12, D-01): cargo-about's
//! configuration accepts exactly the licences `cargo deny` allows, covers
//! exactly the release workflow's targets, and its template keeps the
//! marker where `scripts/licence-notices.sh` adds the crates' NOTICE files.

use std::path::Path;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn root_file(name: &str) -> TestResult<String> {
    Ok(std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(name),
    )?)
}

/// A table's list of strings at `path` (dotted), sorted.
fn strings(table: &toml::Table, path: &str) -> TestResult<Vec<String>> {
    let mut value = None;
    let mut at = table;
    let parts: Vec<&str> = path.split('.').collect();
    for (n, part) in parts.iter().enumerate() {
        let found = at.get(*part).ok_or_else(|| format!("no {path}"))?;
        if n + 1 == parts.len() {
            value = Some(found);
        } else {
            at = found
                .as_table()
                .ok_or_else(|| format!("{part} is not a table"))?;
        }
    }
    let list = value
        .and_then(toml::Value::as_array)
        .ok_or_else(|| format!("{path} is not a list"))?;
    let mut out = list
        .iter()
        .map(|v| v.as_str().map(str::to_owned).ok_or("not a string"))
        .collect::<Result<Vec<_>, _>>()?;
    out.sort();
    Ok(out)
}

#[test]
fn about_toml_accepts_exactly_what_deny_toml_allows() -> TestResult<()> {
    let about: toml::Table = root_file("about.toml")?.parse()?;
    let deny: toml::Table = root_file("deny.toml")?.parse()?;
    assert_eq!(
        strings(&about, "accepted")?,
        strings(&deny, "licenses.allow")?,
        "about.toml's accepted must equal deny.toml's [licenses] allow"
    );
    Ok(())
}

#[test]
fn about_toml_covers_the_release_targets() -> TestResult<()> {
    let about: toml::Table = root_file("about.toml")?.parse()?;
    let workflow = root_file(".github/workflows/release.yml")?;
    let mut targets: Vec<String> = workflow
        .lines()
        .filter_map(|line| line.trim().strip_prefix("target: "))
        .filter(|target| target.contains('-'))
        .map(str::to_owned)
        .collect();
    targets.sort();
    targets.dedup();
    assert!(!targets.is_empty(), "no target in the release workflow");
    assert_eq!(strings(&about, "targets")?, targets);
    Ok(())
}

#[test]
fn the_template_keeps_the_notice_marker_once() -> TestResult<()> {
    let template = root_file("about.hbs")?;
    assert_eq!(template.matches("<!-- NOTICES -->").count(), 1);
    Ok(())
}
