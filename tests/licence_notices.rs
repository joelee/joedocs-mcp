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

/// The version of cargo-about a workflow pins, and checks it installs it
/// once, with its command.
fn cargo_about_install(name: &str) -> TestResult<String> {
    let workflow = root_file(name)?;
    let version = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("CARGO_ABOUT_VERSION: "))
        .ok_or_else(|| format!("no CARGO_ABOUT_VERSION in {name}"))?
        .trim_matches('"')
        .to_owned();
    let installs: Vec<&str> = workflow
        .lines()
        .filter(|line| line.contains("cargo install") && line.contains("cargo-about"))
        .collect();
    assert_eq!(
        installs.len(),
        1,
        "one cargo-about install in {name}: {installs:?}"
    );
    assert!(
        installs[0].contains("--features cli"),
        "{name} installs cargo-about without --features cli: {}",
        installs[0]
    );
    assert!(
        workflow.contains("run: scripts/release-archive.sh"),
        "{name} does not build with scripts/release-archive.sh"
    );
    Ok(version)
}

/// cargo-about builds its `cargo-about` command only with its `cli`
/// feature: installed without it, `cargo install` builds the library alone
/// and installs nothing, and the release's licence notices step fails with
/// "no such command: `about`" (the v0.7.4 tag's first release run). The
/// release workflow, the workflow that adds a macOS archive later and the
/// developer guide install it the same way, at the version the release
/// workflow pins, and both workflows build with the same script.
#[test]
fn cargo_about_is_installed_with_its_command() -> TestResult<()> {
    let version = cargo_about_install(".github/workflows/release.yml")?;
    assert_eq!(
        cargo_about_install(".github/workflows/release-macos-archive.yml")?,
        version,
        "release-macos-archive.yml pins another cargo-about"
    );
    let guide = root_file("docs/developer-guide.md")?;
    let command = format!("cargo install --locked cargo-about --version {version} --features cli");
    assert!(
        guide.contains(&command),
        "the developer guide does not give `{command}`"
    );
    Ok(())
}
