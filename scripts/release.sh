#!/usr/bin/env bash
# Release vX.Y.Z from a merged main (`just release vX.Y.Z [--dry-run]`).
#
# Runs in the maintainer's terminal, with their signing key and their `gh`
# login (a reviewer of the `release` environment). Checks everything first
# and stops at the first problem, naming the step and the reason. The CI
# check comes last: it waits for CI on origin/main's head to finish, and
# re-runs jobs that failed only because no runner picked them up (no step
# run, no runner), up to 3 attempts in all. Then it signs and pushes the
# tag, watches the Release run (re-running such jobs the same way until the
# first approval, never after), and asks for the version typed back once,
# which approves both of the run's `release` deployments (the crates.io
# publish, then the container images). It never deletes or moves a pushed
# tag. See docs/developer-guide.md, Releasing.
#
# --dry-run runs every check, reports each one, and prints the commands it
# would run; it changes nothing (it reads the remote with `git ls-remote`
# instead of pulling) and never waits or re-runs.
#
# Needs: git, gh, curl, cargo-deny. Linux and macOS (no GNU-only flags).
#
# Test-only settings, for scripts/release-test.sh (`just release-test`);
# never set them for a real release:
#   JOEDOCS_RELEASE_TEST=1        skip the terminal check (answers come on stdin)
#   JOEDOCS_RELEASE_PAUSE=<s>     every pause between polls, instead of 10 to 30 s
#   JOEDOCS_RELEASE_CI_LIMIT=<s>  how long to wait for one CI attempt (3600)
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

# 8. No active RustSec advisory (AGENTS.md, Security).
if cargo deny check advisories >/dev/null 2>&1; then
    pass "cargo deny check advisories"
else
    fail "advisories" "cargo deny check advisories fails (just advisories): no production release while an advisory is active"
fi

# The jobs of run $1 that failed, were cancelled or timed out, one per line:
# "true|<name>" when the job ran no step and had no runner (no runner picked
# it up, so re-running it is safe), "false|<name>" otherwise.
unsuccessful_jobs() {
    gh api "repos/$repo/actions/runs/$1/jobs?per_page=100" \
        --jq '.jobs[] | select(.conclusion == "failure" or .conclusion == "cancelled" or .conclusion == "timed_out") | "\((.steps | length) == 0 and (.runner_name // "") == "")|\(.name)"' \
        2>/dev/null || true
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

# 9. CI passed on origin/main's head (last, so every other problem is
# reported first). A dry run looks once. A real run waits for a run to
# appear (5 minutes) and to finish (an hour per attempt), re-runs the jobs
# no runner picked up (up to 3 attempts in all), and reads origin/main
# again before tagging.
if [ -n "$remote_main" ]; then
    short=${remote_main:0:7}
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
            break
        fi
        failed=$(unsuccessful_jobs "$ci_id")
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
    # The tag goes on the commit CI checked: stop if main moved meanwhile.
    if ! $dry && [ "$ci_conclusion" = success ]; then
        now_main=$(git ls-remote origin refs/heads/main | cut -f1)
        if [ "$now_main" != "$remote_main" ]; then
            fail "origin/main" "main moved to ${now_main:0:7} while waiting for CI on $short; run \`just release $tag\` again"
        fi
    fi
fi

if $dry; then
    echo
    echo "release: then the real run would:"
    run git tag -s "$tag" -m "JoeDocs $version"
    run git tag -v "$tag"
    run git push origin "$tag"
    echo "release: would watch the Release run for $tag, re-run jobs no runner picked up until the first approval, and at its first 'release' deployment show the run and ask you to type $version, which approves the crates.io publish and then the container images"
    echo "release: would check crates.io, the GitHub release's three archives and SHA256SUMS, and the tap's pull request"
    if [ "$failures" -gt 0 ]; then
        echo "release: dry run: $failures check(s) failed" >&2
        exit 1
    fi
    echo "release: dry run: every check passed"
    exit 0
fi

# Tag, check the signature, push.
run git tag -s "$tag" -m "JoeDocs $version"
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

# Find the Release run for the tag.
run_id=""
for _ in $(seq 1 30); do
    run_id=$(gh run list -R "$repo" --workflow release.yml --branch "$tag" --limit 1 \
        --json databaseId --jq '.[0].databaseId // empty' 2>/dev/null || true)
    [ -n "$run_id" ] && break
    nap 10
done
[ -n "$run_id" ] || pushed "the Release run" "no run of release.yml for $tag after 5 minutes"
echo "release: watching https://github.com/$repo/actions/runs/$run_id"

# Watch until it waits for an approval, fails or ends. The run asks the
# `release` environment twice: publish (crates.io), then image-publish (the
# container images, after the GitHub release). The version typed back once,
# at the first, approves the release: the second is approved on that answer,
# and anything past the second is left to the Actions tab. Until the first
# approval nothing is published, so jobs no runner picked up are re-run
# (up to 3 attempts in all) once the run has ended; after it, nothing is
# re-run here.
approvals=0
expected=1
while true; do
    IFS='|' read -r rel_status rel_conclusion rel_attempt <<<"$(gh run view "$run_id" -R "$repo" \
        --json status,conclusion,attempt --jq '"\(.status)|\(.conclusion)|\(.attempt)"')"
    if [ "${rel_attempt:-1}" -lt "$expected" ]; then
        # The re-run has not started yet.
        nap 20
        continue
    fi
    failed=$(unsuccessful_jobs "$run_id")
    if [ -n "$failed" ]; then
        if no_runner_only "$failed" && [ "$approvals" = 0 ]; then
            names=$(job_names "$failed")
            if [ "$rel_status" != completed ]; then
                nap 20
                continue
            fi
            if [ "$rel_attempt" -ge "$max_attempts" ]; then
                gh run view "$run_id" -R "$repo"
                pushed "the Release run" "no runner picked up $names, after $max_attempts attempts; nothing was published. Re-run the failed jobs in the Actions tab when runners are free"
            fi
            echo "release: no runner picked up $names; re-running the failed jobs (attempt $((rel_attempt + 1)) of $max_attempts): https://github.com/$repo/actions/runs/$run_id"
            if ! gh run rerun "$run_id" -R "$repo" --failed; then
                pushed "the re-run" "gh refused to re-run the failed jobs; run it by hand: gh run rerun $run_id -R $repo --failed"
            fi
            expected=$((rel_attempt + 1))
            nap 20
            continue
        fi
        gh run view "$run_id" -R "$repo"
        if no_runner_only "$failed"; then
            pushed "the Release run" "no runner picked up $(job_names "$failed") after an approval; the script re-runs nothing once a deployment is approved"
        fi
        pushed "the Release run" "a job failed or was cancelled"
    fi
    case "$rel_status $rel_conclusion" in
        "completed success") break ;;
        completed*) gh run view "$run_id" -R "$repo"; pushed "the Release run" "it ended as \"$rel_conclusion\"" ;;
        waiting*)
            pending=$(gh api "repos/$repo/actions/runs/$run_id/pending_deployments" \
                --jq '.[] | select(.environment.name == "release") | .environment.id')
            if [ -z "$pending" ]; then
                nap 15
                continue
            fi
            case "$approvals" in
                0)
                    gh run view "$run_id" -R "$repo"
                    echo
                    printf 'release: the run waits for the "release" environment. Type %s to approve the release: the crates.io publish now, and the container images after the GitHub release: ' "$version"
                    read -r answer
                    if [ "$answer" != "$version" ]; then
                        pushed "the approval" "not approved (you typed \"$answer\"); approve or reject it in the Actions tab"
                    fi
                    comment="Approved with just release $tag"
                    ;;
                1)
                    echo "release: the container images wait for the \"release\" environment; approving them on the version you typed"
                    comment="Approved with just release $tag (the version typed back at the first approval)"
                    ;;
                *)
                    gh run view "$run_id" -R "$repo"
                    pushed "the approval" "the run asks the \"release\" environment a third time, which it should not; approve or reject it in the Actions tab"
                    ;;
            esac
            gh api -X POST "repos/$repo/actions/runs/$run_id/pending_deployments" \
                -F "environment_ids[]=$pending" -f state=approved \
                -f comment="$comment" >/dev/null
            approvals=$((approvals + 1))
            echo "release: approved"
            ;;
    esac
    nap 20
done
pass "the Release run succeeded"

# After: what was published.
if curl -fsS -A "$agent" "$index_url" | grep -qF "\"vers\":\"$version\""; then
    pass "crates.io has $crate $version"
else
    echo "release: check: crates.io's index does not show $version yet; look again in a few minutes" >&2
fi
assets=$(gh release view "$tag" -R "$repo" --json assets --jq '.assets[].name')
archives=$(echo "$assets" | grep -c "^joedocs-$version-.*\.tar\.gz$" || true)
if [ "$archives" = 3 ] && echo "$assets" | grep -qx SHA256SUMS; then
    pass "the GitHub release has three archives and SHA256SUMS"
else
    echo "release: check: the GitHub release has $archives archives$(echo "$assets" | grep -qx SHA256SUMS || echo ' and no SHA256SUMS')" >&2
fi
if gh pr list -R "$tap" --state all --search "joedocs $version in:title" --json number --jq '.[0].number' | grep -q .; then
    pass "the tap has its joedocs $version pull request"
else
    echo "release: check: no joedocs $version pull request on $tap yet; its daily check bumps the formula" >&2
fi

cat <<EOF

release: $tag is out. Still to do:
  - check the container images (docs/developer-guide.md, Container images);
  - archive the shipped backlog items, close the issues the release fixed, and sign off the plan.
EOF
