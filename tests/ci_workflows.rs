//! The CI workflows: `ci.yml`, which the README's badge shows and a release
//! runs, never waits for a macOS runner, and `macos.yml`, which runs the
//! same gate on macOS, installs the same tools.

use std::path::Path;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn workflow(name: &str) -> TestResult<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".github/workflows")
        .join(name);
    Ok(std::fs::read_to_string(path)?)
}

/// The value of each `key: value` line for `key`, in order.
fn values<'a>(workflow: &'a str, key: &str) -> Vec<&'a str> {
    workflow
        .lines()
        .filter_map(|line| line.trim().strip_prefix(key)?.strip_prefix(": "))
        .collect()
}

/// GitHub cancels a job no hosted runner takes, and marks the whole run as
/// failed for it, whatever a later job makes of it: the badge would show
/// "failing" each time GitHub has no Mac free.
#[test]
fn ci_runs_on_linux_only() -> TestResult<()> {
    let ci = workflow("ci.yml")?;
    let runners = values(&ci, "runs-on");
    assert!(!runners.is_empty(), "no runs-on in ci.yml");
    for runner in runners {
        assert!(runner.starts_with("ubuntu-"), "ci.yml runs on {runner}");
    }
    Ok(())
}

#[test]
fn the_macos_workflow_pins_the_tools_ci_pins() -> TestResult<()> {
    let ci = workflow("ci.yml")?;
    let macos = workflow("macos.yml")?;
    for key in ["TOOLS", "GITLEAKS_VERSION", "ACTIONLINT_VERSION"] {
        let pinned = values(&ci, key);
        assert_eq!(pinned.len(), 1, "{key} in ci.yml: {pinned:?}");
        assert_eq!(values(&macos, key), pinned, "{key} in macos.yml");
    }
    assert_eq!(values(&macos, "run").last(), Some(&"just ci"));
    Ok(())
}
