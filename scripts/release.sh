#!/usr/bin/env bash
# Release vX.Y.Z from a merged main (`just release vX.Y.Z [--dry-run]`).
#
# Runs in the maintainer's terminal, with their signing key and their `gh`
# login (a reviewer of the `release` environment). Runs its quick checks
# first and stops at the first problem, naming the step and the reason. Then
# it asks for the version typed back, once: that answer approves the whole
# release, the tag and both of the Release run's `release` deployments (the
# crates.io publish, then the container images), so it can be left to run.
# The CI check comes next: it waits for CI on origin/main's head to finish,
# and re-runs jobs that failed only because no runner picked them up (no step
# run, no runner), up to 3 attempts in all. Then it signs and pushes the
# tag (the signing key may ask for its passphrase here), watches the Release run (re-running such jobs the same way until the
# first approval GitHub records, made here or in the Actions tab, never
# after; stopping when such a job leaves the run waiting for an approval, or
# when its status cannot be read 5 times in a row; offering to cancel the
# run when its approval gate stalls before the first approval: a `release`
# deployment waits with no runner and nothing to approve, for 5 minutes),
# and approves both deployments when the run asks, which it does only once
# its Release gate has passed. It never deletes or moves a pushed tag. See docs/developer-guide.md, Releasing.
#
# --dry-run runs every check, reports each one, and prints the commands it
# would run; it changes nothing (it reads the remote with `git ls-remote`
# instead of pulling) and never waits or re-runs.
#
# Needs: git, gh, curl, cargo-deny, npm. Linux and macOS (no GNU-only flags).
#
# Test-only settings, for scripts/release-test.sh (`just release-test`);
# never set them for a real release:
#   JOEDOCS_RELEASE_TEST=1        skip the terminal check (answers come on stdin)
#   JOEDOCS_RELEASE_PAUSE=<s>     every pause between polls, instead of 10 to 30 s
#   JOEDOCS_RELEASE_CI_LIMIT=<s>  how long to wait for one CI attempt (3600)
#   JOEDOCS_RELEASE_STALL_LIMIT=<s>  how long a stalled approval gate is
#                                 watched before offering to cancel (300)
set -euo pipefail
cd "$(dirname "$0")/.."

repo=joelee/joedocs-mcp
tap=joelee/homebrew-oss
crate=joedocs
index_url="https://index.crates.io/jo/ed/$crate"
agent="joedocs-release-script"
# Attempts of a run in all, counting re-runs of jobs no runner picked up.
max_attempts=3
ci_limit=${JOEDOCS_RELEASE_CI_LIMIT:-3600}
stall_limit=${JOEDOCS_RELEASE_STALL_LIMIT:-300}

usage() {
    echo "usage: just release vX.Y.Z [--dry-run]" >&2
    exit 2
}

[ $# -ge 1 ] || usage
tag=$1
shift
dry=false
for arg in "$@"; do
    case "$arg" in
        --dry-run) dry=true ;;
        *) usage ;;
    esac
done

failures=0
# Stops (or, in a dry run, records and goes on) with the step and the reason.
fail() {
    echo "release: FAILED at $1: $2" >&2
    if $dry; then
        failures=$((failures + 1))
    else
        echo "release: stopped; nothing was tagged or pushed." >&2
        exit 1
    fi
}
pass() { echo "release: ok   $1"; }
# Waits $1 seconds, or the test's pause.
nap() { sleep "${JOEDOCS_RELEASE_PAUSE:-$1}"; }
run() {
    local shown
    shown=$(printf '%q ' "$@")
    if $dry; then
        echo "release: would run: ${shown% }"
    else
        echo "release: running: ${shown% }"
        "$@"
    fi
}

# Compares two X.Y.Z versions: prints -1, 0 or 1.
compare_versions() {
    local a b i
    IFS=. read -r -a a <<<"$1"
    IFS=. read -r -a b <<<"$2"
    for i in 0 1 2; do
        if [ "${a[i]}" -lt "${b[i]}" ]; then
            echo -1
            return
        elif [ "${a[i]}" -gt "${b[i]}" ]; then
            echo 1
            return
        fi
    done
    echo 0
}

# 1. The argument.
if ! [[ "$tag" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
    echo "release: FAILED at the argument: \"$tag\" is not vX.Y.Z (for example v0.6.4; pre-releases are tagged by hand)" >&2
    exit 2
fi
version=${tag#v}
pass "the argument is $tag"
if ! $dry && ! [ -t 0 ] && [ "${JOEDOCS_RELEASE_TEST:-}" != 1 ]; then
    echo "release: FAILED at the argument: the confirmations need a terminal; run it in your own terminal" >&2
    exit 2
fi

# 2. A clean main that fast-forwards to origin/main.
branch=$(git branch --show-current)
if [ "$branch" != main ]; then
    fail "the branch" "on \"$branch\", not main (git switch main)"
fi
if [ -n "$(git status --porcelain)" ]; then
    fail "the working tree" "it has changes (git status); commit or stash them"
fi
remote_main=$(git ls-remote origin refs/heads/main | cut -f1)
if [ -z "$remote_main" ]; then
    fail "origin/main" "git ls-remote found no main on origin"
elif $dry; then
    if [ "$(git rev-parse main)" = "$remote_main" ]; then
        pass "main is origin/main ($remote_main)"
    elif git merge-base --is-ancestor main "$remote_main" 2>/dev/null; then
        pass "main would fast-forward to origin/main ($remote_main)"
        echo "release: would run: git pull --ff-only origin main"
    else
        fail "origin/main" "main is not origin/main's head $remote_main; the real run pulls with git pull --ff-only origin main, which stops if they have diverged"
    fi
else
    if git pull --ff-only origin main; then
        if [ "$(git rev-parse HEAD)" = "$remote_main" ]; then
            pass "main is origin/main ($remote_main)"
        else
            fail "origin/main" "after the pull, HEAD is not origin/main's head $remote_main"
        fi
    else
        fail "origin/main" "git pull --ff-only origin main failed: main has diverged from origin/main"
    fi
fi

# 3. Cargo.toml's version.
cargo_version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
if [ "$cargo_version" = "$version" ]; then
    pass "Cargo.toml version is $version"
else
    fail "Cargo.toml" "version is \"$cargo_version\", not $version"
fi

# 4. The changelog section, dated today (UTC).
today=$(date -u +%Y-%m-%d)
heading=$(grep -n "^## \[$version\] - " CHANGELOG.md | head -n 1 || true)
if [ -z "$heading" ]; then
    fail "CHANGELOG.md" "no \"## [$version] - $today\" section"
elif [ "${heading#*:}" = "## [$version] - $today" ]; then
    pass "CHANGELOG.md has ## [$version] - $today"
else
    fail "CHANGELOG.md" "line ${heading%%:*} is \"${heading#*:}\": change its date to $today"
fi

# The published versions (not yanked, no pre-releases), from the crates.io
# index; empty if it cannot be read.
published=$(curl -fsS -A "$agent" "$index_url" 2>/dev/null |
    grep '"yanked":false' |
    sed -n 's/.*"vers":"\([0-9]*\.[0-9]*\.[0-9]*\)".*/\1/p' || true)

# 5. just docker-first-run-test's default is the newest release before this.
previous=""
for v in $published; do
    if [ "$(compare_versions "$v" "$version")" = -1 ] &&
        { [ -z "$previous" ] || [ "$(compare_versions "$v" "$previous")" = 1 ]; }; then
        previous=$v
    fi
done
recipe_default=$(sed -n 's/^docker-first-run-test release="\(.*\)":$/\1/p' justfile)
script_default=$(sed -n 's/^release="\${1:-\(.*\)}"$/\1/p' scripts/docker-first-run-test.sh)
if [ -z "$previous" ]; then
    fail "the first-run default" "could not read the published versions from $index_url"
elif [ "$recipe_default" = "$previous" ] && [ "$script_default" = "$previous" ]; then
    pass "just docker-first-run-test's default is $previous, the newest release before $version"
else
    fail "the first-run default" "it is \"$recipe_default\" in the justfile and \"$script_default\" in scripts/docker-first-run-test.sh; set both (and the developer guide's recipe table) to $previous"
fi

# 6. The tag exists on neither side.
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    fail "the tag" "$tag already exists here"
elif [ -n "$(git ls-remote --tags origin "refs/tags/$tag")" ]; then
    fail "the tag" "$tag already exists on origin"
else
    pass "$tag exists on neither side"
fi

# 7. The version is not on crates.io yet.
if curl -fsS -A "$agent" "$index_url" 2>/dev/null | grep -qF "\"vers\":\"$version\""; then
    fail "crates.io" "$crate $version is already published"
elif [ -z "$published" ]; then
    fail "crates.io" "could not read $index_url"
else
    pass "$crate $version is not on crates.io"
fi

# 8. No active RustSec advisory, nor npm advisory against the vendored
# browser files' packages (AGENTS.md, Security): the two checks of
# `just advisories`. npm audit reads package-lock.json and installs nothing.
if cargo deny check advisories >/dev/null 2>&1; then
    pass "cargo deny check advisories"
else
    fail "advisories" "cargo deny check advisories fails (just advisories): no production release while an advisory is active"
fi
if npm audit --package-lock-only >/dev/null 2>&1; then
    pass "npm audit --package-lock-only"
else
    fail "advisories" "npm audit --package-lock-only fails (just advisories): no production release while an advisory is active"
fi

# The maintainer's approval, asked once, before anything is waited for: it
# covers the tag and both `release` deployments. Every check after it still
# stops the release.
short=${remote_main:0:7}
if $dry; then
    echo "release: the real run asks here for $version typed back, once; that answer approves the tag and both 'release' deployments"
else
    echo
    echo "release: $tag from $short \"$(git log -1 --format=%s "$remote_main")\". Your answer approves, with no other question:"
    echo "  - the signed tag, pushed once CI has passed on that commit;"
    echo "  - the crates.io publish, which cannot be undone, once the Release run's gate has passed;"
    echo "  - the container images, after the GitHub release."
    printf 'release: Type %s to release it, or anything else to stop: ' "$version"
    read -r answer || answer=""
    if [ "$answer" != "$version" ]; then
        echo
        fail "the approval" "not given (you typed \"$answer\", not $version)"
    fi
fi

# The jobs of run $1 that failed, were cancelled or timed out, one per line:
# "true|<name>" when the job ran no step and had no runner (no runner picked
# it up, so re-running it is safe), "false|<name>" otherwise. Fails when the
# jobs cannot be read.
unsuccessful_jobs() {
    gh api "repos/$repo/actions/runs/$1/jobs?per_page=100" \
        --jq '.jobs[] | if .name == "Release gate" and .conclusion == "success" then "passed|\(.name)"
            elif .conclusion == "failure" or .conclusion == "cancelled" or .conclusion == "timed_out" then "\((.steps | length) == 0 and (.runner_name // "") == "")|\(.name)"
            else empty end' \
        2>/dev/null
}
# The Release run's jobs its gate (release.yml, Release gate) may let
# through when no runner picked them up: GitHub's macOS arm64 runners are
# often short.
soft_release_jobs='Binary (aarch64-apple-darwin)
CI / just ci (macos-15)'
# Splits $1, the Release run's unsuccessful_jobs lines, into $failed and
# $accepted. When the gate passed, the jobs it let through with no runner go
# to $accepted. When it failed beside jobs no runner picked up, its failure
# is theirs (a job it must see pass had none), so it is left out, and they
# are re-run as any such job. Everything else stays in $failed.
split_release_jobs() {
    local line gate_passed=false no_runner=false
    failed="" accepted=""
    grep -qxF 'passed|Release gate' <<<"$1" && gate_passed=true
    grep -q '^true|' <<<"$1" && no_runner=true
    while IFS= read -r line; do
        case $line in
            "" | "passed|"*) continue ;;
        esac
        if $gate_passed && [[ $line == "true|"* ]] && grep -qxF "${line#true|}" <<<"$soft_release_jobs"; then
            accepted+="${accepted:+$'\n'}$line"
        elif ! $gate_passed && $no_runner && [ "$line" = "false|Release gate" ]; then
            continue
        else
            failed+="${failed:+$'\n'}$line"
        fi
    done <<<"$1"
}
# Whether every line of $1 (from unsuccessful_jobs) is a job no runner
# picked up; false when there are none.
no_runner_only() {
    [ -n "$1" ] && ! grep -qv '^true|' <<<"$1"
}
# The job names in $1, comma-separated.
job_names() {
    cut -d'|' -f2- <<<"$1" | paste -sd, - | sed 's/,/, /g'
}

# The newest CI run for origin/main's head: "id|status|conclusion|attempt|url",
# or nothing.
ci_run() {
    gh run list -R "$repo" --workflow ci.yml --commit "$remote_main" --limit 1 \
        --json databaseId,status,conclusion,attempt,url \
        --jq '.[0] // empty | "\(.databaseId)|\(.status)|\(.conclusion // "")|\(.attempt)|\(.url)"' 2>/dev/null || true
}

# 9. CI passed on origin/main's head (last, after the approval, so every
# other problem is reported before it). A dry run looks once. A real run waits for a run to
# appear (5 minutes) and to finish (an hour per attempt), re-runs the jobs
# no runner picked up (up to 3 attempts in all), and reads origin/main
# again before tagging.
ci_passed=false
if [ -n "$remote_main" ]; then
    ci=$(ci_run)
    if ! $dry; then
        for _ in $(seq 1 30); do
            [ -n "$ci" ] && break
            nap 10
            ci=$(ci_run)
        done
    fi
    expected=1
    started=$SECONDS
    told=""
    while true; do
        IFS='|' read -r ci_id ci_status ci_conclusion ci_attempt ci_url <<<"$ci"
        if [ -z "$ci" ]; then
            if $dry; then
                fail "CI" "no CI run found for origin/main's head $short"
            else
                fail "CI" "no CI run found for origin/main's head $short after 5 minutes"
            fi
            break
        fi
        if [ "${ci_attempt:-1}" -lt "$expected" ] && ! $dry; then
            # The re-run has not started yet: the run still shows the attempt before.
            if [ $((SECONDS - started)) -ge "$ci_limit" ]; then
                fail "CI" "the re-run of CI on origin/main's head $short did not start: $ci_url. Run \`just release $tag\` again when it passes."
                break
            fi
            nap 10
            ci=$(ci_run)
            continue
        fi
        if [ "$ci_status" != completed ]; then
            if $dry; then
                fail "CI" "CI on origin/main's head $short is still running: $ci_url. The real run waits for it."
                break
            fi
            if [ $((SECONDS - started)) -ge "$ci_limit" ]; then
                fail "CI" "CI on origin/main's head $short is still running after $((ci_limit / 60)) minutes: $ci_url. Run \`just release $tag\` again when it passes."
                break
            fi
            if [ "$told" != "$ci_attempt" ]; then
                echo "release: waiting for CI on origin/main's head $short (attempt $ci_attempt): $ci_url"
                told=$ci_attempt
            fi
            nap 30
            ci=$(ci_run)
            continue
        fi
        if [ "$ci_conclusion" = success ]; then
            pass "CI succeeded on $remote_main"
            ci_passed=true
            break
        fi
        if ! failed=$(unsuccessful_jobs "$ci_id"); then
            fail "CI" "CI on origin/main's head $short ended as \"${ci_conclusion:-no conclusion}\", and its jobs could not be read: $ci_url. Run \`just release $tag\` again when it passes."
            break
        fi
        # macOS alone with no runner: ci.yml's `just ci result` let it
        # through, as the Release run's gate does (macOS is optional).
        if [ "$failed" = "true|just ci (macos-15)" ]; then
            echo "release: warning: no runner picked up just ci (macos-15) on CI for origin/main's head $short ($ci_url); macOS is optional, so the release goes on" >&2
            pass "CI succeeded on $remote_main, but for macOS, which had no runner"
            ci_passed=true
            break
        fi
        if no_runner_only "$failed"; then
            names=$(job_names "$failed")
            if $dry; then
                fail "CI" "CI on origin/main's head $short ended as \"$ci_conclusion\": no runner picked up $names: $ci_url. The real run re-runs them (up to $max_attempts attempts in all)."
                break
            fi
            if [ "$ci_attempt" -ge "$max_attempts" ]; then
                fail "CI" "no runner picked up $names on CI for origin/main's head $short, after $max_attempts attempts: $ci_url. Re-run the failed jobs when runners are free, then run \`just release $tag\` again."
                break
            fi
            echo "release: no runner picked up $names; re-running the failed jobs (attempt $((ci_attempt + 1)) of $max_attempts): $ci_url"
            if ! gh run rerun "$ci_id" -R "$repo" --failed; then
                fail "CI" "gh refused to re-run the failed jobs; run it by hand (gh run rerun $ci_id -R $repo --failed), then \`just release $tag\` again"
                break
            fi
            expected=$((ci_attempt + 1))
            started=$SECONDS
            nap 10
            ci=$(ci_run)
            continue
        fi
        fail "CI" "CI on origin/main's head $short ended as \"${ci_conclusion:-no conclusion}\": $ci_url. Fix it on main, then run \`just release $tag\` again."
        break
    done
    # The tag goes on the commit CI checked: stop if main moved meanwhile,
    # on origin or in this checkout (the wait can be long).
    if ! $dry && $ci_passed; then
        now_main=$(git ls-remote origin refs/heads/main | cut -f1)
        if [ "$now_main" != "$remote_main" ]; then
            fail "origin/main" "main moved to ${now_main:0:7} while waiting for CI on $short; run \`just release $tag\` again"
        fi
        now_branch=$(git branch --show-current)
        now_head=$(git rev-parse HEAD)
        if [ "$now_branch" != main ] || [ "$now_head" != "$remote_main" ] || [ -n "$(git status --porcelain)" ]; then
            fail "the checkout" "the checkout moved while waiting for CI on $short (now on \"${now_branch:-a detached HEAD}\" at ${now_head:0:7}, or with changes); switch back to a clean main and run \`just release $tag\` again"
        fi
    fi
fi

if $dry; then
    echo
    echo "release: then the real run would:"
    run git tag -s "$tag" "${remote_main:-HEAD}" -m "JoeDocs $version"
    run git tag -v "$tag"
    run git push origin "$tag"
    echo "release: would watch the Release run for $tag, re-run jobs no runner picked up until the first approval, and approve its two 'release' deployments, the crates.io publish and then the container images, on the version typed back at the start"
    echo "release: would check crates.io, the GitHub release's three archives and SHA256SUMS, and the tap's pull request"
    if [ "$failures" -gt 0 ]; then
        echo "release: dry run: $failures check(s) failed" >&2
        exit 1
    fi
    echo "release: dry run: every check passed"
    exit 0
fi

# Tag the commit CI checked, check the signature, push.
run git tag -s "$tag" "$remote_main" -m "JoeDocs $version"
if ! git tag -v "$tag"; then
    echo "release: FAILED at the signature: git tag -v $tag failed; the tag is not pushed. Delete it with git tag -d $tag, fix the signing key, and run again." >&2
    exit 1
fi
run git push origin "$tag"

# From here the tag is pushed: never delete or move it here.
pushed() {
    echo "release: FAILED at $1: $2" >&2
    echo "release: the tag $tag is pushed and is left as it is. See docs/developer-guide.md, When the release fails." >&2
    exit 1
}

# Find the Release run for the tag, by the tagged commit too: a tag deleted
# and pushed again leaves its earlier runs under the same name, and until
# GitHub lists the new run the newest of them would be watched instead (as
# v0.7.4's first `just release` did).
run_id=""
for _ in $(seq 1 30); do
    run_id=$(gh run list -R "$repo" --workflow release.yml --branch "$tag" --commit "$remote_main" \
        --event push --limit 1 --json databaseId --jq '.[0].databaseId // empty' 2>/dev/null || true)
    [ -n "$run_id" ] && break
    nap 10
done
[ -n "$run_id" ] || pushed "the Release run" "no run of release.yml for $tag after 5 minutes"
echo "release: watching https://github.com/$repo/actions/runs/$run_id"

# Watch until it waits for an approval, fails or ends. The run asks the
# `release` environment twice: publish (crates.io), then image-publish (the
# container images, after the GitHub release). Both are approved on the
# version typed back at the start, with no other question; the publish job
# needs the Release gate, so GitHub asks only once it has passed. Anything
# past the second is left to the Actions tab. Until the first
# approval, which GitHub records whoever made it (here or in the Actions
# tab), nothing is published, so jobs no runner picked up are re-run (up to
# 3 attempts in all) once the run has ended; after it, nothing is re-run
# here. A job no runner picked up while the run waits for the approval
# stops the watch: the run cannot end by itself. The exception is a job the
# Release gate let through with no runner (soft_release_jobs): the approvals
# go ahead, and a run that ends with only those unsuccessful is released. A status read that fails
# 5 times in a row stops it too.
approvals=0
expected=1
read_failures=0
poll_failed=0
max_read_failures=5
run_url="https://github.com/$repo/actions/runs/$run_id"
# Counts a poll with a failed read of $1 (the next poll tries again), and
# stops after $max_read_failures such polls in a row, whichever read failed.
read_failed() {
    read_failures=$((read_failures + 1))
    poll_failed=1
    if [ "$read_failures" -ge "$max_read_failures" ]; then
        pushed "the Release run" "$max_read_failures polls in a row could not read the run's status (the last: $1); nothing more was approved or re-run here. Watch the run in the Actions tab: $run_url"
    fi
    nap 20
}
# How many `release` approvals GitHub records on the run, whoever made them.
recorded_approvals() {
    gh api "repos/$repo/actions/runs/$run_id/approvals" \
        --jq '[.[] | select(.state == "approved") | select(any(.environments[]; .name == "release"))] | length' \
        2>/dev/null
}
# The pending `release` deployment's environment ID, or nothing.
pending_release() {
    gh api "repos/$repo/actions/runs/$run_id/pending_deployments" \
        --jq '.[] | select(.environment.name == "release") | .environment.id' 2>/dev/null
}
# The name of the run's job behind a stalled approval gate, or nothing:
# GitHub's newest `release` deployment for the tagged commit is still
# waiting (not approved) for a job of this run, and that job waits with no
# runner, while the run has no pending deployment to approve. That is how
# 0.6.7's publish job sat for 15 minutes; a build job with no runner has no
# deployment, so it is never this. Fails when a read fails.
tag_commit=$(git rev-parse "$tag^{commit}")
stalled_gate() {
    local deployment state job
    deployment=$(gh api "repos/$repo/deployments?sha=$tag_commit&environment=release&per_page=1" \
        --jq '.[0].id // empty' 2>/dev/null) || return 1
    [ -n "$deployment" ] || return 0
    state=$(gh api "repos/$repo/deployments/$deployment/statuses?per_page=1" \
        --jq '.[0] | "\(.state)|\(.log_url // "")"' 2>/dev/null) || return 1
    case "${state%%|*}" in waiting | queued) ;; *) return 0 ;; esac
    [[ ${state#*|} =~ /actions/runs/$run_id/job/([0-9]+) ]] || return 0
    job=${BASH_REMATCH[1]}
    gh api "repos/$repo/actions/jobs/$job" \
        --jq 'select((.status == "queued" or .status == "waiting") and (.runner_name // "") == "") | .name' \
        2>/dev/null
}
# Why the stall seen at attempt $1, on the job named $2, no longer holds:
# the run moved to another attempt or ended, a `release` deployment was
# approved, the run now asks for the approval, or the job is no longer
# queued with no runner. Nothing when it still holds. Fails when a read
# fails.
stall_changed() {
    local now now_status now_attempt recorded_now pending_now stalled_now
    now=$(gh run view "$run_id" -R "$repo" \
        --json status,conclusion,attempt --jq '"\(.status)|\(.conclusion)|\(.attempt)"' 2>/dev/null) &&
        [ -n "$now" ] || return 1
    IFS='|' read -r now_status _ now_attempt <<<"$now"
    if [ "${now_attempt:-1}" != "$1" ]; then
        echo "the run moved to attempt ${now_attempt:-1}"
        return 0
    fi
    case $now_status in
        queued | in_progress | waiting) ;;
        *)
            echo "the run is now $now_status"
            return 0
            ;;
    esac
    recorded_now=$(recorded_approvals) && [[ $recorded_now =~ ^[0-9]+$ ]] || return 1
    if [ "$recorded_now" != 0 ] || [ "$approvals" != 0 ]; then
        echo "a \"release\" deployment was approved"
        return 0
    fi
    pending_now=$(pending_release) || return 1
    if [ -n "$pending_now" ]; then
        echo "the run now asks for the \"release\" approval"
        return 0
    fi
    stalled_now=$(stalled_gate) || return 1
    if [ "$stalled_now" != "$2" ]; then
        echo "$2 is no longer queued with no runner"
    fi
}
# When the gate was first seen stalled, in seconds since the script began,
# or nothing.
stall_since=""
while true; do
    # Only a poll whose reads all succeeded ends a run of failed polls.
    [ "$poll_failed" = 1 ] || read_failures=0
    poll_failed=0
    if ! state=$(gh run view "$run_id" -R "$repo" \
        --json status,conclusion,attempt --jq '"\(.status)|\(.conclusion)|\(.attempt)"' 2>/dev/null) ||
        [ -z "$state" ]; then
        read_failed "the run's state"
        continue
    fi
    IFS='|' read -r rel_status rel_conclusion rel_attempt <<<"$state"
    if [ "${rel_attempt:-1}" -lt "$expected" ]; then
        # The re-run has not started yet.
        nap 20
        continue
    fi
    if ! jobs=$(unsuccessful_jobs "$run_id"); then
        read_failed "the run's jobs"
        continue
    fi
    split_release_jobs "$jobs"
    if ! recorded=$(recorded_approvals) || ! [[ $recorded =~ ^[0-9]+$ ]]; then
        read_failed "the run's approvals"
        continue
    fi
    # The script's own approvals count even before GitHub lists them.
    approved=$recorded
    [ "$approvals" -gt "$approved" ] && approved=$approvals
    # Before the first approval, a gate that stays stalled for the limit is
    # offered a cancel; the cancelled run's jobs had no runner, so they are
    # re-run below like any such job.
    pending_read=0
    if [ -z "$failed" ] && [ "$approved" = 0 ] &&
        [[ $rel_status == queued || $rel_status == in_progress || $rel_status == waiting ]]; then
        if ! pending=$(pending_release); then
            read_failed "the run's pending deployments"
            continue
        fi
        pending_read=1
        stalled=""
        if [ -z "$pending" ] && ! stalled=$(stalled_gate); then
            read_failed "the run's deployments"
            continue
        fi
        if [ -z "$stalled" ]; then
            stall_since=""
        else
            [ -n "$stall_since" ] || stall_since=$SECONDS
            if [ $((SECONDS - stall_since)) -ge "$stall_limit" ]; then
                gh run view "$run_id" -R "$repo" || true
                echo
                # The last attempt: a cancelled run could not be re-run here.
                if [ "$rel_attempt" -ge "$max_attempts" ]; then
                    pushed "the Release run" "its approval gate stalled: $stalled is queued with no runner, and there is nothing to approve ($run_url). This is attempt $rel_attempt of $max_attempts, so the script cancels and re-runs nothing; nothing was approved here. By hand, when runners are free: gh run cancel $run_id -R $repo, then gh run rerun $run_id -R $repo --failed, and approve in the Actions tab"
                fi
                echo "release: the run has not asked for the \"release\" approval: $stalled is queued with no runner, and there is nothing to approve ($run_url). Nothing was approved here."
                printf 'release: type cancel to cancel the run; its jobs no runner picked up are then re-run (attempt %s of %s): ' \
                    "$((rel_attempt + 1))" "$max_attempts"
                read -r answer
                if [ "$answer" != cancel ]; then
                    pushed "the Release run" "its approval gate stalled, and it was left as it is (you typed \"$answer\"). By hand: gh run cancel $run_id -R $repo, then gh run rerun $run_id -R $repo --failed, and approve in the Actions tab"
                fi
                # The prompt may have waited a long time: cancel only if the
                # run is still as it was when the prompt was shown.
                stall_since=""
                if ! changed=$(stall_changed "$rel_attempt" "$stalled"); then
                    echo "release: not cancelled: the run could not be read again; watching it again"
                    read_failed "the run, before cancelling"
                    continue
                fi
                if [ -n "$changed" ]; then
                    echo "release: not cancelled: $changed while you answered; watching it again"
                    continue
                fi
                if ! gh run cancel "$run_id" -R "$repo"; then
                    pushed "the cancel" "gh refused to cancel the run; cancel it by hand: gh run cancel $run_id -R $repo"
                fi
                echo "release: cancelled; the jobs no runner picked up are re-run once the run has ended"
                stall_since=""
                nap 20
                continue
            fi
        fi
    else
        stall_since=""
    fi
    if [ -n "$failed" ]; then
        if no_runner_only "$failed" && [ "$approved" = 0 ]; then
            names=$(job_names "$failed")
            if [ "$rel_status" != completed ]; then
                if [ "$rel_status" = waiting ]; then
                    if ! pending=$(pending_release); then
                        read_failed "the run's pending deployments"
                        continue
                    fi
                    if [ -n "$pending" ]; then
                        gh run view "$run_id" -R "$repo" || true
                        pushed "the Release run" "no runner picked up $names while the run waits for the \"release\" approval, so the run cannot end by itself; nothing is published yet, and nothing was approved here. Reject the deployment (or cancel the run) in the Actions tab, re-run the failed jobs, and approve there"
                    fi
                fi
                nap 20
                continue
            fi
            if [ "$rel_attempt" -ge "$max_attempts" ]; then
                gh run view "$run_id" -R "$repo" || true
                pushed "the Release run" "no runner picked up $names, after $max_attempts attempts; nothing was published. Re-run the failed jobs in the Actions tab when runners are free"
            fi
            echo "release: no runner picked up $names; re-running the failed jobs (attempt $((rel_attempt + 1)) of $max_attempts): $run_url"
            if ! gh run rerun "$run_id" -R "$repo" --failed; then
                pushed "the re-run" "gh refused to re-run the failed jobs; run it by hand: gh run rerun $run_id -R $repo --failed"
            fi
            expected=$((rel_attempt + 1))
            nap 20
            continue
        fi
        gh run view "$run_id" -R "$repo" || true
        if no_runner_only "$failed"; then
            pushed "the Release run" "no runner picked up $(job_names "$failed") after an approval; the script re-runs nothing once a deployment is approved"
        fi
        pushed "the Release run" "a job failed or was cancelled"
    fi
    # Ended with only the jobs the gate let through unsuccessful: the
    # release is out without them.
    if [ "$rel_status" = completed ] && [ -n "$accepted" ]; then
        echo "release: warning: no runner picked up $(job_names "$accepted"); the Release gate let the release go on without them" >&2
        break
    fi
    case "$rel_status $rel_conclusion" in
        "completed success") break ;;
        completed*) gh run view "$run_id" -R "$repo" || true; pushed "the Release run" "it ended as \"$rel_conclusion\"" ;;
        waiting*)
            if [ "$pending_read" = 0 ] && ! pending=$(pending_release); then
                read_failed "the run's pending deployments"
                continue
            fi
            if [ -z "$pending" ]; then
                nap 15
                continue
            fi
            if [ "$approved" -ge 2 ]; then
                gh run view "$run_id" -R "$repo" || true
                pushed "the approval" "the run asks the \"release\" environment a third time, which it should not; approve or reject it in the Actions tab"
            fi
            gh run view "$run_id" -R "$repo" || true
            if [ "$approved" = 0 ]; then
                echo "release: the crates.io publish waits for the \"release\" environment; approving it on the version you typed"
            else
                echo "release: the container images wait for the \"release\" environment; approving them on the version you typed"
            fi
            gh api -X POST "repos/$repo/actions/runs/$run_id/pending_deployments" \
                -F "environment_ids[]=$pending" -f state=approved \
                -f comment="Approved with just release $tag (the version typed back at the start)" >/dev/null
            approvals=$((approvals + 1))
            echo "release: approved"
            ;;
    esac
    nap 20
done
pass "the Release run succeeded"
macos_missing=false
grep -qxF "true|Binary (aarch64-apple-darwin)" <<<"$accepted" && macos_missing=true

# After: what was published.
if curl -fsS -A "$agent" "$index_url" | grep -qF "\"vers\":\"$version\""; then
    pass "crates.io has $crate $version"
else
    echo "release: check: crates.io's index does not show $version yet; look again in a few minutes" >&2
fi
assets=$(gh release view "$tag" -R "$repo" --json assets --jq '.assets[].name')
archives=$(echo "$assets" | grep -c "^joedocs-$version-.*\.tar\.gz$" || true)
expected_archives=3
$macos_missing && expected_archives=2
if [ "$archives" = "$expected_archives" ] && echo "$assets" | grep -qx SHA256SUMS; then
    pass "the GitHub release has $expected_archives archives and SHA256SUMS"
else
    echo "release: check: the GitHub release has $archives archives (not $expected_archives)$(echo "$assets" | grep -qx SHA256SUMS || echo ' and no SHA256SUMS')" >&2
fi
if gh pr list -R "$tap" --state all --search "joedocs $version in:title" --json number --jq '.[0].number' | grep -q .; then
    pass "the tap has its joedocs $version pull request"
else
    echo "release: check: no joedocs $version pull request on $tap yet; its daily check bumps the formula" >&2
fi

echo
echo "release: $tag is out. Still to do:"
if $macos_missing; then
    echo "  - it went out without the macOS archive (GitHub had no runner for it): when macOS runners are free, add it with gh workflow run release-macos-archive.yml -R $repo --ref $tag (it waits for your approval in the \"release\" environment);"
fi
cat <<EOF
  - sign its checksums$($macos_missing && echo ', once that archive is there' || true): just sign-release $tag (docs/release-signing.md);
  - check the container images (docs/developer-guide.md, Container images);
  - archive the shipped backlog items, close the issues the release fixed, and sign off the plan.
EOF
