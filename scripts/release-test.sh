#!/usr/bin/env bash
# Checks scripts/release.sh (`just release`) against a fake `gh`
# (`just release-test`).
#
# Each case copies the release script into a new git repository in a
# temporary directory, with a bare `origin` beside it, a throwaway SSH
# signing key, and fakes of `gh`, `curl`, `cargo` and `npm` first on PATH. The fake
# `gh` answers from the case's files and records every call. Nothing touches
# this repository, the network, your git configuration or your signing key.
#
# Needs: bash, git, ssh-keygen. Linux and macOS.
set -euo pipefail
cd "$(dirname "$0")/.."

source_script=$PWD/scripts/release.sh
work=$(mktemp -d "${TMPDIR:-/tmp}/joedocs-release-test.XXXXXX")
trap 'rm -rf "$work"' EXIT

command -v ssh-keygen >/dev/null || {
    echo "release-test: needs ssh-keygen (for a throwaway signing key)" >&2
    exit 1
}

version=9.9.9
previous=9.9.8
tag=v$version
today=$(date -u +%Y-%m-%d)
passed=0
failed=0

# The fakes, shared by every case. The fake gh reads $FAKE (the case's
# directory): for each kind of call it keeps a counter, answers with the file
# <key>.<n> (or the nearest lower n, or <key>), runs <key>.<n>.hook first when
# there is one, and exits with <key>.<n>.exit, or else <key>.exit, when there
# is one.
bin=$work/bin
mkdir -p "$bin"
cat >"$bin/gh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
echo "$*" >>"$FAKE/calls.log"
all="$*"
case "$1 $2" in
    "run list")
        # With relrun-commit (a commit hash), a Release run lookup that does
        # not ask for that commit is answered relrun-stale: an older run of
        # the same tag name, from a tag deleted since.
        if [[ $all == *ci.yml* ]]; then
            key=ci
        elif [ -f "$FAKE/relrun-commit" ] && [[ $all != *"--commit $(cat "$FAKE/relrun-commit")"* ]]; then
            key=relrun-stale
        else
            key=relrun
        fi
        ;;
    "run view") if [[ $all == *--json* ]]; then key="state-$3"; else key=show; fi ;;
    "run rerun") key="rerun-$3" ;;
    "run cancel") key="cancel-$3" ;;
    "release view") key=assets ;;
    "pr list") key=tap ;;
    *)
        if [[ $1 == api && $all == *"-X POST"* ]]; then
            key=approve
        elif [[ $1 == api && $all =~ deployments/([0-9]+)/statuses ]]; then
            key="dstatus-${BASH_REMATCH[1]}"
        elif [[ $1 == api && $all == *"/deployments?"* ]]; then
            key=deployments
        elif [[ $1 == api && $all =~ actions/jobs/([0-9]+) ]]; then
            key="job-${BASH_REMATCH[1]}"
        elif [[ $1 == api && $all =~ runs/([0-9]+)/jobs ]]; then
            key="jobs-${BASH_REMATCH[1]}"
        elif [[ $1 == api && $all =~ runs/([0-9]+)/approvals ]]; then
            key="approvals-${BASH_REMATCH[1]}"
        elif [[ $1 == api ]]; then
            key=pending
        else
            echo "fake gh: unexpected call: $all" >&2
            exit 3
        fi
        ;;
esac
count=$(( $(cat "$FAKE/$key.count" 2>/dev/null || echo 0) + 1 ))
echo "$count" >"$FAKE/$key.count"
if [ -x "$FAKE/$key.$count.hook" ]; then "$FAKE/$key.$count.hook"; fi
answer=""
for ((n = count; n >= 1; n--)); do
    if [ -f "$FAKE/$key.$n" ]; then answer="$FAKE/$key.$n"; break; fi
done
if [ -z "$answer" ] && [ -f "$FAKE/$key" ]; then answer="$FAKE/$key"; fi
if [ -n "$answer" ]; then cat "$answer"; fi
if [ -f "$FAKE/$key.$count.exit" ]; then exit "$(cat "$FAKE/$key.$count.exit")"; fi
if [ -f "$FAKE/$key.exit" ]; then exit "$(cat "$FAKE/$key.exit")"; fi
exit 0
EOF
cat >"$bin/curl" <<EOF
#!/usr/bin/env bash
echo '{"name":"joedocs","vers":"$previous","deps":[],"yanked":false}'
EOF
# The advisory checks: the fake cargo and npm record their calls and pass,
# unless the case has a file cargo.exit or npm.exit.
for tool in cargo npm; do
    cat >"$bin/$tool" <<EOF
#!/usr/bin/env bash
echo "$tool \$*" >>"\$FAKE/calls.log"
if [ -f "\$FAKE/$tool.exit" ]; then exit "\$(cat "\$FAKE/$tool.exit")"; fi
exit 0
EOF
done
chmod +x "$bin/gh" "$bin/curl" "$bin/cargo" "$bin/npm"

# Git sees only the case's own configuration.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME="Release Test" GIT_AUTHOR_EMAIL=release-test@example.invalid
export GIT_COMMITTER_NAME="Release Test" GIT_COMMITTER_EMAIL=release-test@example.invalid

ssh-keygen -q -t ed25519 -N "" -C release-test -f "$work/signing-key"
echo "release-test@example.invalid $(cat "$work/signing-key.pub")" >"$work/allowed-signers"

# A new case: a repository on main with origin, ready for v9.9.9.
new_case() {
    case_dir=$work/cases/$1
    repo_dir=$case_dir/repo
    FAKE=$case_dir/fake
    export FAKE
    mkdir -p "$FAKE" "$repo_dir/scripts"
    git init -q --bare -b main "$case_dir/origin.git"
    git -C "$repo_dir" init -q -b main
    git -C "$repo_dir" config gpg.format ssh
    git -C "$repo_dir" config user.signingkey "$work/signing-key"
    git -C "$repo_dir" config gpg.ssh.allowedSignersFile "$work/allowed-signers"
    git -C "$repo_dir" config user.name "Release Test"
    git -C "$repo_dir" config user.email release-test@example.invalid
    cp "$source_script" "$repo_dir/scripts/release.sh"
    printf '[package]\nname = "joedocs"\nversion = "%s"\n' "$version" >"$repo_dir/Cargo.toml"
    printf '# Changelog\n\n## [%s] - %s\n\n- Test.\n' "$version" "$today" >"$repo_dir/CHANGELOG.md"
    printf 'docker-first-run-test release="%s":\n    true\n' "$previous" >"$repo_dir/justfile"
    printf '#!/usr/bin/env bash\nrelease="${1:-%s}"\n' "$previous" >"$repo_dir/scripts/docker-first-run-test.sh"
    git -C "$repo_dir" add -A
    git -C "$repo_dir" commit -q -m "Release $version"
    git -C "$repo_dir" remote add origin "$case_dir/origin.git"
    git -C "$repo_dir" push -q -u origin main
    # The Release run, unless a case says otherwise: it succeeds at once,
    # with no approval recorded on GitHub.
    echo 900 >"$FAKE/relrun"
    echo "completed|success|1" >"$FAKE/state-900"
    echo 0 >"$FAKE/approvals-900"
}

# Writes the fake answer $2 for the key $1.
answer() { printf '%s\n' "$2" >"$FAKE/$1"; }

# Runs the release script in the case's repository, answering on stdin the
# lines of $answers (by default the version, the one answer a release needs;
# `none` for no answer at all); $@ are its arguments,
# $ci_limit (when set) its CI wait limit and $stall_limit (when set) its
# stalled-gate limit. A case that never ends is stopped after 60 seconds, by
# a watchdog in Bash (macOS has no `timeout`).
run_release() {
    local pid watchdog
    set +e
    if [ "$answers" = none ]; then
        : >"$case_dir/in"
    else
        printf '%s\n' ${answers:-$version} >"$case_dir/in"
    fi
    (cd "$repo_dir" &&
        exec env PATH="$bin:$PATH" JOEDOCS_RELEASE_TEST=1 JOEDOCS_RELEASE_PAUSE=0 \
            ${ci_limit:+JOEDOCS_RELEASE_CI_LIMIT=$ci_limit} \
            ${stall_limit:+JOEDOCS_RELEASE_STALL_LIMIT=$stall_limit} \
            bash scripts/release.sh "$@" <"$case_dir/in") >"$case_dir/out" 2>&1 &
    pid=$!
    (
        for ((tick = 0; tick < 600; tick++)); do
            kill -0 "$pid" 2>/dev/null || exit 0
            sleep 0.1
        done
        echo "release-test: stopped after 60 seconds" >>"$case_dir/out"
        kill "$pid" 2>/dev/null
    ) >/dev/null 2>&1 &
    watchdog=$!
    wait "$pid"
    status=$?
    kill "$watchdog" 2>/dev/null
    wait "$watchdog" 2>/dev/null
    set -e
}
ci_limit=""
stall_limit=""
answers=""

calls() { grep -c "$1" "$FAKE/calls.log" 2>/dev/null || true; }
# How many times the script asked for the version.
asked() { grep -c "Type $version to release it" "$case_dir/out" || true; }
tagged() { [ -n "$(git -C "$case_dir/origin.git" tag -l "$tag")" ]; }

# Records the case's result; $2 is the check, a command that must succeed.
check() {
    if eval "$2"; then
        passed=$((passed + 1))
        echo "release-test: ok   $1"
    else
        failed=$((failed + 1))
        echo "release-test: FAIL $1 (check: $2; exit $status)" >&2
        sed 's/^/    | /' "$case_dir/out" >&2
    fi
}

ci_url="https://github.com/joelee/joedocs-mcp/actions/runs/100"

# 1. CI in progress, then a success: waits, then tags and pushes.
new_case progress-then-success
answer ci.1 "100|in_progress||1|$ci_url"
answer ci.3 "100|completed|success|1|$ci_url"
run_release "$tag"
check "CI in progress, then success: waits, then tags" \
    '[ $status = 0 ] && grep -q "waiting for CI on origin/main" "$case_dir/out" && tagged && grep -q "the Release run succeeded" "$case_dir/out"'
check "the pushed tag is on the commit CI checked" \
    '[ "$(git -C "$case_dir/origin.git" rev-parse "$tag^{commit}")" = "$(git -C "$case_dir/origin.git" rev-parse main)" ]'

# 1b. The advisory checks: both run, and each stops the release before CI
# is read or anything is tagged.
check "both advisory checks run before the tag" \
    '[ "$(calls "cargo deny check advisories")" = 1 ] && [ "$(calls "npm audit --package-lock-only")" = 1 ]'
new_case rustsec-advisory
answer cargo.exit 1
run_release "$tag"
check "a RustSec advisory stops the release without a tag" \
    '[ $status = 1 ] && grep -q "FAILED at advisories: cargo deny check advisories fails" "$case_dir/out" && [ "$(asked)" = 0 ] && ! tagged && [ "$(calls "ci.yml")" = 0 ]'
new_case npm-advisory
answer npm.exit 1
run_release "$tag"
check "an npm advisory stops the release without a tag" \
    '[ $status = 1 ] && grep -q "FAILED at advisories: npm audit --package-lock-only fails" "$case_dir/out" && ! tagged && [ "$(calls "ci.yml")" = 0 ]'

# 2. CI in progress, then a failure of a job that ran: stops, no tag.
new_case progress-then-failure
answer ci.1 "100|in_progress||1|$ci_url"
answer ci.2 "100|completed|failure|1|$ci_url"
answer jobs-100 "false|just ci (ubuntu-24.04)"
run_release "$tag"
check "CI in progress, then failure: stops without a tag" \
    '[ $status = 1 ] && grep -q "ended as \"failure\"" "$case_dir/out" && ! tagged && [ "$(calls "run rerun")" = 0 ]'

# 3. No run at first; it appears late, and succeeds.
new_case late-run
answer ci.3 "100|completed|success|1|$ci_url"
run_release "$tag"
check "a CI run that appears late is waited for" \
    '[ $status = 0 ] && [ "$(calls "ci.yml")" -ge 3 ] && tagged'

# 4. Still running at the time limit: stops, no tag.
new_case time-limit
answer ci "100|in_progress||1|$ci_url"
ci_limit=0
run_release "$tag"
ci_limit=""
check "the time limit stops the wait without a tag" \
    '[ $status = 1 ] && grep -q "still running after 0 minutes" "$case_dir/out" && ! tagged'

# 5. main moves while CI runs: stops before tagging.
new_case main-moves
git clone -q "$case_dir/origin.git" "$case_dir/other"
cat >"$FAKE/ci.1.hook" <<EOF
#!/usr/bin/env bash
git -C "$case_dir/other" commit -q --allow-empty -m moved
git -C "$case_dir/other" push -q origin main
EOF
chmod +x "$FAKE/ci.1.hook"
answer ci.1 "100|in_progress||1|$ci_url"
answer ci.2 "100|completed|success|1|$ci_url"
run_release "$tag"
check "main moving while waiting stops before the tag" \
    '[ $status = 1 ] && grep -q "main moved to" "$case_dir/out" && ! tagged'

# 6. A job no runner picked up is re-run once, then CI succeeds. The first
# look after the re-run still shows attempt 1, which must not re-run again.
new_case no-runner-rerun
answer ci.1 "100|completed|cancelled|1|$ci_url"
answer ci.2 "100|completed|cancelled|1|$ci_url"
answer ci.3 "100|completed|success|2|$ci_url"
answer jobs-100 "true|just ci (ubuntu-24.04)"
run_release "$tag"
check "a job no runner picked up is re-run once, then CI passes" \
    '[ $status = 0 ] && [ "$(calls "run rerun 100")" = 1 ] && grep -q "re-running the failed jobs (attempt 2 of 3)" "$case_dir/out" && tagged'

# 7. No runner on any attempt: re-runs twice, then stops at 3 attempts.
new_case never-a-runner
answer ci.1 "100|completed|cancelled|1|$ci_url"
answer ci.2 "100|completed|cancelled|2|$ci_url"
answer ci.3 "100|completed|cancelled|3|$ci_url"
answer jobs-100 "true|just ci (ubuntu-24.04)"
run_release "$tag"
check "no runner on any attempt stops after 3 attempts" \
    '[ $status = 1 ] && [ "$(calls "run rerun 100")" = 2 ] && grep -q "after 3 attempts" "$case_dir/out" && ! tagged'

# 8. A real failure beside a no-runner job: no re-run.
new_case real-failure
answer ci "100|completed|failure|1|$ci_url"
printf 'true|just ci (macos-15)\nfalse|just ci (ubuntu-24.04)\n' >"$FAKE/jobs-100"
run_release "$tag"
check "a job that ran and failed is not re-run" \
    '[ $status = 1 ] && [ "$(calls "run rerun")" = 0 ] && grep -q "ended as \"failure\"" "$case_dir/out" && ! tagged'

# 9. A dry run with CI running: reports it, looks once, never waits.
new_case dry-run-running
answer ci "100|in_progress||1|$ci_url"
run_release "$tag" --dry-run
check "a dry run reports a running CI without waiting" \
    '[ $status = 1 ] && grep -q "still running" "$case_dir/out" && [ "$(calls "ci.yml")" = 1 ] && grep -q "dry run: 1 check(s) failed" "$case_dir/out" && ! tagged'

# 10. The Release run: a binary job no runner picked up, before any
# approval, is re-run; then the run waits, is approved twice, and succeeds.
new_case release-rerun-before-approval
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "completed|failure|1"
answer jobs-900.1 "true|Binary (aarch64-apple-darwin)"
answer state-900.2 "waiting||2"
answer jobs-900.2 ""
answer state-900.4 "completed|success|2"
answer pending 1234
run_release "$tag"
check "the Release run re-runs a no-runner job before the first approval" \
    '[ $status = 0 ] && [ "$(calls "run rerun 900")" = 1 ] && [ "$(calls "X POST")" = 2 ] && [ "$(asked)" = 1 ] && grep -q "the Release run succeeded" "$case_dir/out"'

# 11. The Release run: a job no runner picked up after an approval is not
# re-run; the script stops, leaving the tag.
new_case release-no-rerun-after-approval
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "waiting||1"
answer jobs-900.1 ""
answer state-900.2 "completed|failure|1"
answer jobs-900.2 "true|Publish the container images"
answer pending 1234
run_release "$tag"
check "the Release run re-runs nothing after an approval" \
    '[ $status = 1 ] && [ "$(calls "run rerun")" = 0 ] && grep -q "after an approval" "$case_dir/out" && tagged'

# 12. The Release run: an approval made in the Actions tab (recorded on
# GitHub, not by the script), then a job no runner picked up: no re-run, and
# no claim that nothing was published.
new_case release-approved-elsewhere
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "in_progress||1"
answer jobs-900.1 ""
answer state-900.2 "completed|failure|1"
answer jobs-900.2 "true|Homebrew"
answer approvals-900.2 1
run_release "$tag"
check "an approval made outside the script stops any re-run" \
    '[ $status = 1 ] && [ "$(calls "run rerun")" = 0 ] && [ "$(calls "X POST")" = 0 ] && grep -q "after an approval" "$case_dir/out" && ! grep -q "nothing was published" "$case_dir/out"'

# 13. The Release run waits for the release approval while a job beside it
# had no runner: it stops, approving nothing, instead of waiting forever.
new_case release-no-runner-while-waiting
answer ci "100|completed|success|1|$ci_url"
answer state-900 "waiting||1"
answer jobs-900 "true|Image (build and smoke-test)"
answer pending 1234
run_release "$tag"
check "a no-runner job while the run waits for the approval stops the watch" \
    '[ $status = 1 ] && [ "$(calls "X POST")" = 0 ] && [ "$(calls "run rerun")" = 0 ] && grep -q "while the run waits for the \"release\" approval" "$case_dir/out" && ! grep -q "release: approved" "$case_dir/out"'

# 14. The run's state cannot be read: the watch stops after 5 tries.
new_case release-state-unreadable
answer ci "100|completed|success|1|$ci_url"
rm "$FAKE/state-900"
answer state-900.exit 1
run_release "$tag"
check "a run state that cannot be read stops the watch after 5 tries" \
    '[ $status = 1 ] && [ "$(calls "run view 900 -R joelee/joedocs-mcp --json")" = 5 ] && grep -q "5 polls in a row could not read the run'"'"'s status (the last: the run'"'"'s state)" "$case_dir/out" && grep -q "actions/runs/900" "$case_dir/out"'

# 15. The jobs cannot be read while the run waits: no approval prompt, and
# the watch stops after 5 tries.
new_case release-jobs-unreadable
answer ci "100|completed|success|1|$ci_url"
answer state-900 "waiting||1"
answer jobs-900.exit 1
answer pending 1234
run_release "$tag"
check "jobs that cannot be read never lead to the approval prompt" \
    '[ $status = 1 ] && [ "$(calls "X POST")" = 0 ] && ! grep -q "release: approved" "$case_dir/out" && grep -q "(the last: the run'"'"'s jobs)" "$case_dir/out"'

# 16. The local checkout moves while CI runs (origin/main does not): stops
# before tagging.
new_case local-head-moves
cat >"$FAKE/ci.1.hook" <<HOOK
#!/usr/bin/env bash
git -C "$repo_dir" commit -q --allow-empty -m "local work"
HOOK
chmod +x "$FAKE/ci.1.hook"
answer ci.1 "100|in_progress||1|$ci_url"
answer ci.2 "100|completed|success|1|$ci_url"
run_release "$tag"
check "a local checkout that moves while waiting stops before the tag" \
    '[ $status = 1 ] && grep -q "the checkout moved" "$case_dir/out" && ! tagged && [ -z "$(git -C "$repo_dir" tag -l "$tag")" ]'

# 17. A dry run names the checked commit in the tag command.
new_case dry-run-tag-commit
answer ci "100|completed|success|1|$ci_url"
run_release "$tag" --dry-run
check "a dry run tags the checked commit by its hash" \
    '[ $status = 0 ] && grep -q "would run: git tag -s $tag $(git -C "$repo_dir" rev-parse HEAD) -m" "$case_dir/out"'

# 18. The pending deployments cannot be read while the run waits (every
# other read succeeds): the watch stops after 5 polls, approving nothing.
new_case release-pending-unreadable
answer ci "100|completed|success|1|$ci_url"
answer state-900 "waiting||1"
answer jobs-900 ""
answer pending.exit 1
run_release "$tag"
check "pending deployments that cannot be read stop the watch after 5 polls" \
    '[ $status = 1 ] && [ "$(calls "X POST")" = 0 ] && ! grep -q "release: approved" "$case_dir/out" && grep -q "(the last: the run'"'"'s pending deployments)" "$case_dir/out" && grep -q "actions/runs/900" "$case_dir/out"'

# 19. The publish was approved in the Actions tab: the container images are
# approved on the version typed at the start, with no second question.
new_case release-publish-approved-elsewhere
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "waiting||1"
answer state-900.2 "completed|success|1"
answer jobs-900 ""
answer approvals-900 1
answer pending 1234
run_release "$tag"
check "after an outside approval the container images are approved without asking again" \
    '[ $status = 0 ] && [ "$(calls "X POST")" = 1 ] && [ "$(asked)" = 1 ] && grep -q "the container images wait" "$case_dir/out"'

# 20. Different reads fail on five polls in a row (the jobs four times,
# then the approvals): the watch stops, naming the polls and the last read.
new_case release-mixed-reads-unreadable
answer ci "100|completed|success|1|$ci_url"
answer state-900 "waiting||1"
answer jobs-900 ""
for n in 1 2 3 4; do answer "jobs-900.$n.exit" 1; done
answer approvals-900.1.exit 1
answer pending 1234
run_release "$tag"
check "five polls failing on different reads stop the watch, naming the last" \
    '[ $status = 1 ] && [ "$(calls "X POST")" = 0 ] && grep -q "5 polls in a row could not read the run'"'"'s status (the last: the run'"'"'s approvals)" "$case_dir/out" && grep -q "actions/runs/900" "$case_dir/out"'

# The stalled approval gate (0.6.7): the run is in progress, GitHub has a
# `release` deployment for the publish job that waits with no runner, and
# no pending deployment to approve. The stall cases set the limit to 0 so
# the first such poll is past it.
stall_case() {
    new_case "$1"
    answer ci "100|completed|success|1|$ci_url"
    answer state-900.1 "in_progress||1"
    answer jobs-900.1 ""
    answer deployments 77
    answer dstatus-77 "waiting|https://github.com/joelee/joedocs-mcp/actions/runs/900/job/555"
    answer job-555 "Publish to crates.io"
}

# 21. Stalled, and the user types cancel: the run is cancelled, its jobs no
# runner picked up are re-run, then it asks for the approval and succeeds.
# The second reading of the state, after cancel, finds the run unchanged.
stall_case release-stalled-cancel
answer state-900.2 "in_progress||1"
answer state-900.3 "completed|cancelled|1"
answer jobs-900.2 "true|Publish to crates.io"
answer state-900.4 "waiting||2"
answer jobs-900.3 ""
answer deployments.3 ""
answer pending.1 ""
answer pending.3 1234
answer state-900.6 "completed|success|2"
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "a stalled gate, then cancel: cancels, re-runs and approves" \
    '[ $status = 0 ] && grep -q "Publish to crates.io is queued with no runner" "$case_dir/out" && grep -q "actions/runs/900" "$case_dir/out" && [ "$(calls "run cancel 900")" = 1 ] && [ "$(calls "run rerun 900")" = 1 ] && [ "$(calls "X POST")" = 2 ] && grep -q "the Release run succeeded" "$case_dir/out"'

# 22. Stalled, and the user types anything else: it stops with the
# commands, cancelling and approving nothing.
stall_case release-stalled-refused
answer state-900 "in_progress||1"
answer jobs-900 ""
answers="$version no"
stall_limit=0
run_release "$tag"
check "a stalled gate, then another answer: stops, cancels and approves nothing" \
    '[ $status = 1 ] && [ "$(calls "run cancel")" = 0 ] && [ "$(calls "X POST")" = 0 ] && [ "$(calls "run rerun")" = 0 ] && grep -q "gh run cancel 900 -R joelee/joedocs-mcp" "$case_dir/out" && tagged'

# 23. The same picture within the limit, then the run asks for the
# approval: approved as before, with no cancel offered.
stall_case release-gate-within-limit
answer state-900.2 "waiting||1"
answer jobs-900.2 ""
answer pending.1 ""
answer pending.2 1234
answer state-900.3 "completed|success|1"
answers=""
stall_limit=300
run_release "$tag"
check "a gate that asks within the limit is approved with no cancel" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && ! grep -q "type cancel" "$case_dir/out" && [ "$(calls "X POST")" = 1 ] && grep -q "the Release run succeeded" "$case_dir/out"'

# 24. A build job with no runner while the run is in progress is not a
# stalled gate: no deployment waits, so nothing is offered or cancelled.
stall_case release-build-job-no-runner
answer deployments ""
answer state-900.2 "completed|success|1"
stall_limit=0
answers=""
run_release "$tag"
check "a run with no waiting release deployment is never offered a cancel" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && ! grep -q "type cancel" "$case_dir/out"'

# 25 to 29. The run changes while the prompt waits for the answer (JD-112
# AMD01-01): the reading after cancel differs, so nothing is cancelled and
# the watch goes on, here to the run's success.
# 25. It now asks for the approval: approved as usual.
stall_case release-stall-then-pending
answer state-900.2 "in_progress||1"
answer state-900.3 "waiting||1"
answer jobs-900.2 ""
answer pending.1 ""
answer pending.2 1234
answer state-900.4 "completed|success|1"
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "the run asking for the approval during the prompt is not cancelled" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && grep -q "not cancelled: the run now asks" "$case_dir/out" && [ "$(calls "X POST")" = 1 ] && grep -q "the Release run succeeded" "$case_dir/out"'

# 26. A deployment was approved in the Actions tab.
stall_case release-stall-then-approved
answer state-900.2 "in_progress||1"
answer approvals-900.2 1
answer state-900.3 "completed|success|1"
answer pending ""
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "an approval during the prompt is not cancelled" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && grep -q "not cancelled: a \"release\" deployment was approved" "$case_dir/out"'

# 27. A runner picked the job up.
stall_case release-stall-then-runner
answer state-900.2 "in_progress||1"
answer pending ""
answer job-555.2 ""
answer state-900.3 "completed|success|1"
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "a runner picking the job up during the prompt is not cancelled" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && grep -q "not cancelled: Publish to crates.io is no longer queued" "$case_dir/out"'

# 28. The run moved to another attempt.
stall_case release-stall-then-attempt
answer state-900.2 "in_progress||2"
answer state-900.3 "completed|success|2"
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "a new attempt during the prompt is not cancelled" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && grep -q "not cancelled: the run moved to attempt 2" "$case_dir/out"'

# 29. The run cannot be read again.
stall_case release-stall-then-unreadable
answer state-900.2.exit 1
answer state-900.3 "completed|success|1"
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "a failed reading during the prompt cancels nothing" \
    '[ $status = 0 ] && [ "$(calls "run cancel")" = 0 ] && grep -q "not cancelled: the run could not be read again" "$case_dir/out"'

# 30. Stalled at the last attempt: no cancel is offered, as its jobs could
# not be re-run here; it stops with the link and the commands.
stall_case release-stall-last-attempt
answer state-900.1 "in_progress||3"
answers="$version cancel"
stall_limit=0
run_release "$tag"
check "a stall at the last attempt offers nothing and cancels nothing" \
    '[ $status = 1 ] && [ "$(calls "run cancel")" = 0 ] && [ "$(calls "run rerun")" = 0 ] && [ "$(calls "X POST")" = 0 ] && ! grep -q "type cancel" "$case_dir/out" && grep -q "attempt 3 of 3" "$case_dir/out" && grep -q "gh run cancel 900 -R joelee/joedocs-mcp" "$case_dir/out" && grep -q "actions/runs/900" "$case_dir/out"'
stall_limit=""
answers=""

# 32. main's CI: only macOS had no runner (its `just ci result` let it
# through): no re-run; the release goes on with a warning.
new_case main-ci-macos-no-runner
answer ci "100|completed|failure|1|$ci_url"
answer jobs-100 "true|just ci (macos-15)"
run_release "$tag"
check "main's CI with only macOS lacking a runner goes on, with a warning" \
    '[ $status = 0 ] && [ "$(calls "run rerun")" = 0 ] && grep -q "no runner picked up just ci (macos-15) on CI for origin/main" "$case_dir/out" && tagged && grep -q "the Release run succeeded" "$case_dir/out"'

# 33. The Release run: the macOS binary had no runner, and the Release gate
# let it through: the run asks for the approvals, is approved twice, and
# ends as a failure for that job alone. The release is out without the
# macOS archive, with the command that adds it.
new_case release-without-macos-archive
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "in_progress||1"
answer jobs-900.1 "true|Binary (aarch64-apple-darwin)"
answer state-900.2 "waiting||1"
printf 'true|Binary (aarch64-apple-darwin)\npassed|Release gate\n' >"$FAKE/jobs-900.2"
answer state-900.4 "completed|failure|1"
answer pending 1234
run_release "$tag"
check "a release the gate let out without the macOS binary succeeds, with the command to add it" \
    '[ $status = 0 ] && [ "$(calls "run rerun")" = 0 ] && [ "$(calls "X POST")" = 2 ] && grep -q "without the macOS archive" "$case_dir/out" && grep -q "gh workflow run release-macos-archive.yml -R joelee/joedocs-mcp --ref $tag" "$case_dir/out"'

# 34. The Release run: a Linux binary had no runner and the gate failed for
# it: nothing is published, so the jobs are re-run as for any job no runner
# picked up.
new_case release-gate-failed-for-no-runner
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "completed|failure|1"
printf 'true|Binary (aarch64-unknown-linux-musl)\nfalse|Release gate\n' >"$FAKE/jobs-900.1"
answer state-900.2 "completed|success|2"
answer jobs-900.2 ""
run_release "$tag"
check "a gate that failed only for a job with no runner is re-run" \
    '[ $status = 0 ] && [ "$(calls "run rerun 900")" = 1 ] && grep -q "the Release run succeeded" "$case_dir/out"'

# 35. The gate passed, but a job it does not let through had no runner
# before the approval: not taken for the macOS binary; re-run once the run
# has ended.
new_case release-other-job-no-runner
answer ci "100|completed|success|1|$ci_url"
answer state-900.1 "completed|failure|1"
printf 'true|Container image (build and smoke test)\npassed|Release gate\n' >"$FAKE/jobs-900.1"
answer state-900.2 "completed|success|2"
answer jobs-900.2 ""
run_release "$tag"
check "the gate lets through only the macOS jobs" \
    '[ $status = 0 ] && [ "$(calls "run rerun 900")" = 1 ] && ! grep -q "without the macOS archive" "$case_dir/out"'

# 36. A failed run left from an earlier push of the same tag name (the tag
# deleted and pushed again on a new commit), which GitHub lists while the new
# run is not there yet: the script watches the run for the tagged commit.
new_case release-stale-run-of-the-tag
answer ci "100|completed|success|1|$ci_url"
git -C "$repo_dir" rev-parse HEAD >"$FAKE/relrun-commit"
answer relrun-stale 800
answer state-800 "completed|failure|1"
answer relrun.1 ""
answer relrun.2 900
run_release "$tag"
check "a run left from an earlier push of the tag is not watched" \
    '[ $status = 0 ] && grep -q "watching https://github.com/joelee/joedocs-mcp/actions/runs/900" "$case_dir/out" && [ "$(calls "run view 800")" = 0 ] && grep -q "the Release run succeeded" "$case_dir/out"'

# 37. The question (JD-159): asked once, after the quick checks and before
# CI is first read, naming the commit and what the answer covers.
new_case question-first
answer ci "100|completed|success|1|$ci_url"
cat >"$FAKE/ci.1.hook" <<HOOK
#!/usr/bin/env bash
grep -q "Type $version to release it" "$case_dir/out" && touch "$FAKE/asked-before-ci"
true
HOOK
chmod +x "$FAKE/ci.1.hook"
run_release "$tag"
check "the version is asked for once, before CI is read" \
    '[ $status = 0 ] && [ "$(asked)" = 1 ] && [ -f "$FAKE/asked-before-ci" ] && grep -q "$(git -C "$repo_dir" rev-parse --short=7 HEAD) \"Release $version\"" "$case_dir/out" && grep -q "crates.io publish, which cannot be undone" "$case_dir/out" && tagged'

# 38. Any other answer, or none, stops it: no wait, no tag.
for answers in no "v$version" none; do
    new_case "question-refused-$answers"
    answer ci "100|completed|success|1|$ci_url"
    run_release "$tag"
    check "the answer \"$answers\" stops the release before CI is read" \
        '[ $status = 1 ] && grep -q "FAILED at the approval" "$case_dir/out" && grep -q "nothing was tagged or pushed" "$case_dir/out" && [ "$(calls "ci.yml")" = 0 ] && ! tagged && [ -z "$(git -C "$repo_dir" tag -l "$tag")" ]'
done
answers=""

# 39. A dry run says where it would ask, and asks nothing.
new_case question-dry-run
answer ci "100|completed|success|1|$ci_url"
answers=none
run_release "$tag" --dry-run
answers=""
check "a dry run asks nothing and says where the real run would" \
    '[ $status = 0 ] && [ "$(asked)" = 0 ] && grep -q "the real run asks here" "$case_dir/out" && [ "$(grep -n "the real run asks here" "$case_dir/out" | cut -d: -f1)" -lt "$(grep -n "CI succeeded" "$case_dir/out" | cut -d: -f1)" ]'

echo "release-test: $passed passed, $failed failed"
[ "$failed" = 0 ]
