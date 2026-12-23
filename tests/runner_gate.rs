//! `scripts/runner-gate.sh`, the judge behind ci.yml's `just ci result`
//! and release.yml's `Release gate`: a job GitHub had no runner for (cancelled
//! with no step run and no runner named) may be let through with a warning;
//! a job that ran and failed never is.

use std::path::Path;
use std::process::Command;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A job as `gh api repos/R/actions/runs/ID/jobs` lists it.
fn job(name: &str, conclusion: &str, steps: usize, runner: Option<&str>) -> String {
    let steps: Vec<String> = (0..steps)
        .map(|n| {
            format!(r#"{{"name":"step {n}","status":"completed","conclusion":"{conclusion}"}}"#)
        })
        .collect();
    let runner = runner.map_or_else(|| "null".to_owned(), |r| format!("\"{r}\""));
    format!(
        r#"{{"name":"{name}","status":"completed","conclusion":"{conclusion}","steps":[{}],"runner_name":{runner}}}"#,
        steps.join(",")
    )
}

fn passed(name: &str) -> String {
    job(name, "success", 3, Some("GitHub Actions 1"))
}

fn no_runner(name: &str) -> String {
    job(name, "cancelled", 0, None)
}

struct Gate {
    status: i32,
    stdout: String,
    output: String,
    summary: String,
}

fn gate(jobs: &[String], args: &[&str]) -> TestResult<Gate> {
    let dir = tempfile::tempdir()?;
    let jobs_file = dir.path().join("jobs.json");
    std::fs::write(
        &jobs_file,
        format!(
            r#"{{"total_count":{},"jobs":[{}]}}"#,
            jobs.len(),
            jobs.join(",")
        ),
    )?;
    let output_file = dir.path().join("output");
    let summary_file = dir.path().join("summary");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/runner-gate.sh");
    let out = Command::new("bash")
        .arg(script)
        .arg(&jobs_file)
        .args(args)
        .env("GITHUB_OUTPUT", &output_file)
        .env("GITHUB_STEP_SUMMARY", &summary_file)
        .output()?;
    Ok(Gate {
        status: out.status.code().ok_or("killed by a signal")?,
        stdout: String::from_utf8(out.stdout)?,
        output: std::fs::read_to_string(&output_file).unwrap_or_default(),
        summary: std::fs::read_to_string(&summary_file).unwrap_or_default(),
    })
}

const LINUX: &str = "just ci (ubuntu-24.04)";
const MACOS: &str = "just ci (macos-15)";

#[test]
fn every_named_job_passed() -> TestResult<()> {
    let result = gate(
        &[passed(LINUX), passed(MACOS)],
        &["--require", LINUX, "--may-lack-runner", MACOS],
    )?;
    assert_eq!(result.status, 0, "{}", result.stdout);
    assert!(!result.stdout.contains("::warning::"), "{}", result.stdout);
    assert_eq!(
        result.output,
        "lacked_runner<<RUNNER_GATE_EOF\nRUNNER_GATE_EOF\n"
    );
    assert!(result.summary.contains(&format!("| {MACOS} | passed |")));
    Ok(())
}

#[test]
fn a_job_with_no_runner_that_may_lack_one_passes_with_a_warning() -> TestResult<()> {
    let result = gate(
        &[passed(LINUX), no_runner(MACOS)],
        &["--require", LINUX, "--may-lack-runner", MACOS],
    )?;
    assert_eq!(result.status, 0, "{}", result.stdout);
    assert!(
        result
            .stdout
            .contains(&format!("::warning::{MACOS}: no runner picked it up")),
        "{}",
        result.stdout
    );
    assert_eq!(
        result.output,
        format!("lacked_runner<<RUNNER_GATE_EOF\n{MACOS}\nRUNNER_GATE_EOF\n")
    );
    Ok(())
}

#[test]
fn a_required_job_with_no_runner_fails() -> TestResult<()> {
    let result = gate(&[no_runner(LINUX), passed(MACOS)], &["--require", LINUX])?;
    assert_eq!(result.status, 1);
    assert!(
        result.stdout.contains(&format!(
            "::error::{LINUX}: no runner picked it up, and it must pass"
        )),
        "{}",
        result.stdout
    );
    Ok(())
}

#[test]
fn a_job_that_ran_and_failed_is_never_let_through() -> TestResult<()> {
    let result = gate(
        &[
            passed(LINUX),
            job(MACOS, "failure", 12, Some("GitHub Actions 2")),
        ],
        &["--require", LINUX, "--may-lack-runner", MACOS],
    )?;
    assert_eq!(result.status, 1);
    assert!(
        result
            .stdout
            .contains(&format!("::error::{MACOS}: completed failure")),
        "{}",
        result.stdout
    );
    Ok(())
}

#[test]
fn a_job_cancelled_after_a_runner_took_it_is_not_a_missing_runner() -> TestResult<()> {
    // A runner took it and ran steps before the cancel (a timeout or a
    // cancel by hand): that is not GitHub's runner shortage.
    let ran = job(MACOS, "cancelled", 4, Some("GitHub Actions 3"));
    let named = job(MACOS, "cancelled", 0, Some("GitHub Actions 4"));
    let unnamed = job(MACOS, "cancelled", 2, None);
    for cancelled in [ran, named, unnamed] {
        let result = gate(&[cancelled], &["--may-lack-runner", MACOS])?;
        assert_eq!(result.status, 1, "{}", result.stdout);
        assert!(result.stdout.contains("::error::"), "{}", result.stdout);
    }
    Ok(())
}

#[test]
fn a_named_job_missing_from_the_run_fails() -> TestResult<()> {
    let result = gate(
        &[passed(LINUX)],
        &["--require", LINUX, "--may-lack-runner", MACOS],
    )?;
    assert_eq!(result.status, 1);
    assert!(
        result
            .stdout
            .contains(&format!("::error::{MACOS}: no such job in this run")),
        "{}",
        result.stdout
    );
    Ok(())
}

#[test]
fn a_calling_workflows_prefix_matches() -> TestResult<()> {
    // release.yml calls ci.yml, so its jobs are named "CI / just ci (...)".
    let result = gate(
        &[
            passed(&format!("CI / {LINUX}")),
            no_runner(&format!("CI / {MACOS}")),
        ],
        &["--require", LINUX, "--may-lack-runner", MACOS],
    )?;
    assert_eq!(result.status, 0, "{}", result.stdout);
    assert!(result.output.contains(&format!("\n{MACOS}\n")));
    Ok(())
}

#[test]
fn a_name_matching_two_jobs_fails() -> TestResult<()> {
    let result = gate(
        &[passed(LINUX), passed(&format!("CI / {LINUX}"))],
        &["--require", LINUX],
    )?;
    assert_eq!(result.status, 1);
    assert!(
        result.stdout.contains("more than one job"),
        "{}",
        result.stdout
    );
    Ok(())
}

#[test]
fn a_bad_call_is_a_usage_error() -> TestResult<()> {
    assert_eq!(gate(&[passed(LINUX)], &["--require"])?.status, 2);
    assert_eq!(gate(&[passed(LINUX)], &["--allow", LINUX])?.status, 2);
    Ok(())
}
