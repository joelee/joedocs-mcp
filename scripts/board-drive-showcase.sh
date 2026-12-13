#!/usr/bin/env bash
# The Board showcase (`just board-drive-showcase`): a store of its own in
# .local/showcase (git-ignored) with three projects and four agents, for
# recording the README media.
#
#   reset    wipe .local/showcase and create it again: user dev, carried
#            over with its password and authenticator once it has set one
#            up (else a new dev and its one-time password), projects
#            project-a, project-b and project-c, the API keys
#            laptop-claude, laptop-opencode, mac-claude and mac-codex, and
#            background documents in project-b and project-c, written over
#            MCP, and user demo, which the play signs in as (its one-time
#            password is never printed); refused while a serve or another
#            reset of the store runs (they hold its lock,
#            .local/showcase.lock), except that on a terminal it offers to
#            stop this store's own showcase server first
#   serve   serve it with scripts/scratch-server.sh on HTTPS port 8444
#            (--https-port N changes it; --no-tailscale passes through),
#            with the status workflow on, so every status change the play
#            makes is checked and gives its reason
#   (none)   play the feature flow on the served store, in a browser window
#            it opens (Chrome; --browser firefox for Firefox) signed in as
#            demo, on the Board with a 1920 x 1080 page: after a key (start
#            your recorder first), an idea becomes a plan, which goes In
#            Progress, is built from STEP-01 to STEP-05, waits in Review,
#            gets amendment 01 (built as fixing (01)) and is signed off,
#            while another agent's plan is drafted and rejected, each beat
#            written over MCP by the key named for it, with a caption next
#            to its card at each cue; then the last caption holds 4 s, and
#            a key closes the browser. DRIVE_PAUSE_MS sets the pause
#            between beats (default 2500; 0 waits for a keystroke, which
#            needs a terminal). Once per reset.
#
# --port N picks the port (default 8770, beside just scratch-server's 8760).
# Tokens and demo's passwords stay in this shell and the example: never
# printed, never written down. Every
# joedocs command uses the showcase config and none of your JOEDOCS_*
# variables. Bash on Linux and macOS: no GNU-only options, no jq or python.
set -euo pipefail

usage() {
    echo "usage: just board-drive-showcase [reset | serve] [--port N] [serve: --https-port N] [serve: --no-tailscale] [play: --browser chrome|firefox]" >&2
    exit 64
}

fail() {
    echo "board-drive-showcase: $*" >&2
    exit 1
}

command=play
case "${1:-}" in
    reset | serve) command="$1"; shift ;;
esac
port=8770
# 8444, so the showcase can be served over Tailscale beside just
# scratch-server, which takes 8443.
https_port=8444
serve_args=()
browser=chrome
while [ $# -gt 0 ]; do
    case "$1" in
        --port) [ $# -ge 2 ] || usage; port="$2"; shift ;;
        --browser) [ "$command" = play ] && [ $# -ge 2 ] || usage; browser="$2"; shift ;;
        --https-port) [ "$command" = serve ] && [ $# -ge 2 ] || usage; https_port="$2"; shift ;;
        --no-tailscale) [ "$command" = serve ] || usage; serve_args+=("$1") ;;
        *) usage ;;
    esac
    shift
done
case "$port" in '' | *[!0-9]*) fail "--port must be a number, not \"$port\"" ;; esac
case "$browser" in chrome | firefox) ;; *) fail "--browser must be chrome or firefox, not \"$browser\"" ;; esac
[ "$port" != 8750 ] || fail "port 8750 is the default server.bind (a real server or the Docker stack); pick another --port"
# For the commands the messages give: the port, when it is not the default.
port_arg=""
[ "$port" = 8770 ] || port_arg=" --port $port"
pause_ms="${DRIVE_PAUSE_MS:-2500}"
case "$pause_ms" in '' | *[!0-9]*) fail "DRIVE_PAUSE_MS must be a number of milliseconds" ;; esac
# One spelling for every value (00 is 0), in base 10 so 010 is not octal.
pause_ms=$((10#$pause_ms))

root="$(cd "$(dirname "$0")/.." && pwd -P)"
scratch="$root/.local/showcase"
config="$scratch/config.toml"
bin="$root/target/debug/joedocs"
# shellcheck source=scripts/scratch-lib.sh
. "$root/scripts/scratch-lib.sh"

# The store a reset is replacing, kept until its user dev is copied over.
old="$root/.local/showcase.old"

# Only .local/showcase and .local/showcase.old inside this repository are
# ever written or removed.
for dir in "$scratch" "$old"; do
    if [ -L "$root/.local" ] || [ -L "$dir" ]; then
        fail "$dir is a symbolic link; refusing to use it"
    fi
    if [ -d "$dir" ] && [ "$(cd "$dir" && pwd -P)" != "$dir" ]; then
        fail "$dir resolves outside the repository; refusing to use it"
    fi
done

if [ "$command" = serve ]; then
    exec env SCRATCH_DIR="$scratch" SCRATCH_STATUS_WORKFLOW=on "$root/scripts/scratch-server.sh" --port "$port" \
        --https-port "$https_port" ${serve_args[@]+"${serve_args[@]}"}
fi

if [ "$command" = play ]; then
    [ -f "$config" ] && [ -e "$scratch/seeded" ] ||
        fail "no showcase store at $scratch; create it with: just board-drive-showcase reset"
    [ -x "$bin" ] || fail "no $bin; just board-drive-showcase reset builds it"
    listening "$port" ||
        fail "nothing listens on 127.0.0.1:$port; start: just board-drive-showcase serve (or pass --port)"
    # By the count in the JSON reply, not the wording of the table.
    listed="$(jd list -p project-a --json)"
    printf '%s\n' "$listed" | grep -Eq '^[[:space:]]*"total":[[:space:]]*0[[:space:]]*,?[[:space:]]*$' ||
        fail "This store has been played. To play again: stop the showcase server (Ctrl-C in its terminal), then just board-drive-showcase reset$port_arg, then just board-drive-showcase serve$port_arg, then just board-drive-showcase$port_arg"

    # The start and end keys (and, with DRIVE_PAUSE_MS=0, every beat's)
    # are one key each on a terminal; the terminal goes back as it was
    # however the script ends (Ctrl-C included). From a pipe, each is the
    # next byte.
    trap keys_mode_off EXIT
    trap 'exit 130' INT TERM
    if [ -t 0 ]; then
        keys_mode_on
    elif [ "$pause_ms" = 0 ]; then
        fail "DRIVE_PAUSE_MS=0 waits for keystrokes, so standard input must be a terminal"
    fi
    (cd "$root" && cargo build --locked --quiet --example board_drive_showcase)

    grants=(project-a:write project-b:write project-c:write)
    laptop_claude="$(token_for laptop-claude "${grants[@]}")"
    laptop_opencode="$(token_for laptop-opencode "${grants[@]}")"
    mac_claude="$(token_for mac-claude "${grants[@]}")"
    mac_codex="$(token_for mac-codex "${grants[@]}")"
    # A new one-time password for demo, which also clears an authenticator
    # an earlier play may have set up: the example signs in with it, sets a
    # password of its own and an authenticator, and keeps both in memory.
    demo_password="$(jd user reset-totp demo | tail -n 1)"
    logs="$scratch/agents"
    mkdir -p "$logs"

    statuses="status=draft&status=review&status=approved&status=in-progress&status=done&status=rejected"
    echo "The Board, a row per project, closed cards kept in view:"
    echo "  http://127.0.0.1:$port/admin/board?$statuses&group=project"
    echo "Each agent's log, for a terminal of its own:"
    for key in laptop-claude laptop-opencode mac-claude mac-codex; do
        echo "  tail -F $logs/$key.log"
    done
    echo
    # The logs stamp the local time of day: the example has no time zone
    # database, so it gets this machine's offset from UTC (+1100, -0700).
    (cd "$root" && SCRATCH_MCP_URL="http://127.0.0.1:$port/mcp" SHOWCASE_LOG_DIR="$logs" \
        SHOWCASE_UTC_OFFSET="$(date +%z)" \
        SHOWCASE_TOKEN_LAPTOP_CLAUDE="$laptop_claude" SHOWCASE_TOKEN_LAPTOP_OPENCODE="$laptop_opencode" \
        SHOWCASE_TOKEN_MAC_CLAUDE="$mac_claude" SHOWCASE_TOKEN_MAC_CODEX="$mac_codex" \
        SHOWCASE_DEMO_PASSWORD="$demo_password" \
        DRIVE_PAUSE_MS="$pause_ms" cargo run --locked --quiet --example board_drive_showcase -- play "$browser")
    unset laptop_claude laptop_opencode mac_claude mac_codex demo_password
    echo "board-drive-showcase: done; run it again after: just board-drive-showcase reset" >&2
    exit 0
fi

# reset. Wiping a store under a running server would spoil the next take.
#
# The PID of this store's own showcase server, when that is what holds the
# store's lock: a process of this user running scripts/scratch-server.sh
# from this repository with SCRATCH_DIR set to this store, as
# `just board-drive-showcase serve` starts it. Anything else holding the
# lock is left to store_lock's refusal.
showcase_server() {
    local owner args
    [ -L "$scratch.lock" ] || return 1
    owner="$(readlink "$scratch.lock" 2>/dev/null || true)"
    case "$owner" in '' | *[!0-9]*) return 1 ;; esac
    [ "$(ps -p "$owner" -o uid= 2>/dev/null | tr -d ' ')" = "$(id -u)" ] || return 1
    args="$(ps -p "$owner" -o args= 2>/dev/null || true)"
    case "$args" in
        *bash" $root/scripts/scratch-server.sh" | *bash" $root/scripts/scratch-server.sh "*) ;;
        *) return 1 ;;
    esac
    # Its environment: /proc on Linux; ps -E (the environment after the
    # command) on macOS. Only the one variable is looked at.
    if [ -r "/proc/$owner/environ" ]; then
        tr '\0' '\n' <"/proc/$owner/environ" | grep -Fx "SCRATCH_DIR=$scratch" >/dev/null || return 1
    else
        case "$(ps -E -p "$owner" -o command= 2>/dev/null || true) " in
            *" SCRATCH_DIR=$scratch "*) ;;
            *) return 1 ;;
        esac
    fi
    echo "$owner"
}

# On a terminal, with this store's showcase server holding its lock: asks
# whether to stop it, and on yes stops it (SIGTERM to it and to the server
# it runs, which ends it as Ctrl-C does) and waits up to 10 s for the lock
# to go. Otherwise leaves everything as it is.
stopped_server=false
offer_to_stop() {
    local owner answer tries=0
    [ -t 0 ] || return 0
    owner="$(showcase_server)" || return 0
    printf 'The showcase server (process %s) is using the store: stop it and reset? [y/N] ' "$owner" >&2
    IFS= read -r answer || answer=""
    case "$answer" in
        y | Y | yes | Yes | YES) ;;
        *) return 0 ;;
    esac
    pkill -TERM -P "$owner" 2>/dev/null || true
    kill -TERM "$owner" 2>/dev/null || true
    while [ "$(readlink "$scratch.lock" 2>/dev/null || true)" = "$owner" ]; do
        tries=$((tries + 1))
        [ "$tries" -le 20 ] || fail "the showcase server (process $owner) did not stop within 10 s; stop it with Ctrl-C in its terminal"
        sleep 0.5
    done
    stopped_server=true
    echo "board-drive-showcase: stopped the showcase server (process $owner)"
}

# Whatever ends the script stops the server started for writing the
# background and releases the store's lock; Ctrl-C (or SIGTERM, or SIGHUP)
# is an interruption (130), and leaves no seeded marker. The old store is
# never removed on the way out: only once the new one is complete.
trap 'stop_server; store_unlock' EXIT
trap 'exit 130' INT TERM HUP
offer_to_stop
# One command at a time per store: a serve holds the lock while it runs, so
# taking it here, before anything is checked or built, and keeping it to the
# end means no serve or other reset of the store can start meanwhile.
store_lock
# A joedocs serve of the store started by hand takes no lock: something
# listening on the port, or on the one serve last wrote into its
# config.toml, may be one.
! listening "$port" ||
    fail "something is listening on 127.0.0.1:$port (a showcase server?); stop it before a reset"
saved="$(saved_port)"
[ -z "$saved" ] || [ "$saved" = "$port" ] || ! listening "$saved" ||
    fail "the showcase store is being served on 127.0.0.1:$saved; stop that server before a reset"

(cd "$root" && cargo build --locked --quiet)
# The old store goes aside. One already aside was left by an interrupted
# reset: unless the store beside it was completed (its user already
# copied), it is still the one to copy dev from.
if [ -d "$old" ] && [ -e "$scratch/seeded" ]; then
    rm -rf "$old"
fi
if [ -d "$old" ]; then
    echo "board-drive-showcase: an earlier reset was interrupted; taking dev from $old"
    rm -rf "$scratch"
elif [ -d "$scratch" ]; then
    echo "board-drive-showcase: moving $scratch aside"
    mv "$scratch" "$old"
fi
mkdir -p "$scratch"
write_config
jd init >/dev/null
# dev comes over with its password and authenticator when it has set one
# up (copy-user says kept); otherwise a new dev gets a one-time password.
kept=""
if [ -f "$old/state/joedocs.db" ]; then
    kept="$(cd "$root" && cargo run --locked --quiet --example board_drive_showcase -- \
        copy-user "$old/state/joedocs.db" "$scratch/state/joedocs.db")"
fi
password=""
if [ "$kept" != kept ]; then
    [ -z "$kept" ] || echo "board-drive-showcase: dev not kept ($kept); a new dev gets a one-time password"
    password="$(jd user create dev | tail -n 1)"
fi
# demo, the user the play's browser signs in as: its one-time password is
# not kept (each play gives it a new one).
jd user create demo >/dev/null
jd project add project-a --key PA --title "Project A" >/dev/null
jd project add project-b --key PB --title "Project B" >/dev/null
jd project add project-c --key PC --title "Project C" >/dev/null
grants=(project-a:write project-b:write project-c:write)
token_for laptop-claude "${grants[@]}" >/dev/null
token_for mac-claude "${grants[@]}" >/dev/null
opencode_token="$(token_for laptop-opencode "${grants[@]}")"
codex_token="$(token_for mac-codex "${grants[@]}")"

echo "board-drive-showcase: writing the background documents"
start_server "$scratch/seed-server.log"
(cd "$root" && SCRATCH_MCP_URL="http://127.0.0.1:$port/mcp" \
    SHOWCASE_TOKEN_LAPTOP_OPENCODE="$opencode_token" SHOWCASE_TOKEN_MAC_CODEX="$codex_token" \
    cargo run --locked --quiet --example board_drive_showcase -- seed)
unset opencode_token codex_token
stop_server
touch "$scratch/seeded"
rm -rf "$old"

echo
echo "Board showcase store ready (store: $scratch)"
if [ -z "$password" ]; then
    echo "  User: dev kept (same password and authenticator; sign in again)"
else
    echo "  User: dev   one-time password: $password"
    echo "  The first sign-in sets a password and an authenticator (scan the QR code); later resets keep them."
fi
if $stopped_server; then
    echo "  The showcase server was stopped: serve it again with:  just board-drive-showcase serve$port_arg"
else
    echo "  Serve it with:  just board-drive-showcase serve$port_arg"
fi
echo "  Then play it, in another terminal:  just board-drive-showcase$port_arg"
echo
