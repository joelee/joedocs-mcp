#!/usr/bin/env bash
# Checks scripts/release.sh (`just release`) and scripts/sign-release.sh
# (`just sign-release`) against a fake `gh` (`just release-test`), and the
# commands that README.md, docs/deployment.md and docs/release-signing.md tell
# people to install a release and try a key with, taken from there as written.
#
# Each case copies the two scripts into a new git repository in a
# temporary directory, with a bare `origin` beside it, throwaway SSH and GnuPG
# signing keys, and fakes of `gh`, `curl`, `cargo` and `npm` first on PATH. The fake
# `gh` answers from the case's files and records every call. Nothing touches
# this repository, the network, your git configuration, your keyring or your
# signing key.
#
# Needs: bash, git, jq, ssh, ssh-keygen, shasum. Linux and macOS. The cases that
# sign a release need OpenSSH 10.6 or later, and are skipped, saying so, on an
# older one. An ssh that cannot say what it knows is a failure, not an older
# one; `--probe` stops after that question. The cases that confirm a new key by
# a signed tag need gpg, and are skipped, saying so, without it.
set -euo pipefail
cd "$(dirname "$0")/.."

# Whether this OpenSSH has the hybrid key type (10.6 or later). Only then are
# the cases that sign run, and a key that cannot be made fails the test.
key_types=$(ssh -Q key) || {
    echo "release-test: FAIL ssh cannot say which key types it knows (ssh -Q key)" >&2
    exit 1
}
hybrid=false
if grep -qx ssh-mldsa44-ed25519 <<<"$key_types"; then hybrid=true; fi
if [ "${1:-}" = --probe ]; then
    echo "release-test: hybrid keys: $hybrid"
    exit 0
fi

source_scripts=$PWD/scripts
work=$(mktemp -d "${TMPDIR:-/tmp}/joedocs-release-test.XXXXXX")
# A throwaway GnuPG keyring, in a short path (its agent's socket needs one).
gnupg=""
tidy() {
    if [ -n "$gnupg" ]; then
        gpgconf --homedir "$gnupg" --kill all 2>/dev/null || true
        rm -rf "$gnupg"
    fi
    rm -rf "$work"
}
trap tidy EXIT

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
skipped=0
skipped_why=""

# The repository whose releases are signed; a fork sets its own.
RELEASE_REPO=$(sed -n 's/^repo=//p' "$source_scripts/sign-release.sh")
export RELEASE_REPO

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
    "release view")
        if [ -d "$FAKE/release" ]; then ls "$FAKE/release"; exit 0; fi
        key=assets
        ;;
    # The files of a release, for scripts/sign-release.sh: $FAKE/release.
    "release download")
        shift 3
        dir=.
        patterns=()
        clobber=false
        while [ $# -gt 0 ]; do
            case "$1" in
                -D) dir=$2 ;;
                -p) patterns+=("$2") ;;
                --clobber)
                    clobber=true
                    shift
                    continue
                    ;;
            esac
            shift 2
        done
        # As the real gh: fine as long as one pattern has a file, and never
        # over a file that is there already.
        found=1
        for pattern in "${patterns[@]}"; do
            for file in "$FAKE/release"/$pattern; do
                [ -f "$file" ] || continue
                [ ! -e "$dir/$(basename "$file")" ] || { $clobber || exit 1; }
                cp "$file" "$dir/"
                found=0
            done
        done
        exit $found
        ;;
    "release upload")
        name=$(basename "$4")
        if [ -f "$FAKE/release/$name" ] && [[ $all != *--clobber* ]]; then
            echo "asset under the same name already exists: [$name]" >&2
            exit 1
        fi
        cp "$4" "$FAKE/release/$name"
        # A case can spoil what GitHub then holds.
        if [ -x "$FAKE/uploaded.hook" ]; then "$FAKE/uploaded.hook"; fi
        exit 0
        ;;
    # An archive's attestation: $FAKE/attested/<archive>.json has its
    # subjects and .from the commit, ref and workflow it was made for. As the
    # real gh does, it refuses one that a flag asks more of, and prints the
    # rest through its own --jq. attest-<archive>.exit refuses it anyway.
    "attestation verify")
        name=$(basename "$3")
        shift 3
        if [ -f "$FAKE/attest-$name.exit" ] || [ ! -f "$FAKE/attested/$name.json" ]; then
            echo "no attestation of $name" >&2
            exit 1
        fi
        read -r commit ref workflow <"$FAKE/attested/$name.from"
        jq=.
        while [ $# -gt 0 ]; do
            case "$1" in
                -R) [ "$2" = "$RELEASE_REPO" ] || exit 1 ;;
                --source-digest) [ "$2" = "$commit" ] || { echo "expected SourceRepositoryDigest $2, got $commit" >&2; exit 1; } ;;
                --source-ref) [ "$2" = "$ref" ] || { echo "expected SourceRepositoryRef $2, got $ref" >&2; exit 1; } ;;
                --signer-workflow) [ "$2" = "$RELEASE_REPO/.github/workflows/$workflow" ] || { echo "no attestation by $2" >&2; exit 1; } ;;
                --format) [ "$2" = json ] || exit 1 ;;
                --jq) jq=$2 ;;
                *) echo "fake gh: unexpected flag: $1" >&2; exit 3 ;;
            esac
            shift 2
        done
        jq -r '[{verificationResult: {statement: {subject: .}}}]' "$FAKE/attested/$name.json" | jq -r "$jq"
        exit 0
        ;;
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
# crates.io's index, and the file $FAKE/release-signers for docs/release-signers
# on main (`-o FILE` before its address): whole, or as $FAKE/download says, cut
# short or not at all. $FAKE/github.gpg are the maintainer's keys on GitHub.
cat >"$bin/curl" <<EOF
#!/usr/bin/env bash
case "\$*" in
    *"https://github.com/joelee.gpg") cat "\$FAKE/github.gpg" ;;
    *"-o "*"/main/docs/release-signers")
        while [ "\$1" != -o ]; do shift; done
        case "\$(cat "\$FAKE/download" 2>/dev/null)" in
            none) exit 22 ;;
            cut-short) sed '\$d' "\$FAKE/release-signers" >"\$2"; exit 18 ;;
            *) cp "\$FAKE/release-signers" "\$2" ;;
        esac
        ;;
    *) echo '{"name":"joedocs","vers":"$previous","deps":[],"yanked":false}' ;;
esac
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
# The real shasum, with its calls recorded.
cat >"$bin/shasum" <<EOF
#!/usr/bin/env bash
echo "shasum \$*" >>"\$FAKE/calls.log"
exec "$(command -v shasum)" "\$@"
EOF
chmod +x "$bin/gh" "$bin/curl" "$bin/cargo" "$bin/npm" "$bin/shasum"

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
    cp "$source_scripts/release.sh" "$source_scripts/sign-release.sh" "$repo_dir/scripts/"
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

# Runs the release script (or $script) in the case's repository, answering on stdin the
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
            bash "scripts/$script" "$@" <"$case_dir/in") >"$case_dir/out" 2>&1 &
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
script=release.sh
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

# 40. The closing list names the signing of the checksums, after the macOS
# archive when that is still to come.
new_case closing-list
answer ci "100|completed|success|1|$ci_url"
run_release "$tag"
check "the closing list names just sign-release" \
    '[ $status = 0 ] && grep -q "just sign-release $tag" "$case_dir/out"'

# 41. just sign-release: signing a release's SHA256SUMS.
script=sign-release.sh
if $hybrid; then
    for key in release-key other-key spaces-key any-name-key comment-key; do
        ssh-keygen -q -t mldsa44-ed25519 -N "" -C "$key" -f "$work/$key" || {
            echo "release-test: FAIL ssh-keygen cannot make a key of a type that ssh knows" >&2
            exit 1
        }
    done
    for key in no-options-key classic-key; do
        ssh-keygen -q -t ed25519 -N "" -C "$key" -f "$work/$key"
    done
else
    # Enough for the cases that stop before a key is used.
    echo "ssh-mldsa44-ed25519 AAAA release-test" >"$work/release-key.pub"
fi
linux=joedocs-$version-x86_64-unknown-linux-musl.tar.gz
arm=joedocs-$version-aarch64-unknown-linux-musl.tar.gz
mac=joedocs-$version-aarch64-apple-darwin.tar.gz

# Attests the release's archive $1, as release.yml does for the tag, but for
# what is given: the name $2 and the digest $3 in it, the ref $4, the workflow
# $5.
attest() {
    local sum
    sum=$(cd "$FAKE/release" && shasum -a 256 "$1" | cut -d' ' -f1)
    mkdir -p "$FAKE/attested"
    printf '[{"name": "%s", "digest": {"sha256": "%s"}}]\n' "${2:-$1}" "${3:-$sum}" >"$FAKE/attested/$1.json"
    echo "$(git -C "$repo_dir" rev-parse "$tag^{commit}") ${4:-refs/tags/$tag} ${5:-release.yml}" >"$FAKE/attested/$1.from"
}

# A new case: a released v9.9.9, its tag signed and pushed, its three
# archives, with their attestations, and SHA256SUMS on GitHub, and the release
# key in docs/release-signers.
new_sign_case() {
    new_case "sign-$1"
    mkdir -p "$repo_dir/docs" "$FAKE/release"
    echo "joedocs namespaces=\"joedocs-release\" $(cat "$work/release-key.pub")" >"$repo_dir/docs/release-signers"
    git -C "$repo_dir" tag -s "$tag" -m "JoeDocs $version"
    git -C "$repo_dir" push -q origin "$tag"
    for archive in "$linux" "$arm" "$mac"; do echo "the bytes of $archive" >"$FAKE/release/$archive"; done
    for archive in "$linux" "$arm" "$mac"; do attest "$archive"; done
    (cd "$FAKE/release" && shasum -a 256 joedocs-*.tar.gz >SHA256SUMS)
    cp -R "$FAKE/release" "$case_dir/before"
}
# What the release holds now is what the case starts from.
from_here() { rm -r "$case_dir/before" && cp -R "$FAKE/release" "$case_dir/before"; }
# Whether the release still holds what it did, byte for byte, and nothing
# was sent to it.
unchanged() { diff -r "$case_dir/before" "$FAKE/release" && ! grep -qs "release upload" "$FAKE/calls.log"; }
# Whether the release's signature is good for its SHA256SUMS, checked as the
# guide tells a user to.
signature_good() {
    ssh-keygen -Y verify -f "$repo_dir/docs/release-signers" -I joedocs -n joedocs-release \
        -s "$FAKE/release/SHA256SUMS.sig" <"$FAKE/release/SHA256SUMS" >/dev/null 2>&1
}
# Says that the case $1 was skipped, as this computer lacks $2.
skip() {
    skipped=$((skipped + 1))
    case "$skipped_why" in *"$2"*) ;; *) skipped_why="$skipped_why${skipped_why:+, }needs $2" ;; esac
    echo "release-test: skip $1 (needs $2)"
}
# Runs a case's check, or says that it was skipped on an older OpenSSH.
check_hybrid() { if $hybrid; then check "$@"; else skip "$1" "OpenSSH 10.6 or later"; fi; }

# This script, asked for the key types with an ssh that fails, is older, is
# not there at all, or is this computer's.
case_dir=$work/cases/probe
mkdir -p "$case_dir/tools"
for tool in bash dirname grep; do ln -s "$(command -v $tool)" "$case_dir/tools/$tool"; done
probe() {
    set +e
    PATH=$1 "$BASH" "$source_scripts/release-test.sh" --probe >"$case_dir/out" 2>&1
    status=$?
    set -e
}
probe "$case_dir/tools"
check "without ssh these tests fail" '[ $status = 1 ] && grep -q "FAIL ssh cannot say" "$case_dir/out"'
printf '#!%s\necho "ssh: broken" >&2\nexit 1\n' "$BASH" >"$case_dir/tools/ssh"
chmod +x "$case_dir/tools/ssh"
probe "$case_dir/tools"
check "with an ssh that fails they do too" '[ $status = 1 ] && grep -q "FAIL ssh cannot say" "$case_dir/out"'
printf '#!%s\necho ssh-ed25519\n' "$BASH" >"$case_dir/tools/ssh"
probe "$case_dir/tools"
check "with an older ssh they go on, and skip what it cannot do" '[ $status = 0 ] && grep -q "hybrid keys: false" "$case_dir/out"'
probe "$PATH"
check "with this one they know the answer too" '[ $status = 0 ] && grep -q "hybrid keys: $hybrid" "$case_dir/out"'

new_sign_case good
run_release "$tag" --key "$work/release-key"
check_hybrid "sign-release signs the checksums and uploads the signature" \
    '[ $status = 0 ] && signature_good && [ "$(calls "release upload")" = 1 ] && diff "$case_dir/before/SHA256SUMS" "$FAKE/release/SHA256SUMS"'
check "it shows who signed the tag" \
    'grep -q "Good \"git\" signature for release-test@example.invalid" "$case_dir/out"'
check_hybrid "every archive's attestation is checked, against the tag's commit" \
    '[ "$(calls "attestation verify .*--source-digest $(git -C "$repo_dir" rev-parse "$tag^{commit}")")" = 3 ]'
if $hybrid; then echo "changed" >>"$FAKE/release/SHA256SUMS"; fi
check_hybrid "the signature is refused for changed checksums" '! signature_good'

new_sign_case dry-run
run_release "$tag" --dry-run --key "$work/no-such-key"
check "a dry run makes every check of the release, and changes nothing" \
    '[ $status = 0 ] && unchanged && [ "$(calls "attestation verify")" = 3 ] && grep -q "would run: ssh-keygen -Y sign" "$case_dir/out" && grep -q "would run: gh release upload" "$case_dir/out"'

new_sign_case bad-checksum
echo "other bytes" >"$FAKE/release/$arm"
rm -r "$case_dir/before" && cp -R "$FAKE/release" "$case_dir/before"
run_release "$tag" --key "$work/release-key"
check "an archive that does not match its checksum stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the checksums" "$case_dir/out" && unchanged'

new_sign_case unlisted-archive
grep -v "$arm" "$case_dir/before/SHA256SUMS" >"$FAKE/release/SHA256SUMS"
rm -r "$case_dir/before" && cp -R "$FAKE/release" "$case_dir/before"
run_release "$tag" --key "$work/release-key"
check "an archive that SHA256SUMS does not list stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the checksums: SHA256SUMS does not list $arm" "$case_dir/out" && unchanged'

# A list that is not the release's own, though every line of it is right. No
# file is opened because the list names it.
other=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
for kind in comment repeated-line other-file elsewhere other-order no-last-newline; do
    new_sign_case "list-$kind"
    list=$FAKE/release/SHA256SUMS
    case $kind in
        comment) echo "# trust also $other" >>"$list" ;;
        repeated-line) tail -n 1 "$case_dir/before/SHA256SUMS" >>"$list" ;;
        other-file)
            echo "echo hello" >"$FAKE/release/install.sh"
            (cd "$FAKE/release" && shasum -a 256 install.sh) >>"$list"
            ;;
        elsewhere)
            echo "not of the release" >"$case_dir/elsewhere"
            shasum -a 256 "$case_dir/elsewhere" >>"$list"
            ;;
        other-order) sort -r "$case_dir/before/SHA256SUMS" >"$list" ;;
        no-last-newline) printf %s "$(cat "$case_dir/before/SHA256SUMS")" >"$list" ;;
    esac
    from_here
    run_release "$tag" --key "$work/release-key"
    check "a list with another thing in it is not signed: $kind" \
        '[ $status = 1 ] && grep -q "FAILED at the checksums" "$case_dir/out" && [ "$(calls "^shasum.* -c")" = 0 ] && unchanged'
    run_release "$tag" --dry-run
    check "and a dry run says so: $kind" \
        '[ $status = 1 ] && grep -q "FAILED at the checksums" "$case_dir/out" && [ "$(calls "^shasum.* -c")" = 0 ] && unchanged'
done

# An archive whose attestation is not for it: another archive's bytes under
# its name, another digest, both in two subjects, another tag or commit, or a
# workflow that does not make it.
for kind in name digest two-subjects ref workflow macos-workflow commit; do
    new_sign_case "attested-$kind"
    case $kind in
        name)
            cp "$FAKE/release/$linux" "$FAKE/release/$arm"
            (cd "$FAKE/release" && shasum -a 256 joedocs-*.tar.gz >SHA256SUMS)
            attest "$arm" "$linux"
            ;;
        digest) attest "$arm" "$arm" "$other" ;;
        two-subjects)
            attest "$arm" "$linux"
            jq --arg name "$arm" --arg other "$other" '. + [{name: $name, digest: {sha256: $other}}]' \
                "$FAKE/attested/$arm.json" >"$FAKE/attested/two" && mv "$FAKE/attested/two" "$FAKE/attested/$arm.json"
            ;;
        ref) attest "$arm" "" "" refs/tags/v9.9.8 ;;
        workflow) attest "$arm" "" "" "" ci.yml ;;
        macos-workflow) attest "$arm" "" "" "" release-macos-archive.yml ;;
        commit) sed "s/^[0-9a-f]*/${other:0:40}/" "$FAKE/attested/$arm.from" >"$FAKE/attested/from" && mv "$FAKE/attested/from" "$FAKE/attested/$arm.from" ;;
    esac
    from_here
    run_release "$tag" --key "$work/release-key"
    check "an archive attested otherwise stops it: $kind" \
        '[ $status = 1 ] && grep -q "FAILED at the attestation of $arm" "$case_dir/out" && unchanged'
done
new_sign_case macos-other-workflow
attest "$mac" "" "" "" ci.yml
run_release "$tag" --key "$work/release-key"
check "a macOS archive that another workflow made stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the attestation of $mac" "$case_dir/out" && unchanged'
new_sign_case macos-added-later
attest "$mac" "" "" "" release-macos-archive.yml
run_release "$tag" --key "$work/release-key"
check_hybrid "a macOS archive that was added later is signed" '[ $status = 0 ] && signature_good'
run_release "$tag" --dry-run
check "and a dry run accepts it" '[ $status = 0 ]'

new_sign_case bad-attestation
answer "attest-$linux.exit" 1
run_release "$tag" --key "$work/release-key"
check "a failed attestation stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the attestation of $linux" "$case_dir/out" && unchanged'

new_sign_case no-macos-archive
rm "$FAKE/release/$mac" "$case_dir/before/$mac"
run_release "$tag" --key "$work/release-key"
check "a missing macOS archive stops it, and says to sign once it is there" \
    '[ $status = 1 ] && grep -q "FAILED at the release.*$mac.*sign once it is there" "$case_dir/out" && unchanged'

new_sign_case unsigned-tag
git -C "$repo_dir" tag -f -a "$tag" -m "JoeDocs $version" >/dev/null
git -C "$repo_dir" push -q -f origin "$tag"
run_release "$tag" --key "$work/release-key"
check "a tag without a good signature stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the tag" "$case_dir/out" && unchanged'

# An earlier release's tag, signed for itself, under this one's name.
new_sign_case renamed-tag
git -C "$repo_dir" tag -s v9.9.8 -m "JoeDocs 9.9.8"
git -C "$repo_dir" update-ref "refs/tags/$tag" "$(git -C "$repo_dir" rev-parse v9.9.8)"
git -C "$repo_dir" push -q -f origin "$tag"
run_release "$tag" --key "$work/release-key"
check "a signed tag of another name stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the tag.*v9.9.8" "$case_dir/out" && unchanged'

new_sign_case moved-tag
git -C "$repo_dir" commit -q --allow-empty -m later
git -C "$repo_dir" tag -f -s "$tag" -m "JoeDocs $version" >/dev/null
run_release "$tag" --key "$work/release-key"
check "a tag that is not the one on origin stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the tag" "$case_dir/out" && unchanged'

new_sign_case signed-already
echo "an earlier signature" >"$FAKE/release/SHA256SUMS.sig"
cp "$FAKE/release/SHA256SUMS.sig" "$case_dir/before/"
run_release "$tag" --key "$work/release-key"
check "a signature that is there already is kept" \
    '[ $status = 1 ] && grep -q "FAILED at the release.*--replace" "$case_dir/out" && unchanged'
run_release "$tag" --replace --key "$work/release-key"
check_hybrid "--replace replaces a signature that is there" '[ $status = 0 ] && signature_good'

new_sign_case other-key
run_release "$tag" --key "$work/other-key"
check_hybrid "a key that is not in docs/release-signers stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the key.*docs/release-signers" "$case_dir/out" && unchanged'

new_sign_case other-key-type
echo "joedocs namespaces=\"joedocs-release\" $(cat "$work/signing-key.pub")" >>"$repo_dir/docs/release-signers"
run_release "$tag" --key "$work/signing-key"
check "a key of another type stops it, even one in docs/release-signers" \
    '[ $status = 1 ] && grep -q "FAILED at the key.*ssh-ed25519" "$case_dir/out" && unchanged'

new_sign_case no-key
run_release "$tag" --key "$work/no-such-key"
check "a key that is not there stops it" \
    '[ $status = 1 ] && grep -q "FAILED at the key" "$case_dir/out" && unchanged'

new_sign_case changed-after-upload
printf '#!/usr/bin/env bash\necho changed >>"$FAKE/release/SHA256SUMS"\n' >"$FAKE/uploaded.hook"
chmod +x "$FAKE/uploaded.hook"
run_release "$tag" --key "$work/release-key"
check_hybrid "what GitHub holds after the upload is checked again" \
    '[ $status = 1 ] && grep -q "FAILED at the check after the upload" "$case_dir/out"'

# The key list $1 and the README $2, by default the repository's own. Each key
# is of the hybrid type, for this use only, and has its fingerprint in the
# list's comments. A key with "# Lost on YYYY-MM-DD: <its fingerprint>" above it
# is lost: earlier signatures are checked with it. Any other is current, and
# the README names it on a line of its own, which the guide looks for. At least
# one is current.
keys_documented() {
    local signers=${1:-$source_scripts/../docs/release-signers} readme=${2:-$source_scripts/../README.md}
    local line fingerprint lost="" current=0
    # A last line without a line break is a line too.
    while read -r line || [ -n "$line" ]; do
        case "$line" in
            "# Lost"*)
                # One mark for one key, with the day.
                [ -z "$lost" ] && [[ "$line" =~ ^"# Lost on "[0-9]{4}-[0-9]{2}-[0-9]{2}": "(SHA256:[A-Za-z0-9+/]{43})$ ]] || return 1
                lost=${BASH_REMATCH[1]}
                continue
                ;;
            "#"* | "") continue ;;
        esac
        [[ "$line" == 'joedocs namespaces="joedocs-release" ssh-mldsa44-ed25519 '* ]] || return 1
        echo "${line#* * }" >"$work/documented.pub"
        fingerprint=$(ssh-keygen -lf "$work/documented.pub" | cut -d' ' -f2) || return 1
        grep '^#' "$signers" | grep -qF "$fingerprint" || return 1
        if [ -n "$lost" ]; then
            [ "$lost" = "$fingerprint" ] || return 1
            ! grep -qxF "$fingerprint" "$readme" || return 1
            lost=""
        else
            grep -qxF "$fingerprint" "$readme" || return 1
            current=1
        fi
    done <"$signers"
    # A mark needs a key below it.
    [ -z "$lost" ] && [ "$current" = 1 ]
}
check_hybrid "the keys in docs/release-signers are hybrid, and the README names the current ones" keys_documented

# 42. The documented commands. Each block is run as it is written, in a home
# folder of its own, against a release of the version it names.
docs_root=$source_scripts/..

# Writes to $case_dir/$3.sh the one Bash block of the document $1 that has a
# line with $2 (a fixed string), without the indentation of the list it is in.
block() {
    awk -v wanted="$2" '
        !inside && /^ *```bash$/ { inside = 1; indent = index($0, "`") - 1; text = ""; hit = 0; next }
        inside && /^ *```$/ { if (hit) { found++; printf "%s", text } inside = 0; next }
        inside { text = text substr($0, indent + 1) "\n"; if (index($0, wanted)) hit = 1 }
        END { exit found != 1 }
    ' "$docs_root/$1" >"$case_dir/$3.sh" || {
        echo "release-test: FAIL $1 does not have one Bash block with: $2" >&2
        exit 1
    }
}
# Runs the block $1 as a person does, in the folder $case_dir/here, with $shell
# and, when the case has one, its git configuration.
run_block() {
    local config=/dev/null
    if [ -f "$case_dir/gitconfig" ]; then config=$case_dir/gitconfig; fi
    set +e
    (cd "$case_dir/here" && HOME=$case_dir/home PATH=$bin:$PATH TMPDIR=$case_dir/tmp \
        GNUPGHOME=$case_dir/their-gnupg GIT_CONFIG_GLOBAL=$config \
        "$shell" "$case_dir/$1.sh") >"$case_dir/out" 2>&1
    status=$?
    set -e
}
# The archive $1 in the folder $2, whose joedocs is the text $3.
archive() {
    mkdir -p "$case_dir/stage"
    echo "$3" >"$case_dir/stage/joedocs"
    tar -czf "$2/$1" -C "$case_dir/stage" joedocs
}
# The throwaway key $1: its type and text, and its fingerprint.
public() { cut -d' ' -f1,2 "$work/$1.pub"; }
fingerprint() { ssh-keygen -lf "$work/$1.pub" | cut -d' ' -f2; }
# Every way another signer can stand in a key list, by the name of its key.
others="no-options-key spaces-key any-name-key other-key classic-key comment-key"
# The key list on GitHub: the keys $@ as docs/release-signers writes them,
# among the $others and an entry that is no key.
list_signers() {
    local key
    {
        echo "# The list. ssh-mldsa44-ed25519 is the type."
        echo "joedocs $(public no-options-key)"
        echo "joedocs  namespaces=\"joedocs-release\"  $(public spaces-key)"
        for key in "$@"; do echo "joedocs namespaces=\"joedocs-release\" $(public "$key") $key"; done
        echo "* namespaces=\"joedocs-release\" $(public any-name-key)"
        echo "joedocs namespaces=\"joedocs-release\" $(public other-key) other-key"
        echo "joedocs namespaces=\"joedocs-release\" $(public classic-key)"
        echo "# joedocs $(public comment-key)"
        echo "joedocs namespaces=\"joedocs-release\" ssh-mldsa44-ed25519 AAAAbroken"
    } >"$FAKE/release-signers"
}
# Runs the guide's block that gets the key, with $1 as the fingerprint that
# the person took from crates.io.
keep_key() {
    block docs/release-signing.md "/main/docs/release-signers" once
    sed "s|^F='SHA256:\.\.\.'\$|F='$1'|" "$case_dir/once.sh" >"$case_dir/given.sh"
    run_block given
    kept=$case_dir/home/.config/joedocs/release-signers
}
# Whether the kept file is just the keys $@, each for JoeDocs' releases alone.
keeps_only() {
    local key
    for key in "$@"; do echo "joedocs namespaces=\"joedocs-release\" $(public "$key")"; done | diff - "$kept"
}
# Whether a list that the key $1 signed is good by the kept file.
trusts() {
    echo "a list" >"$case_dir/try" && rm -f "$case_dir/try.sig"
    ssh-keygen -q -Y sign -f "$work/$1" -n joedocs-release "$case_dir/try" 2>/dev/null
    ssh-keygen -Y verify -f "$kept" -I joedocs -n joedocs-release -s "$case_dir/try.sig" <"$case_dir/try" >/dev/null 2>&1
}
trusts_none_of() { local key; for key in "$@"; do ! trusts "$key" || return 1; done; }
# A new case of the guide's first block.
new_key_case() {
    case_dir=$work/cases/key-$shell-$1
    repo_dir=$docs_root
    FAKE=$case_dir/fake
    mkdir -p "$FAKE" "$case_dir/home" "$case_dir/here" "$case_dir/tmp"
}
# A new case: the release that the install block of the document $2 names, with
# its archive, attested, its SHA256SUMS and, for the guide, its signature, and
# the key in the home folder as the guide's first block leaves it.
new_install_case() {
    local doc_version target
    case_dir=$work/cases/install-$shell-$1
    repo_dir=$docs_root
    FAKE=$case_dir/fake
    mkdir -p "$FAKE/release" "$FAKE/attested" "$case_dir/home" "$case_dir/here" "$case_dir/tmp"
    block "$2" "install -m 0755 joedocs" install
    doc_version=$(grep -oE '^V=[0-9.]+' "$case_dir/install.sh" | cut -d= -f2)
    target=$(grep -oE 'T=[a-z0-9_-]+' "$case_dir/install.sh" | cut -d= -f2)
    install_tag=v$doc_version
    new=joedocs-$doc_version-$target.tar.gz
    old=joedocs-0.0.1-$target.tar.gz
    archive "$new" "$FAKE/release" "the new joedocs"
    attest_install "$new" "refs/tags/$install_tag"
    list_release
    guide=false
    if [ "$2" = docs/release-signing.md ]; then
        guide=true
        list_signers release-key
        keep_key "$(fingerprint release-key)"
        sign_list release-key
    fi
}
attest_install() {
    printf '[{"name": "%s", "digest": {"sha256": "%s"}}]\n' "$1" "$(shasum -a 256 <"$FAKE/release/$1" | cut -d' ' -f1)" >"$FAKE/attested/$1.json"
    echo "$other $2 release.yml" >"$FAKE/attested/$1.from"
}
list_release() { (cd "$FAKE/release" && shasum -a 256 joedocs-*.tar.gz >SHA256SUMS); }
# Signs the release's list with the throwaway key $1, for the guide only.
sign_list() {
    if $guide; then
        rm -f "$FAKE/release/SHA256SUMS.sig"
        ssh-keygen -q -Y sign -f "$work/$1" -n joedocs-release "$FAKE/release/SHA256SUMS" 2>/dev/null
    fi
}
installed() { [ -e "$case_dir/home/.local/bin/joedocs" ]; }
# An older, genuine archive in the folder the person is in, as a download of
# before left it, and in the release.
older_archive() {
    archive "$old" "$FAKE/release" "the old joedocs"
    attest_install "$old" refs/tags/v0.0.1
    cp "$FAKE/release/$old" "$case_dir/here/"
}

# The blocks are run in bash and, where it is installed, in zsh, the shell of a
# Mac.
shells=(bash)
if command -v zsh >/dev/null; then shells+=(zsh); fi
for shell in "${shells[@]}"; do
    for doc in README.md docs/deployment.md docs/release-signing.md; do
        name=${doc//\//-}
        checked=check
        kinds="old-list unlisted changed-bytes not-attested older-release-renamed"
        if [ "$doc" = docs/release-signing.md ]; then
            checked=check_hybrid
            kinds="$kinds no-signature changed-list $others"
            $hybrid || { kinds=""; $checked "the commands in $doc"; continue; }
        fi
        new_install_case "$name-clean" "$doc"
        older_archive
        run_block install
        $checked "$doc installs the release ($shell)" \
            '[ $status = 0 ] && [ "$(cat "$case_dir/home/.local/bin/joedocs")" = "the new joedocs" ]'
        for kind in $kinds; do
            new_install_case "$name-$kind" "$doc"
            case $kind in
                # Other bytes under the new name, and the genuine list, signed, of
                # an older release, whose archive is there too.
                old-list)
                    older_archive
                    (cd "$FAKE/release" && shasum -a 256 "$old" >SHA256SUMS)
                    archive "$new" "$FAKE/release" "exchanged"
                    attest_install "$new" "refs/tags/$install_tag"
                    sign_list release-key
                    ;;
                unlisted)
                    archive "joedocs-0.0.2-x.tar.gz" "$FAKE/release" "another"
                    grep -v "$new" "$FAKE/release/SHA256SUMS" >"$case_dir/list" || true
                    (cd "$FAKE/release" && shasum -a 256 joedocs-0.0.2-x.tar.gz) >>"$case_dir/list"
                    mv "$case_dir/list" "$FAKE/release/SHA256SUMS"
                    sign_list release-key
                    ;;
                changed-bytes) archive "$new" "$FAKE/release" "exchanged" ;;
                not-attested) echo 1 >"$FAKE/attest-$new.exit" ;;
                # An older release's archive under the new name, with its genuine
                # attestation.
                older-release-renamed) attest_install "$new" refs/tags/v0.0.1 ;;
                no-signature) rm "$FAKE/release/SHA256SUMS.sig" ;;
                *-key) sign_list "$kind" ;;
                changed-list)
                    archive "$new" "$FAKE/release" "exchanged"
                    attest_install "$new" "refs/tags/$install_tag"
                    list_release
                    ;;
            esac
            run_block install
            $checked "$doc installs nothing: $kind ($shell)" '[ $status != 0 ] && ! installed'
        done
done
done

# The guide's block that gets the key: it keeps the key whose fingerprint the
# person gave, and nothing else of the list. $before is what they kept before.
keys_kept() {
    local before=$1 kind
    for shell in "${shells[@]}"; do
        new_key_case "$before-right"
        list_signers release-key
        if [ "$before" = again ]; then keep_key "$(fingerprint release-key)"; fi
        keep_key "$(fingerprint release-key)"
        check "the guide keeps the confirmed key alone, $before ($shell)" \
            '[ $status = 0 ] && grep -qF "Kept $(fingerprint release-key)" "$case_dir/out" && keeps_only release-key && trusts release-key && trusts_none_of $others'
        for kind in wrong empty short prefix-only placeholder no-download cut-short; do
            new_key_case "$before-$kind"
            list_signers other-key
            if [ "$before" = again ]; then
                keep_key "$(fingerprint other-key)"
                cp "$kept" "$case_dir/kept-before"
            fi
            list_signers release-key
            given=$(fingerprint release-key)
            case $kind in
                wrong) given=$(fingerprint release-key | tr A-Za-z N-ZA-Mn-za-m) ;;
                empty) given="" ;;
                short) given=${given:0:20} ;;
                prefix-only) given=SHA256: ;;
                placeholder) given=SHA256:... ;;
                no-download) echo none >"$FAKE/download" ;;
                cut-short) echo cut-short >"$FAKE/download" ;;
            esac
            keep_key "$given"
            check "the guide keeps nothing new, $before: $kind ($shell)" \
                '[ $status != 0 ] && grep -q "Nothing was kept" "$case_dir/out" && if [ $before = again ]; then cmp "$kept" "$case_dir/kept-before"; else [ ! -e "$kept" ]; fi'
        done
    done
}
keys_changed() {
    for shell in "${shells[@]}"; do
        new_key_case planned
        list_signers release-key
        keep_key "$(fingerprint release-key)"
        list_signers release-key spaces-key
        keep_key "$(fingerprint spaces-key)"
        check "after a planned change, the confirmed new key is kept beside the old ($shell)" \
            '[ $status = 0 ] && keeps_only release-key spaces-key && trusts release-key && trusts spaces-key && trusts_none_of no-options-key any-name-key other-key classic-key comment-key'
        # The thief's key may be in the list again.
        new_key_case stolen
        list_signers release-key
        keep_key "$(fingerprint release-key)"
        rm "$kept"
        list_signers spaces-key release-key
        keep_key "$(fingerprint spaces-key)"
        check "after a theft, the old key is trusted no more ($shell)" \
            '[ $status = 0 ] && keeps_only spaces-key && trusts spaces-key && ! trusts release-key'
    done
}
# A new case of the maintainer's two files, as copies: the README and the
# repository's key list, with the throwaway release-key as the one key there is.
documented_case() {
    new_key_case "documented-$1"
    readme=$case_dir/README.md
    kept=$FAKE/release-signers
    : >"$case_dir/out"
    awk -v key="$(fingerprint release-key)" \
        '/^SHA256:/ { if (!found++) print key; next } { print } END { exit !found }' "$docs_root/README.md" >"$readme"
    grep '^#' "$docs_root/docs/release-signers" | grep -v SHA256: >"$kept"
    current_key release-key
}
# Adds the key $1 to the list as the guide says: its fingerprint in a comment,
# after the mark $2 when it has one, and its line.
current_key() {
    {
        echo "# ${2:-The key: }$(fingerprint "$1")"
        echo "joedocs namespaces=\"joedocs-release\" $(public "$1") $1"
    } >>"$kept"
}
# Puts the fingerprint of the key $2 in place of the key $1's in the README.
readme_names() {
    sed "s|^$(fingerprint "$1")\$|$(fingerprint "$2")|" "$readme" >"$readme.new" && mv "$readme.new" "$readme"
}
# The mark of a lost key as the guide shows it, without the fingerprint.
guide_mark() { sed -n 's/^ *# \(Lost on 2027-01-15: \)SHA256:.*/\1/p' "$docs_root/docs/release-signing.md"; }
# The two files after the loss of release-key, as the guide tells the
# maintainer to write them: spaces-key is the new one.
lost_case() {
    documented_case "$1"
    grep -v -e "$(fingerprint release-key)" -e ' release-key$' "$kept" >"$kept.new"
    mv "$kept.new" "$kept"
    current_key release-key "$(guide_mark)"
    current_key spaces-key
    readme_names release-key spaces-key
    echo "The key before, $(fingerprint release-key), is lost." >>"$readme"
}
# The maintainer's files after a planned change, a loss and a theft, checked as
# the repository's own are.
keys_recorded() {
    local new old kind
    new=$(fingerprint spaces-key)
    old=$(fingerprint release-key)
    documented_case one-key
    check "one current key, documented" 'keys_documented "$kept" "$readme"'
    documented_case planned
    current_key spaces-key
    check "a second current key that the README does not name is refused" '! keys_documented "$kept" "$readme"'
    echo "$new" >>"$readme"
    check "two current keys, both in the README" 'keys_documented "$kept" "$readme"'
    # The last line of a file edited by hand may have no line break.
    documented_case last-line
    truncate -s -1 "$kept"
    check "a last line without a line break is read" 'keys_documented "$kept" "$readme"'
    echo >>"$kept"
    current_key spaces-key
    truncate -s -1 "$kept"
    check "an undocumented key in a last line without a line break is refused" \
        '[ -n "$(tail -c 1 "$kept")" ] && ! keys_documented "$kept" "$readme"'

    lost_case lost
    check "after a loss, the files the guide asks for pass" 'keys_documented "$kept" "$readme"'
    check "after a loss, an earlier release still verifies with the old key, and a new one with the new" \
        'trusts release-key && trusts spaces-key && trusts_none_of other-key'
    for kind in no-current-line lost-line-left no-comment every-key-lost mark-of-another-key mark-without-key mark-without-day; do
        lost_case "lost-$kind"
        case $kind in
            no-current-line) grep -vxF "$new" "$readme" >"$readme.new" && mv "$readme.new" "$readme" ;;
            lost-line-left) echo "$old" >>"$readme" ;;
            no-comment) sed "s|^# The key: $new\$|# The new key:|" "$kept" >"$kept.new" && mv "$kept.new" "$kept" ;;
            every-key-lost)
                sed "s|^# The key: $new\$|# Lost on 2027-02-20: $new|" "$kept" >"$kept.new" && mv "$kept.new" "$kept"
                grep -vxF "$new" "$readme" >"$readme.new" && mv "$readme.new" "$readme"
                ;;
            mark-of-another-key)
                sed "s|^\(# Lost on 2027-01-15: \).*|\1$(fingerprint other-key)|" "$kept" >"$kept.new" && mv "$kept.new" "$kept"
                echo "# $old" >>"$kept"
                ;;
            mark-without-key) echo "# Lost on 2027-02-20: $(fingerprint other-key)" >>"$kept" ;;
            mark-without-day) sed "s|^# Lost on 2027-01-15: |# Lost: |" "$kept" >"$kept.new" && mv "$kept.new" "$kept" ;;
        esac
        check "after a loss, refused: $kind" '! keys_documented "$kept" "$readme"'
    done

    # The old key goes out of the file, and the new one takes its place.
    documented_case stolen
    grep -v -e "$old" -e ' release-key$' "$kept" >"$kept.new"
    mv "$kept.new" "$kept"
    current_key spaces-key
    readme_names release-key spaces-key
    check "after a theft, the files the guide asks for pass, without the old key" \
        'keys_documented "$kept" "$readme" && ! grep -qF "$(public release-key)" "$kept" && ! grep -qF "$old" "$readme"'
    check "after a theft, the old key's signature is refused" 'trusts spaces-key && ! trusts release-key'
}
# What a user does after a loss: the guide's first block, with the maintainer's
# list and the new fingerprint.
lost_key_fetched() {
    for shell in "${shells[@]}"; do
        lost_case "fetched-$shell"
        keep_key "$(fingerprint spaces-key)"
        check "after a loss, the guide keeps the confirmed new key ($shell)" \
            '[ $status = 0 ] && keeps_only spaces-key'
    done
}
if $hybrid; then
    keys_kept first
    keys_kept again
    keys_changed
    keys_recorded
    lost_key_fetched
else
    skip "the guide's block that gets the key" "OpenSSH 10.6 or later"
fi

# The git key of the maintainer, the same one in the README and the guide.
git_key() { grep -oE '\b[0-9A-F]{40}\b' "$docs_root/$1" | sort -u; }
check "the README and the guide name one git key, the same" \
    '[ "$(git_key README.md | wc -l)" -eq 1 ] && [ "$(git_key README.md)" = "$(git_key docs/release-signing.md)" ]'

# The guide's block that confirms a new release key: the git key signed the
# version tag, and the README in that tag names the new key.
ours_gpg() { gpg --homedir "$gnupg" --batch -q "$@"; }
# Makes a git key with the user ID $1, and prints its fingerprint.
new_git_key() {
    ours_gpg --passphrase "" --quick-gen-key "$1" ed25519 sign never 2>/dev/null
    ours_gpg --with-colons --list-secret-keys | awk -F: '$1 == "fpr" { last = $10 } END { print last }'
}
# A new case: a repository in place of GitHub's, whose README names the key $2.
new_confirm_case() {
    case_dir=$work/cases/confirm-$shell-$1
    repo_dir=$case_dir/repo
    FAKE=$case_dir/fake
    mkdir -p "$FAKE" "$case_dir/home" "$case_dir/here" "$case_dir/tmp" "$repo_dir"
    mkdir -m 700 "$case_dir/their-gnupg"
    cp "$work/github.gpg" "$FAKE/github.gpg"
    git -C "$repo_dir" init -q -b main
    printf '# JoeDocs\n\nThe key before was SHA256:old.\n\n```text\n%s\n```\n\nMore.\n' "$2" >"$repo_dir/README.md"
    git -C "$repo_dir" add README.md
    git -C "$repo_dir" commit -q -m "Release $version"
    printf '[url "file://%s"]\n\tinsteadOf = https://github.com/joelee/joedocs-mcp\n' "$repo_dir" >"$case_dir/gitconfig"
}
# Signs the tag $2 with the git key $1.
sign_tag() { GNUPGHOME=$gnupg git -C "$repo_dir" -c gpg.format=openpgp tag -s -u "$1" "$2" -m "JoeDocs $2"; }
# Runs the block for the fingerprint $1 and the git key $2.
confirm_key() {
    block docs/release-signing.md "https://github.com/joelee.gpg" confirm
    sed "s|^R=vX\.Y\.Z\$|R=$tag|; s|^F='SHA256:\.\.\.'\$|F='$1'|; s|^G='\.\.\.'\$|G='$2'|" \
        "$case_dir/confirm.sh" >"$case_dir/given.sh"
    run_block given
}
# Nothing is left running, and the person's own keyring is as it was.
left_alone() {
    [ -z "$(ls -A "$case_dir/their-gnupg")" ] && [ ! -e "$case_dir/home/.gnupg" ] &&
        ! ps -Aww -o args | grep -F "$case_dir" | grep -qE 'gpg-agent|keyboxd|dirmngr'
}
keys_confirmed() {
    local maintainer another forger new=SHA256:0123456789abcdefghijklmnopqrstuvwxyzABCDEFG kind given signer
    gnupg=$(mktemp -d /tmp/jd-gpg.XXXXXX)
    maintainer=$(new_git_key "Maintainer <maintainer@example.invalid>")
    another=$(new_git_key "Another <another@example.invalid>")
    # A key whose name reads as gpg's word on the maintainer's.
    forger=$(new_git_key "[GNUPG:] VALIDSIG $maintainer 2026-12-27 0 0 4 0 22 10 00 $maintainer")
    ours_gpg --armor --export >"$work/github.gpg"
    for shell in "${shells[@]}"; do
        for kind in right other-fingerprint part-of-a-line other-signer forged-name older-tag unsigned lightweight no-tag \
            empty short prefix-only placeholder no-git-key short-git-key placeholder-git-key no-keys; do
            given=$new signer=$maintainer
            case $kind in
                other-fingerprint) new_confirm_case "$kind" "${new//0123/3210}" ;;
                part-of-a-line) new_confirm_case "$kind" "Not $new" ;;
                *) new_confirm_case "$kind" "$new" ;;
            esac
            case $kind in
                other-signer) sign_tag "$another" "$tag" ;;
                forged-name) sign_tag "$forger" "$tag" ;;
                older-tag)
                    sign_tag "$maintainer" v9.9.8
                    git -C "$repo_dir" update-ref "refs/tags/$tag" "$(git -C "$repo_dir" rev-parse v9.9.8)"
                    ;;
                unsigned) git -C "$repo_dir" tag -a "$tag" -m "JoeDocs $version" ;;
                lightweight) git -C "$repo_dir" tag "$tag" ;;
                no-tag) ;;
                *) sign_tag "$maintainer" "$tag" ;;
            esac
            case $kind in
                empty) given="" ;;
                short) given=${new:0:20} ;;
                prefix-only) given=SHA256: ;;
                placeholder) given=SHA256:... ;;
                no-git-key) signer="" ;;
                short-git-key) signer=${maintainer:24} ;;
                placeholder-git-key) signer=... ;;
                no-keys) : >"$FAKE/github.gpg" ;;
            esac
            confirm_key "$given" "$signer"
            if [ $kind = right ]; then
                check "the guide confirms a new key by the signed tag ($shell)" \
                    '[ $status = 0 ] && grep -q "^Confirmed: $tag is signed by $maintainer and names $new" "$case_dir/out" && left_alone'
            else
                check "the guide does not confirm a new key: $kind ($shell)" \
                    '[ $status != 0 ] && grep -q "^Not confirmed" "$case_dir/out" && ! grep -q "^Confirmed" "$case_dir/out" && left_alone'
            fi
        done
    done
}
# After a loss, the guide's block confirms the new key alone: the README in the
# signed tag is the copy that the maintainer wrote.
lost_key_confirmed() {
    local maintainer after key
    # In the keyring that keys_confirmed made.
    maintainer=$(new_git_key "Maintainer <maintainer@example.invalid>")
    ours_gpg --armor --export >"$work/github.gpg"
    for shell in "${shells[@]}"; do
        lost_case "confirmed-$shell"
        after=$readme
        for key in spaces-key release-key; do
            new_confirm_case "lost-$key" none
            cp "$after" "$repo_dir/README.md"
            git -C "$repo_dir" commit -q -a -m "Release $version, with the new key"
            sign_tag "$maintainer" "$tag"
            confirm_key "$(fingerprint "$key")" "$maintainer"
            if [ $key = spaces-key ]; then
                check "after a loss, the guide confirms the new key ($shell)" \
                    '[ $status = 0 ] && grep -q "^Confirmed: $tag is signed by $maintainer and names $(fingerprint spaces-key)" "$case_dir/out" && left_alone'
            else
                check "after a loss, the guide does not confirm the lost key ($shell)" \
                    '[ $status != 0 ] && grep -q "^Not confirmed" "$case_dir/out" && left_alone'
            fi
        done
    done
}
if command -v gpg >/dev/null; then
    keys_confirmed
    if $hybrid; then lost_key_confirmed; fi
else
    skip "the guide's block that confirms a new key" gpg
fi
shell=bash

# The guide's trial of a new key: good for the key in docs/release-signers
# alone, and it stops at the first failure.
for kind in right-key other-key no-key; do
    case_dir=$work/cases/trial-$kind
    mkdir -p "$case_dir/home/.ssh" "$case_dir/here/docs" "$case_dir/tmp"
    echo "joedocs namespaces=\"joedocs-release\" $(cat "$work/release-key.pub")" >"$case_dir/here/docs/release-signers"
    if $hybrid; then
        case $kind in
            right-key) cp "$work/release-key" "$case_dir/home/.ssh/joedocs-release" ;;
            other-key) cp "$work/other-key" "$case_dir/home/.ssh/joedocs-release" ;;
        esac
    fi
    block docs/release-signing.md "a try" trial
    run_block trial
    if [ $kind = right-key ]; then
        check_hybrid "the guide's trial of a key passes for the right one, and leaves nothing behind" \
            '[ $status = 0 ] && grep -q "Good \"joedocs-release\" signature" "$case_dir/out" && [ -z "$(ls "$case_dir/tmp")" ]'
    else
        check_hybrid "the guide's trial of a key fails: $kind" \
            '[ $status != 0 ] && ! grep -q "Good" "$case_dir/out"'
    fi
done

new_sign_case arguments
for args in "" "9.9.9" "v9.9.9-dev" "$tag --force" "$tag --key"; do
    # shellcheck disable=SC2086 # split into arguments
    run_release $args
    check "sign-release refuses the arguments \"$args\"" '[ $status = 2 ] && unchanged && [ ! -f "$FAKE/calls.log" ]'
done
script=release.sh

echo "release-test: $passed passed, $failed failed$([ "$skipped" = 0 ] || echo ", $skipped skipped ($skipped_why)")"
[ "$failed" = 0 ]
