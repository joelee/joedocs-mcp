#!/usr/bin/env bash
# Judges a workflow run's jobs for a gate job (ci.yml's `just ci result`,
# release.yml's `Release gate`), so that a job GitHub had no runner for need
# not block what follows it.
#
#   scripts/runner-gate.sh JOBS.json [--require NAME]... [--may-lack-runner NAME]...
#
# JOBS.json is the run's jobs as `gh api repos/R/actions/runs/ID/jobs`
# returns them (the latest attempt of each). NAME matches a job's name, or
# its name after a calling workflow's prefix ("CI / just ci (macos-15)"
# matches "just ci (macos-15)"). Each named job must be in the run:
#
#   --require          it succeeded;
#   --may-lack-runner  it succeeded, or no runner picked it up: GitHub
#                      cancels a job no hosted runner takes after about 15
#                      minutes, with no step run and no runner named. That
#                      gives a warning, not a failure. A job that ran and
#                      failed, or was cancelled once it had a runner, fails.
#
# Prints a GitHub annotation for each problem and warning, and exits 1 when
# a named job is missing or did not pass (2 for a usage error). When they
# are set, writes `lacked_runner` (the names of the jobs that had no runner,
# one a line) to $GITHUB_OUTPUT and a table to $GITHUB_STEP_SUMMARY.
# Needs: jq.
set -euo pipefail

fail() {
    echo "runner-gate: $*" >&2
    exit 2
}

[ $# -ge 1 ] || fail "usage: runner-gate.sh JOBS.json [--require NAME]... [--may-lack-runner NAME]..."
jobs_file=$1
shift
[ -r "$jobs_file" ] || fail "cannot read $jobs_file"
jq -e '.jobs | type == "array"' "$jobs_file" >/dev/null 2>&1 || fail "$jobs_file has no jobs list"

lacked=()
problems=0
summary=()

# One job's state: "success", "no-runner", "missing", "ambiguous", or its
# status and conclusion.
state_of() {
    jq -r --arg name "$1" '
        [.jobs[] | select(.name == $name or (.name | endswith(" / " + $name)))] as $found
        | if ($found | length) == 0 then "missing"
          elif ($found | length) > 1 then "ambiguous"
          else $found[0]
            | if .conclusion == "success" then "success"
              elif (.conclusion == "cancelled" or .conclusion == "failure")
                   and ((.steps // []) | length) == 0
                   and ((.runner_name // "") == "") then "no-runner"
              else "\(.status) \(.conclusion // "none")"
              end
          end' "$jobs_file"
}

while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || fail "$1 needs a job name"
    kind=$1 name=$2
    shift 2
    case $kind in
        --require | --may-lack-runner) ;;
        *) fail "unknown option $kind" ;;
    esac
    state=$(state_of "$name")
    case $state in
        success)
            summary+=("| $name | passed |")
            ;;
        no-runner)
            if [ "$kind" = --may-lack-runner ]; then
                echo "::warning::$name: no runner picked it up (GitHub had none free); the run goes on without it"
                summary+=("| $name | no runner: skipped, with a warning |")
                lacked+=("$name")
            else
                echo "::error::$name: no runner picked it up, and it must pass"
                summary+=("| $name | no runner: it must pass |")
                problems=$((problems + 1))
            fi
            ;;
        missing)
            echo "::error::$name: no such job in this run"
            summary+=("| $name | not in the run |")
            problems=$((problems + 1))
            ;;
        ambiguous)
            echo "::error::$name: more than one job of this run has that name"
            summary+=("| $name | more than one job |")
            problems=$((problems + 1))
            ;;
        *)
            echo "::error::$name: $state"
            summary+=("| $name | $state |")
            problems=$((problems + 1))
            ;;
    esac
done

if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
        echo "| Job | Result |"
        echo "|---|---|"
        printf '%s\n' "${summary[@]}"
    } >>"$GITHUB_STEP_SUMMARY"
fi
if [ -n "${GITHUB_OUTPUT:-}" ]; then
    {
        echo "lacked_runner<<RUNNER_GATE_EOF"
        if [ "${#lacked[@]}" -gt 0 ]; then printf '%s\n' "${lacked[@]}"; fi
        echo "RUNNER_GATE_EOF"
    } >>"$GITHUB_OUTPUT"
fi
[ "$problems" = 0 ]
