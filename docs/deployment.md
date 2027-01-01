# Deployment guide

How to run JoeDocs as a long-lived server and connect clients to it from other machines. The commands and tools are in [the reference](reference/index.md), and every configuration key is in [configuration.md](configuration.md).

A typical setup is one always-on machine (a home server, a VPS, or your desktop) running `joedocs serve`, with every laptop and desktop connecting to it over Tailscale or HTTPS:

```mermaid
flowchart LR
    A["Claude Code<br/>laptop"] -- "HTTPS + Bearer key" --> P
    B["Claude Code<br/>desktop"] -- "HTTPS + Bearer key" --> P
    subgraph S[Server]
        P["tailscale serve<br/>or a TLS proxy"] --> J["joedocs serve<br/>127.0.0.1:8750"]
        J --> V[/"vault<br/>Markdown"/]
        J --> T[("state<br/>SQLite + history.git")]
    end
```

## 1. Install

| Platform | Command |
| --- | --- |
| macOS | `brew trust joelee/oss && brew tap joelee/oss && brew install joelee/oss/joedocs` |
| Linux or macOS | A prebuilt binary from [GitHub Releases](https://github.com/joelee/joedocs-mcp/releases) (0.4.3 or later; below) |
| Linux or macOS | `cargo install joedocs --locked` (Rust 1.99 or newer and a C compiler; installs to `~/.cargo/bin`) |
| Linux or macOS | `cargo binstall joedocs` (with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall)): downloads the release archive for Linux x86_64 and aarch64 and Apple silicon Macs into `~/.cargo/bin` instead of compiling (the metadata is in `Cargo.toml` from 0.5.7). Intel Macs and other targets have no archive and build from source. It does not check the attestation |
| Docker | `docker run -d --name joedocs -p 127.0.0.1:8750:8750 -v joedocs-vault:/data/vault -v joedocs-state:/data/state joeworks/joedocs:0.7.10` (from 0.5.6, on Docker Hub and `ghcr.io/joelee/joedocs`; see the [Docker installation guide](docker.md)) |

JoeDocs needs `git` at run time (`sudo pacman -S git`, `sudo apt install git`, or the Xcode Command Line Tools on macOS).

**Prebuilt binaries.** Each release has `joedocs-X.Y.Z-<target>.tar.gz` for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` (static, so they run on any distribution) and `aarch64-apple-darwin` (Apple silicon), with a `SHA256SUMS` file and a build-provenance attestation for each archive. When GitHub has no macOS runner free at release time, the macOS archive follows later, and the release notes say so until it is there (Homebrew and `cargo binstall joedocs` build from source on a Mac meanwhile). Check both before installing. Set `T` to your target; it needs [`gh`](https://cli.github.com) 2.68 or later:

```bash
V=0.7.10 T=x86_64-unknown-linux-musl
A="joedocs-$V-$T.tar.gz"
D=$(mktemp -d) && cd "$D" &&
  gh release download "v$V" -R joelee/joedocs-mcp -p "$A" -p SHA256SUMS &&
  grep " $A\$" SHA256SUMS | shasum -a 256 -c - &&
  gh attestation verify "$A" -R joelee/joedocs-mcp --source-ref "refs/tags/v$V" &&
  tar xzf "$A" joedocs &&
  mkdir -p ~/.local/bin && install -m 0755 joedocs ~/.local/bin/
```

Each step runs only if the one before it succeeded, so a failed download, checksum or attestation stops before anything is installed. It works in a new, empty folder, checks this archive's own line in `SHA256SUMS`, and checks that the archive was built for this version. `~/.local/bin` is created if it is missing and must be on your `PATH`. Without `gh`, download the archive and `SHA256SUMS` from the release page into a new folder, set `V`, `T` and `A` there and run the `grep` line without the `&&` at its end; if it reports anything but the archive's name and `OK`, do not install it. Install it wherever your service expects it: `joedocs systemd install` pins the binary's path in the unit, so put it on `PATH` first (here `~/.local/bin`) and run `systemd install` from there. The macOS binary is not notarised: if you downloaded it in a browser, run `xattr -d com.apple.quarantine joedocs` once (files fetched with `gh` or `curl` are not quarantined). Besides `joedocs`, the archive holds `LICENSE`, `README.md` and `licenses/`, the licence notices of the third-party files built into it, and from 0.7.4 `licenses/rust-crates.html`, the licences of the Rust crates compiled into it.

From 0.7.8 the maintainer also signs `SHA256SUMS` of each production release, a little after it is out: the release then has a `SHA256SUMS.sig`. Pre-releases are not signed. [Release signing](release-signing.md#2-checking-a-release) shows how to check it, with OpenSSH 10.6 or later. The steps above do not need it.

## 2. Configure

Put the configuration in `~/.config/joedocs/config.toml`, which JoeDocs finds on its own (`joedocs config paths` shows the search order):

```toml
[log]
level = "info"

[server]
bind = "127.0.0.1:8750"
# Host names clients use to reach the server: loopback, plus your public or tailnet name.
allowed_hosts = ["localhost", "127.0.0.1", "::1", "docs.example.ts.net"]

[storage]
home = "/home/you/Documents/JoeDocs"           # the vault: Markdown only
state_dir = "/home/you/.local/state/joedocs"    # database and history; never synced
```

- `storage.home` must be an absolute path, and empty or absent before `joedocs init`. Leave `state_dir` empty to use `~/.local/share/joedocs`.
- Keep `bind` on loopback when a proxy or `tailscale serve` sits in front. Add each name clients use to `allowed_hosts`, or their requests get `403`.
- Check the result with `joedocs config show`: each value says which layer set it.

## 3. Create the store, projects and keys

Run these as the account that will run the server:

```bash
joedocs init
joedocs project add my-app --key MA --title "My app"
joedocs project add notes --key NT --title Notes
joedocs key create laptop --grant my-app:write --grant notes:write
```

`key create` prints the token once, alone on its last line, so a script can capture it with `| tail -n 1`. Create one key per machine or agent: the key name is recorded as the author of every change, and you can revoke one machine without touching the others.

## 4. Run it as a service

### Linux (systemd)

`joedocs systemd install` writes a unit that runs `joedocs serve`, then reloads systemd, enables the unit and (re)starts it. systemd does not see your shell, so the unit pins the configuration in effect: the config file in use (`JOEDOCS_CONFIG_FILE`), every key set by an environment override or flag, and the absolute storage paths. Run `joedocs init` first; install refuses an uninitialised store.

A **user service** runs as you. Run these from a real login session (SSH or a desktop, not `su`), with no `JOEDOCS__` variables set unless you mean to pin them:

```bash
joedocs systemd install --dry-run           # show the unit and the commands first
joedocs systemd install                     # ~/.config/systemd/user/joedocs.service
sudo loginctl enable-linger "$USER"         # start at boot and keep running after logout
systemctl --user status joedocs
journalctl --user -u joedocs -f
curl -s http://127.0.0.1:8750/health        # ok
```

A **system service** runs as a dedicated account and is sandboxed so it can write only the vault and the state directory (`ProtectSystem=strict`, `ReadWritePaths=`, and similar):

```bash
sudo joedocs --config /etc/joedocs/config.toml systemd install --system --run-as joedocs
sudo systemctl status joedocs
```

`sudo` resets your environment, so give the configuration through `--config` (or `/etc/joedocs/config.toml`, which the lookup finds anyway) rather than environment variables, and check the result with `--dry-run`. The account must be able to write the storage paths.

`joedocs systemd remove` (with `--system` for a system unit) stops, disables and deletes the unit. A unit file that `joedocs systemd install` did not write is never overwritten or removed.

### macOS (Homebrew)

The Homebrew formula includes a service that runs `joedocs serve` at login:

```bash
brew services start joedocs
brew services info joedocs
tail -f "$(brew --prefix)/var/log/joedocs.log"
curl -s http://127.0.0.1:8750/health        # ok
```

It reads `~/.config/joedocs/config.toml` like any other run. After changing the configuration, run `brew services restart joedocs`; `brew services stop joedocs` stops it. With a Cargo install instead, run `joedocs serve` from a launchd agent of your own.

### Docker

The published image (`joeworks/joedocs`, `ghcr.io/joelee/joedocs`) runs the server with `--restart unless-stopped` or under Compose, and sets up a standalone server on its first start: the store, the web interface, and the user `admin` with a one-time password in `docker logs`. The [Docker installation guide](docker.md) covers volumes and local directories, configuration, ports and HTTPS, Compose, keys, backups and upgrades. Inside the container, run admin commands with `docker exec joedocs joedocs ...`.

The repository's own `compose.yaml` builds the image from source, with the vault and state bind-mounted from `.local/data`. It is meant for development and the deployment tests; see the [developer guide](developer-guide.md#running-with-docker).

## 5. Reach it from other machines

JoeDocs speaks plain HTTP and does not handle TLS itself. Put one of these in front of it.

**Tailscale (recommended for personal use).** Every device on your tailnet can reach the server, nothing is exposed to the internet, and Tailscale provides the certificate:

```bash
sudo tailscale serve --bg 8750     # https://<machine>.<tailnet>.ts.net → http://127.0.0.1:8750
tailscale serve status
```

Add `<machine>.<tailnet>.ts.net` to `server.allowed_hosts`. If HTTPS certificates are not enabled for your tailnet yet, the command prints a link to enable them. The setting survives reboots.

Without `tailscale serve`, set `bind` to the machine's Tailscale address (`tailscale ip -4`) and connect with `http://<machine>.<tailnet>.ts.net:8750/mcp`. WireGuard still encrypts the traffic.

**A TLS reverse proxy.** For example, with Caddy, which gets the certificate itself:

```text
docs.example.net {
    reverse_proxy 127.0.0.1:8750
}
```

Add `docs.example.net` to `server.allowed_hosts`. If a browser-based client connects, also add its origin to `server.allowed_origins`.

### Event streams through a proxy

An agent that follows a document ([MCP Events](reference/mcp-tools.md#events-extension-beta), 0.7.7) keeps one HTTP response open for as long as it follows it. The server sends a message on it at least every 30 seconds.

- **Let responses run long.** An idle timeout must be longer than 30 seconds, and nothing may limit how long a whole response takes. nginx's default `proxy_read_timeout`, 60 seconds between two reads, is enough.
- **Pass each message on at once,** without waiting for more. The response has the header `X-Accel-Buffering: no`, which nginx follows by itself; with another proxy that collects responses, turn that off for `/mcp`.

**A restart** ends the streams first, so stopping the server takes at most a few seconds with streams open. The host connects again and sends its last position, and the agent gets what changed in between. Some hosts give up when the server is away for longer: Claude Code connected again after a stop of under a second, but not after one of 50 seconds. The agent then has to follow the document again, and `check_for_changes` tells it what it missed.

### Post-quantum key exchange

The connection in front of JoeDocs carries API keys, session cookies and every document. Someone who records it today could decrypt it later with a quantum computer. Hybrid key exchange (X25519 with ML-KEM-768, named `X25519MLKEM768` in TLS) protects against that. It is hybrid, not a replacement: it keeps classical X25519, so older clients still connect, with classical key exchange only. Keep X25519 in any list you set.

- **Tailscale** v1.106 and later adds ML-KEM-768 to the WireGuard handshake, on by default, between two devices that both run v1.106 or later (v1.106.3 is the first stable release). If either device runs an older version, the pair falls back to classical WireGuard. From v1.106.4, `tailscale status --verbose` shows `hybrid-pq` for a connection that uses it. Some parts stay classical: the connection to Tailscale's coordination server, the `tailscale cert` certificates, and Tailnet Lock signatures. Whether the HTTPS of `tailscale serve` offers `X25519MLKEM768` to browsers is unconfirmed; check it with `openssl` as below.
- **Caddy** 2.10.0 and later offers `X25519MLKEM768` by default. No setting is needed.
- **nginx** offers it when built with OpenSSL 3.5 or later, through its default `ssl_ecdh_curve auto`. It needs TLS 1.3. The simplest setup leaves `ssl_ecdh_curve` unset. An explicit list replaces OpenSSL's default, so a list of classical groups turns post-quantum off for every client. If you need a list, name `X25519MLKEM768` and keep `X25519`, for example `ssl_ecdh_curve X25519MLKEM768:X25519:prime256v1;`, then test with `nginx -t`. OpenSSL 3.0 systems, such as Debian 12 and Ubuntu 24.04, cannot offer it, and naming the group there stops nginx from starting.

**Check the result** with OpenSSL 3.5 or later, from a machine that can reach the server (example output from OpenSSL 4.1.1):

```bash
openssl s_client -groups X25519MLKEM768 -tls1_3 -connect docs.example.net:443 </dev/null 2>/dev/null | grep Negotiated
# Negotiated TLS1.3 group: X25519MLKEM768
```

Without `-groups`, the client offers both groups, and a server without post-quantum support picks X25519 (OpenSSL 4.1.1 then prints `Peer Temp Key: X25519`). With `-groups X25519MLKEM768` alone, such a server ends the handshake with an error. A browser's developer tools also show the connection's security details (Chrome: the Privacy and security panel; Firefox: a request's Security tab in the Network panel), but use `openssl` to be sure of the group.

From 0.6.9, the `joedocs` command line offers `X25519MLKEM768` when it connects to a server over HTTPS.

## 6. Connect clients

**Claude Code**, with user scope so every project on the machine sees it and the token stays outside any repository:

```bash
claude mcp add --transport http --scope user joedocs https://docs.example.ts.net/mcp \
  --header "Authorization: Bearer jd_..."
claude mcp get joedocs        # Connected
```

In a session, `/mcp` should list thirty JoeDocs tools. Ask *"List my JoeDocs projects"* to check the key's grants.

Or install the **JoeDocs plugin for Claude Code**, which adds the server. Either way the [skills](skills/README.md) come from the server (0.7.4), with nothing to install. It reads the URL from `JOEDOCS_URL` (default `http://127.0.0.1:8750/mcp`) and the key from `JOEDOCS_API_KEY`, so set both in the environment Claude Code starts from (see below for keeping the key out of files), then run `/plugin marketplace add joelee/joedocs-mcp` and `/plugin install joedocs@joedocs` in a session. Use the plugin or `claude mcp add`, not both: together they give two JoeDocs servers (see [the skills' Install section](skills/README.md#install)).

To create a key from the client machine without copying it by hand, run `key create` over SSH and capture the last line (non-interactive SSH may not have `~/.cargo/bin` on `PATH`, so give the full path):

```bash
TOKEN=$(ssh you@server '~/.cargo/bin/joedocs key create laptop --grant my-app:write' | tail -n 1)
```

**Keep the key out of files you might commit.** Put it in an environment variable, or in a client's user-level config outside any repository. Never put it in a project-level client config, such as an `opencode.json` or `.codex/config.toml` inside a repository: one `git add .` commits it. The examples below read the key from `JOEDOCS_API_KEY`. Fill that variable from a password manager when you start the client, for example with [`pass`](https://www.passwordstore.org/):

```bash
export JOEDOCS_API_KEY="$(pass show joedocs/token)"
```

The same substitution works for Claude Code: `--header "Authorization: Bearer $(pass show joedocs/token)"` stores the key in your user-level `~/.claude.json`, not in the project.

**OpenCode** replaces `{env:NAME}` in its config. In the global config, `~/.config/opencode/opencode.json`:

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "joedocs": {
        "type": "remote",
        "url": "https://docs.example.ts.net/mcp",
        "oauth": false,
        "headers": {
          "Authorization": "Bearer {env:JOEDOCS_API_KEY}"
        }
      }
    }
  }
}
```

`"oauth": false` stops OpenCode trying OAuth, which JoeDocs does not offer. If the variable is not set, OpenCode sends an empty value and the server answers `401 Unauthorized`.

**Codex** sends the variable named by `bearer_token_env_var` as the bearer token. In `~/.codex/config.toml`:

```toml
[mcp_servers.joedocs]
url = "https://docs.example.ts.net/mcp"
bearer_token_env_var = "JOEDOCS_API_KEY"
```

**Other MCP clients** need the Streamable HTTP URL (`https://<host>/mcp`) and the header `Authorization: Bearer <token>`. If the client can read the header or token from the environment, use that rather than writing the key into its config.

### Let an agent follow a document

From 0.7.7 an agent can hear of a new comment, revision or review by itself, while its session stays open. JoeDocs offers two ways: [MCP Events](reference/mcp-tools.md#events-extension-beta) (beta) wake a sleeping agent, and [`check_for_changes`](reference/mcp-tools.md#checking-for-changes) answers at once when an agent asks. The [skills](skills/README.md#following-a-document) say when an agent uses them and what it may do when it wakes. Nothing starts an agent whose session is closed.

**Claude Code** wakes on MCP Events. Its support is in beta too, so check [its documentation](https://code.claude.com/docs/en/mcp#mcp-events) when something differs. It needs:

- Claude Code 2.1.345 or later, signed in to claude.ai on a Pro, Max or Ultra plan, with no LLM gateway;
- an interactive session in a terminal on your own machine, with a model that supports auto mode;
- `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1` in the shell you start it from, or under `env` in your user settings (`~/.claude/settings.json`). Project settings are ignored;
- Code Mode off: set `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=0` in the same place;
- a permission mode other than `bypassPermissions` and `dontAsk`.

To use it:

1. Start a new session, and say for example *"Subscribe to changes of JD-31"*, or *"yes"* when the builder offers it after a build.
2. Approve the prompt. Claude Code asks for each subscription, so an agent cannot start one while you are away. You cannot allow it in advance: as of Claude Code 2.1.358, no permission rule or hook takes the place of the prompt. One approval covers a plan and its reviews, also those written later, until the session ends.
3. Leave the session open. When something changes, the agent reads it and answers.
4. `/tasks` lists the subscriptions; select one and press `x` to end it, or ask the agent to. `/clear` and leaving Claude Code end them too.

Claude Code stops answering events after 20 responses without a message from you, and the skills stop after 10 replies: send any message, such as *"continue"*. A restart of JoeDocs of a second or so goes unnoticed; after a longer stop, subscribe again.

> [!warning] A woken agent acts with your session's permissions
> Anyone who may write to the project can comment, and so start work while you are away. An event never holds a comment's text, and the skills treat a comment as evidence, never as an approval. Choose the session's permission mode with that in mind.

**Other hosts.** An agent on a host without MCP Events calls `check_for_changes` when you ask, or on a timer when the host has one that can start a turn. Checked on 2026-12-26; *not tried* means that it comes from the host's documentation or its own help text only:

| Host and build | MCP Events | `check_for_changes` | A timer that starts a turn |
| --- | --- | --- | --- |
| Claude Code 2.1.358 | yes: an idle session woke 3 times out of 3, in a trial of a prototype | not tried on its own | `/loop`, every minute or more; not tried |
| Codex CLI 0.180.0 | none found | yes: found a comment, answered it, and refused one that claimed to approve a plan | none in the CLI; scheduled tasks are in the desktop and web apps |
| OpenCode 2.6.7 | through an automation of its own that you ask the agent to create, not a subscription of the session; not tried | yes: found a comment, answered it, and refused one that claimed to approve a plan | an automation, on an interval or a cron; not tried |
| Antigravity CLI 1.6.4 | none found | not tried | `/schedule`; not tried |

To keep hosts from subscribing, set [`events.extension`](configuration.md#keys) to `false`: `check_for_changes` still answers.

## 6a. Manage from another machine

The admin commands can also run from another machine, through the server's admin API, signed in as a user with a password and a TOTP code from an authenticator app. The API is off until you turn it on.

1. On the server, turn the API on and restart the service:

   ```toml
   [admin]
   enabled = true
   auth_session_lifetime_expiry = 168   # the longest a sign-in lasts, in hours
   auth_session_idle_expiry = 24        # or this long unused
   ```

2. On the server, create your user (with Docker: `docker exec joedocs joedocs user create alice`; the image creates `admin` on its first start):

   ```bash
   joedocs user create alice
   ```

   It prints a one-time password on the last line, valid for 72 hours. Users are created only by a global admin, and `user create` makes one unless `--role` names another role (see Roles, below).
3. Sign in from the machine you manage it from. The first `joedocs auth login` asks for the server's URL, checks it, and saves it as `client.server` in `~/.config/joedocs/config.toml` (or the config file in use); you can also set it there yourself, with your user name:

   ```toml
   [client]
   server = "https://docs.example.ts.net"
   user = "alice"
   ```

   ```bash
   joedocs auth login --user alice   # the one-time password, then TOTP setup and your own password
   joedocs status
   joedocs key create ci --grant joedocs:read
   joedocs backup ~/joedocs-$(date +%F).tgz
   joedocs auth logout
   ```

   At this first sign-in it asks you to choose your password (12 or more characters, typed twice), then shows a TOTP secret, its `otpauth://` URI and a QR code: add it to Google Authenticator (or another TOTP app) and type a code from it. The machine keeps a device credential in `~/.local/state/joedocs/devices.toml` (`0600`), so later sign-ins there need only a code: when a session ends (after `admin.auth_session_lifetime_expiry`, or `admin.auth_session_idle_expiry` unused), the next command asks for one. A device unused for `admin.device_days` (30 by default) signs in with the password again.

`joedocs auth devices` lists your devices and `auth devices revoke NAME` ends one; `joedocs user disable alice` on the server (or as another signed-in user) ends all of a user's sessions and devices at once, and `user reset-totp alice` lets a user who lost their authenticator set up a new one. The server's `/admin/v1/` path must be reachable the same way as `/mcp` (for example through `tailscale serve`), and `server.allowed_hosts` must list the name you use.

**Sign-in attempts.** Five failed sign-ins lock that user name for 15 minutes (open sessions and MCP keys keep working), and anyone who can reach the sign-in can trigger that for a name they know. A name's count is forgotten 15 minutes after its last failure, the same way for every name. Keep `/admin/v1/` and `/admin/` off the public internet (a tailnet, a VPN) or behind a proxy that limits request rates. `joedocs user unlock NAME` clears a lock.

A name that is no user's is locked the same way, so a refusal never says whether a name exists. Its count lives only in the server's memory (at most 100,000 names; real users' counts are in the database and are never pushed out). So a restart forgets unknown names' locks, and a sustained flood of failed sign-ins with made-up names (about ten minutes of a fully busy hashing gate) can lift one early; someone watching for that could tell an unknown name from a real one. The flood shows in the audit log as many `admin:auth.login` rows with outcome `unauthorized` (or `busy`); `joedocs audit` lists them.

**Roles** (0.7.3). Each user has a global role, `admin`, `writer`, `reader` or `no_access`, and may have a role on a project that overrides it there, `admin`, `writer`, `comment_only`, `reader` or `no_access`; the [reference](reference/roles.md) lists what each may do. Set them with `joedocs user role alice writer` and `joedocs project role joedocs alice admin` (`--clear` to go back to the global role), or on the user's own page (from the Users page) and a project page's Roles section; `joedocs project roles joedocs` lists them. A project's own admins set its project roles and grant API keys on it; managing users, adding projects and the other key commands stay a global admin's. Nobody changes their own role, disables themselves or resets their own authenticator: another admin does it. A project's owner must be an admin of it, and the last active global admin keeps the role, so at least one person can always manage the server; the server's own `joedocs user` commands still work without signing in. Roles decide what people see and do in the web interface and the admin API only: API keys and their grants decide what agents do over MCP, as before.

**Admin tokens (deprecated).** Before 0.5.1 the admin API took an admin token (`joedocs admin-token create NAME` on the server, `JOEDOCS_ADMIN_TOKEN` and `joedocs login` on the client). They still work and print a warning; once nobody uses them, set `[admin] token_login = false`, restart, and revoke them with `joedocs admin-token revoke NAME`.

## 6b. Admin web interface

The admin API can also serve pages for a browser under `/admin/`, each person seeing and doing what their [roles](#6a-manage-from-another-machine) allow: browse, search and read documents, edit and create those of the editable types (`documents.editable_types`, 0.7.3), revert and comment on any, answer a request for an approval (0.7.9) and an agent's questions (0.7.10), follow history and diffs, manage projects and keys, read the audit log, restore archives, and check, reindex or back up the store (the [reference](reference/admin-web-interface.md) lists every page). It is off until you turn it on, and needs the admin API.

1. On the server, turn both on and restart the service:

   ```toml
   [admin]
   enabled = true
   web_ui = true
   ```

   `joedocs serve` then prints `JoeDocs web interface: http://127.0.0.1:8750/admin/`, and `joedocs status` says it is on.
2. Create a user as in 6a step 2.
3. Open `https://<your server>/admin/` and sign in with your user name and password and a code. At the first sign-in, the one-time password leads to the setup page: choose your password, then scan its QR code (or type the secret) into your authenticator and type a code. The browser keeps a web session until `admin.auth_session_lifetime_expiry`, or `admin.auth_session_idle_expiry` without use; the password is not stored. The Users page creates and manages users, and Your account (in the session menu) changes your password and revokes your devices.

**HTTPS.** Signing in is refused over plain HTTP except on the server itself (`http://localhost:8750/admin/`, `127.0.0.1` or `[::1]`), so reach it through `tailscale serve` or a TLS proxy (section 5), not through `bind` set to a Tailscale address. Over HTTPS the session cookie is `Secure` and host-only (`__Host-`). A phone also needs HTTPS to install the web interface as an app (0.7.5; [how](reference/admin-web-interface.md#installing-it-as-an-app)).

**Proxies.** The interface checks the `Host` header, like `/mcp`, and accepts a form only when the browser's `Origin` names that same host (or an entry of `server.allowed_origins`):

- Add the public name to `server.allowed_hosts` and let the proxy pass the `Host` through. `tailscale serve` and Caddy's `reverse_proxy` do; with nginx, set `proxy_set_header Host $host;`.
- If your proxy rewrites `Host` to the backend address instead, add the public origin to `server.allowed_origins`, for example `allowed_origins = ["https://docs.example.net"]`, or every sign-in is refused as "not sent from this site".

**Approving.** An agent can ask for an approval on a document, and an admin of the project gives it in the web interface, with a fresh code from their authenticator (0.7.9; [how](reference/admin-web-interface.md)). The code stops somebody at a browser that you left signed in from approving in your name. It does not stop somebody who can change the server's own files. `approvals.require_totp = false` turns it off, and each record says which way it was given. Approving in the agent's chat goes on as before; to accept approvals from the web interface only, say so in the project's `AGENTS.md` ([Approving](skills/README.md#approving)).

**PlantUML diagrams.** The bundled renderer draws Mermaid diagrams in the browser. With `admin.use_plantuml_cli = true` (0.5.7) and the `plantuml` command installed on the server (for example `pacman -S plantuml`, `apt install plantuml` or `brew install plantuml`; it needs Java), JoeDocs draws PlantUML diagrams itself and no diagram text leaves the server. `serve` looks for `plantuml` on its own `PATH` when it starts: a systemd unit gets systemd's default `PATH` (`/usr/local/bin` and `/usr/bin`, among others), so a `plantuml` installed elsewhere needs a symlink in one of those, or an `Environment=PATH=...` line in a drop-in (`systemctl --user edit joedocs`). When it is not found, `serve` logs a warning and uses the next mode below; `joedocs status` shows the mode in use (`PlantUML diagrams: ...`). Otherwise, PlantUML diagrams are shown as source unless `admin.web_plantuml_url` names a PlantUML server, such as `https://www.plantuml.com/plantuml`. The admin's browser then fetches each diagram from `<url>/svg/<encoded diagram text>`, so **that server receives the text of every diagram you view**; JoeDocs itself sends nothing. For private diagrams run your own server, for example the `plantuml/plantuml-server` container on the same machine, and set its address (`http://127.0.0.1:8080` is allowed only on loopback; use `https://` otherwise).

**Code highlighting.** A fenced code block that names its language is coloured in the browser (0.7.3) by highlight.js, which JoeDocs serves itself (`src/web/assets/vendor/`), so a page fetches nothing from elsewhere and the content security policy is unchanged; the browser loads it only for a page with such a block. `admin.web_code_highlighting = false` turns it off, and code then shows uncoloured.

**Themes.** The web interface's colours can follow a bundled theme or one of your own (0.6.6; see [the reference](reference/admin-web-interface.md#themes)). `admin.web_theme_light` and `admin.web_theme_dark` set the server's default for everyone who has not chosen their own on the Account page. To add themes, put palette files in the themes directory: by default `themes` beside the config file (`/etc/joedocs/themes` beside `/etc/joedocs/config.toml`), or the absolute path in `admin.web_themes_dir`. Each `<name>.css` file there is a theme named `<name>`; the [themes guide](theme.md#5-adding-your-own-theme) has the format, an example, and a script that converts an Omarchy theme. The service account needs to read the directory. It is read at start: run `joedocs check` on the server as the service account, with the service's config file (it reports a bad file or a key naming no theme, which would stop `serve`), then restart the service. A `joedocs check` from a client machine asks the running server, which does not see a key changed since it started.

## 7. Operate

| Task | How |
| --- | --- |
| Upgrade | Back up, install the new version, restart, then check: see [upgrading.md](upgrading.md), with notes for each version. In short, `brew upgrade joedocs && brew services restart joedocs`, or `cargo install joedocs --locked && systemctl --user restart joedocs`. `serve` migrates the database and rebuilds the index on start when needed. |
| Change the configuration | Edit `config.toml`, then restart the service. Rerun `joedocs systemd install` only if you moved the binary or changed what the unit pins (the config file path, overrides, storage paths). |
| Give a machine access | `joedocs key create NAME --grant PROJECT:PERMISSION`, or `joedocs key grant NAME PROJECT:PERMISSION` for an existing key. |
| Replace a leaked token | `joedocs key rotate NAME`, then update the client's header. `joedocs key revoke NAME` cuts a machine off at once; `joedocs key reactivate NAME` brings the key back later with a new token and its grants. |
| Rename a key | `joedocs key rename NAME NEW_NAME`, or Rename on the key's page in the web interface. The token keeps working; earlier revisions keep the old name as their author, and no key can take it again. |
| Bring back an archived document | `joedocs archive list`, then `joedocs archive restore JD-42`. |
| Remove or restore a comment | `joedocs comment remove JD-42-3 --reason "spam"` takes a comment out of the vault and search, keeping its number and replies; `joedocs comment restore JD-42-3` brings it back as it was. |
| Back up | `joedocs backup ~/joedocs-$(date +%F).tgz`, safe while the service runs. Keep the file private: it holds API key hashes and users' authenticator secrets. Encrypt copies kept off the server ([below](#encrypting-off-site-backups)). |
| Permissions | The state directory is private (`0700`, the database `0600`): it holds API key hashes and admin TOTP secrets. `serve` tightens an older install's permissions on start and logs it. Run admin commands as the account that owns it. |
| Restore a backup | Stop the service, then `joedocs backup --restore --state-dir NEW_STATE --content-dir NEW_VAULT FILE.tgz` into empty or new directories. It checks the result and prints the `[storage]` settings to point the configuration at; set them (or move the directories into place), then start the service. |
| Check consistency | `joedocs check` (exits `1` if it finds problems, and says how to fix each). `joedocs reindex` rebuilds the index from the history. |
| Back up | Back up `state_dir` (the database holds the projects and keys; `history.git` holds every revision) and the vault. The document index can be rebuilt from `history.git` alone. `state_dir/cache/` (the PlantUML image cache) need not be backed up: `joedocs backup` leaves it out, and it fills again on its own. |
| Read the files elsewhere | Copy the vault one way to another directory or machine on a schedule, for example `rsync -a --delete <home>/ <copy>/JoeDocs/`, and read it with any Markdown tool. Edit through JoeDocs, not in the vault: JoeDocs refuses to overwrite files changed behind its back (see [Keeping the vault to JoeDocs](#keeping-the-vault-to-joedocs)). |

### Skills

The server serves the JoeDocs skills to every connected agent (0.7.4), through `list_skills` and `get_skill`: the ones built into the binary, the same release as the server. Claude Code, Codex, OpenCode and Antigravity follow them ([the route per host](skills/README.md#the-route-per-host)). A server admin can replace one or add their own in an override directory, `skills.dir` (see [configuration](configuration.md#keys)): each `<dir>/<name>/SKILL.md` replaces the built-in skill of that name, or adds a skill. Every agent that connects reads an override as instructions, so keep the directory like other configuration:

- **Outside the store.** Not inside `storage.home` or `storage.state_dir`: `serve` refuses such a directory. `/etc/joedocs/skills` beside `/etc/joedocs/config.toml` is a good place.
- **Owned by the server's admin, not the service account,** where you can: the service account needs only to read it. Users other than its owner must not be able to write it, or any folder or file in it: `chmod -R go-w <dir>`.
- **No symbolic links** anywhere in it, and nothing more than 16 levels down.

Every entry is checked, hidden ones (names starting with `.`, such as a `.git` folder) included: a fault anywhere refuses the whole set.

It is read at start: run `joedocs check` on the server as the service account, with the service's config file (it lists every fault that would stop `serve`), then restart the service.

### Keeping the vault to JoeDocs

JoeDocs keeps every revision in its history and checks each vault file against it before it writes. A file changed by hand, by a sync tool or by another program stops every write to its document with `integrity` until `joedocs check` resolves it, and nothing is overwritten. Keep the vault writable by the server's own account alone:

- **The server's account owns the vault.** With systemd, the unit runs as the account that installed it (`joedocs systemd install`), with the usual `UMask=0022`. With `brew services`, it is your own account. In Docker, it is the image's user (uid 10001), or your own with `--user`, as [docker.md](docker.md) shows.
- **Nothing else writes to it.** Leave the group and other users without write access: `chmod -R go-w <home>` as the server's account. From 0.7.3 `joedocs check` warns about every vault directory and file the group or others may write (on Linux and macOS), listing ten and the count, and counts each as a problem (exit `1`).
- **Read it with other tools read-only.** Obsidian, an editor or a script reads the vault through another account with read access, or reads a copy (`rsync -a --delete <home>/ <copy>/`, as above). People change documents through the web interface (from 0.7.3 it edits them) and agents through MCP.
- **If `integrity` stops a write,** `joedocs check` names the file and gives the `git` command that brings back the committed version; to keep the hand edit, copy it aside, restore the file, then send the text through JoeDocs.

### Encrypting off-site backups

A backup archive holds API key hashes, users' password hashes and their authenticator (TOTP) secrets, stored as they are. Encrypt every copy kept off the server, with [age](https://age-encryption.org) 1.3.0 or later and a post-quantum key, or with a passphrase. A copy encrypted to a classical public key (an age X25519 key, an SSH key, or a GnuPG RSA or ECC key) could be decrypted later by a quantum computer.

**A post-quantum key.** Make the key once, on a machine you trust, and keep the key file away from the server and the backups. Its recipient (the public half, starting `age1pq1`) is safe to copy to the server:

```bash
age-keygen -pq -o joedocs-backup-key.txt      # age 1.3.x; from 1.4.0, plain age-keygen makes a post-quantum key
age-keygen -y joedocs-backup-key.txt > joedocs-backup-recipient.txt
```

On the server, write the backup, encrypt it to the recipient, and delete the unencrypted file:

```bash
f=~/joedocs-$(date +%F).tgz
joedocs backup "$f"
age -R joedocs-backup-recipient.txt -o "$f.age" "$f" && rm "$f"
```

To restore, decrypt it with the key file first, then restore the `.tgz` as above:

```bash
age -d -i joedocs-backup-key.txt -o joedocs-2026-12-09.tgz joedocs-2026-12-09.tgz.age
```

**A passphrase.** `age -p -o "$f.age" "$f"` asks for a passphrase at the terminal, or offers to make a strong one. age's guidance is that passphrase-encrypted files are already post-quantum. It needs a terminal, so it does not suit scheduled backups.

**Copies made with classical keys.** age 1.4.0 and later warn when a file is encrypted to a classical key. Re-encrypt those copies to a post-quantum key, then delete the old ones:

```bash
age -d -i old-key.txt joedocs-2026-11-22.tgz.age | age -R joedocs-backup-recipient.txt -o joedocs-2026-11-22.tgz.pq.age
```

A copy someone else already holds stays at risk: re-encrypting your own copy does not protect theirs.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| `403 Forbidden` | The `Host` the client used is not in `server.allowed_hosts` (or its `Origin` is not in `server.allowed_origins`). Add it and restart. |
| `401 Unauthorized` | The token is wrong, rotated or revoked. Check with `joedocs key list`. |
| Signing in says "sign-in is locked" | Five failed sign-ins lock the user name (or admin token) for 15 minutes. Wait, or run `joedocs user unlock NAME` on the server. |
| `joedocs auth login` says "sign in once at a terminal" | The first sign-in on a machine asks for the password, which needs a terminal; scripts then renew with `joedocs auth login --code CODE`. |
| A command says "this device's sign-in has ended" | The device was revoked, or unused for `admin.device_days`. Sign in again with `joedocs auth login`. |
| `/admin/` answers `401 Unauthorized` in the browser | `admin.enabled` or `admin.web_ui` is off, so `/admin/` is an unknown path, which the MCP endpoint's key check refuses. Turn both on and restart; `joedocs status` says whether the interface is on. |
| Signing in says "Signing in needs HTTPS" | The page was opened over plain HTTP from another machine. Use `https://` through `tailscale serve` or a TLS proxy (section 6b). |
| Signing in says the form was "not sent from this site" | The proxy changes the `Host` header. Pass it through, or add the public origin to `server.allowed_origins` (section 6b). |
| `Failed to connect to bus` from `systemctl --user` | Not a real login session (for example after `su`). Log in over SSH as that user. |
| The service stops at logout | Enable lingering: `sudo loginctl enable-linger "$USER"`. |
| Exit code `78` on start | A configuration error; the message names the file, variable or key. `joedocs config show` shows every value and its source. |
| `integrity` errors from tools | A vault file was edited outside JoeDocs. `joedocs check` lists it and gives the git command that discards the change. |
