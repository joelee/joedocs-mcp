# Reference

The command line, the MCP tools, the search syntax, the front matter and the error codes. These are the stable interfaces that the version number covers (see `AGENTS.md`). Configuration keys are in [configuration.md](configuration.md), and setting up a server is in [deployment.md](deployment.md).

## Command line

```text
joedocs [--config PATH] [--log-level LEVEL] [--server URL] [--user NAME] <COMMAND>
```

| Command | What it does |
| --- | --- |
| `init` | Create the vault, the state directory, the database and the history. Safe to rerun. |
| `serve` | Run the MCP server on `server.bind` until Ctrl-C or SIGTERM. Rebuilds the index first if it is behind the history, and marks any `INDEX.md` left from before 0.6.0 as [no longer maintained](#indexmd). It prints the MCP endpoint, then the admin API when `admin.enabled`, then `JoeDocs web interface: http://<bind>/admin/` when `admin.web_ui` is also on. |
| `project add NAME --key KEY [--title TITLE]` | Register a project. `NAME` is a slug (its folder); `KEY` is 1 to 10 upper-case letters and digits, the prefix of its document IDs (`JD` gives `JD-42`). Neither can change later. |
| `project list` | List projects. |
| `project title NAME TITLE` | Change a project's title (0.6.2), with the same rules as `--title` above. It is a database change only, recorded in the audit log when made through the admin API or the web interface, and no history commit; the name and key never change. |
| `key create NAME [--grant PROJECT:PERMISSION]...` | Create an API key and print its token once, alone on the last line. `PERMISSION` is `read` or `write`. `NAME` is recorded as the author of every change made with the key. |
| `key list` | List keys and their grants (never the tokens). |
| `key grant NAME PROJECT:PERMISSION...` | Add grants to a key, or change their permission. |
| `key ungrant NAME PROJECT...` | Remove a key's grants on these projects, all or nothing, and print its remaining grants. Refuses (exit `65`, changing nothing) an unknown or revoked key, an unknown project, and a project the key has no grant on. The key stays active, even with no grants left; its next MCP request no longer reaches those projects. |
| `key rotate NAME` | Print a new token for a key, alone on the last line. The old token stops working at once; the key keeps its name and grants. |
| `key revoke NAME` | Revoke a key immediately and for good. |
| `archive list [-p\|--project NAME] [-t\|--type TYPE]` | List archived documents, most recently archived first, of one project or type (an unknown type exits `65`). |
| `archive restore DOCUMENT_ID` | Bring an archived document back as it was before it was archived. |
| `document convert DOCUMENT_ID` | Make a single-file document multi-file: its file moves from `<type>/<Title>.md` to `<type>/<Title>/<Title>.md` as one revision (action `convert`), keeping its ID, history (`git log --follow` follows it), front matter and body. Its file list, `get --archive --version N`, the main file's history and folder diffs cover the revisions before the conversion too. Refuses a document that is already multi-file. |
| `document move-file DOCUMENT_ID FILE --to TARGET_ID [--as NEW_FILE]` | Move a file of a multi-file document to another multi-file document, under the same path or `NEW_FILE`, in one commit that raises both documents' revisions (action `move_file`). The file's front matter then names the target. Refuses a single-file target, the same document, the main file, and a path taken in the target. |
| `document restore-file DOCUMENT_ID FILE --version N` | Bring back one file of a multi-file document as it was at document revision `N` (`FILE` is its path then), as one revision (action `restore_file`): its content then, at its path then, whether it has since changed, been renamed or been archived. Refuses a file already as it was, a path another file now holds, and a path where a file the index does not know is. |
| `backup FILE.tgz` | Write a backup of the vault, the database and the history to `FILE.tgz` (see [Backups](#backups)). Safe while `serve` runs: writes wait for the snapshot, which takes the write lock only while copying. Refuses an existing `FILE`. The file is created with mode `0600` because it holds API key hashes. |
| `backup --restore [--state-dir PATH] [--content-dir PATH] FILE.tgz` | Restore a backup into a state directory and a vault that are empty or do not exist yet (by default the configured `storage.state_dir` and `storage.home`). Refuses an unknown archive format, a database schema newer than this build, and any entry that is not a regular file or directory under `state/` or `content/` (absolute paths, `..`, links, devices), and a damaged or truncated archive (its gzip checksum or length does not match). Then it opens the restored store, which migrates an older database; if extracting, opening or migrating fails, it removes what it extracted, so the targets are empty (or absent) again and the restore can be retried. Then it runs `check` (a restore whose `check` finds problems keeps its data and exits `1`), and prints the `[storage]` settings to use when it restored elsewhere. Run it with the service stopped. |
| `agents` | Print an AGENTS.md-style guide for AI agents that maintain this server: what is safe to run, what needs the operator's approval, what never to do, how to upgrade and troubleshoot. It is filled in with this installation's version, config file, vault and state paths, listen address and systemd unit, and whether the admin web interface is on, and never contains a secret. For example, `joedocs agents > AGENTS.md` in the directory an agent works from. |
| `status` | Show where the service runs and what the store holds, without secrets: the version, host name and config file; `server.bind` and whether `GET /health` answers there; the systemd user and system unit state with its `MainPID`; the vault and state directory with their sizes and file counts, and the database and history sizes; the history head and last change; whether the index is current; API key counts; live and archived documents per project; and whether the [admin web interface](#admin-web-interface) is on (`web_ui_enabled` in the JSON of `GET /admin/v1/status`). Changes nothing, and works with the service stopped. |
| `user create NAME` | Create a user, who signs in to the admin API and the web interface with a password and a TOTP code. `NAME` is a slug, never renamed or reused. Prints a one-time password, valid for 72 hours, alone on the last line (`XXXXX-XXXXX-XXXXX-XXXXX`): at the first sign-in the user sets up an authenticator and chooses their own password. Every user is an admin in 0.5.1. |
| `user list` | List users: `NAME`, `STATE` (`setup-pending until T`, `setup-expired`, `active`, `sign-in locked until T`, `disabled`, `removed T`), `TOTP` (when the authenticator was set up, or `-`), `LAST LOGIN`, `DEVICES` and `CREATED`. Never a secret. |
| `user disable NAME`, `user enable NAME` | Disable a user (sign-in is refused, and their sessions and devices end at once), or enable them again (they sign in again). |
| `user unlock NAME` | Clear the sign-in lock on a name after five failed attempts. |
| `user reset-password NAME` | Give a user a new one-time password, printed alone on the last line; their authenticator is kept, and their sessions and devices end. |
| `user reset-totp NAME` | Clear a user's authenticator and give them a new one-time password: the next sign-in sets up a new authenticator, as for a new user. Their sessions and devices end. |
| `user remove NAME` | Remove a user for good: sessions and devices end, the audit rows stay, and the name is never reused. Runs on the server only. |
| `auth login [--code CODE] [--device NAME]` | Sign in to the server's admin API as `--user NAME` (or `client.user`, or the only user signed in on this machine). The first time on a machine it asks for the password (not echoed) and a code, and keeps a device credential for this machine (named `--device`, or the host name); at the very first sign-in it asks for a new password twice, then shows the TOTP secret, its URI and a QR code and asks for a code from the new authenticator, so the code is typed last. After that it needs only a code (`--code`, or asked). Without a terminal it needs a device already stored and `--code`, and exits `77` otherwise. With no server configured, at a terminal, it asks for the server's URL first, as `login` does. A password is never read from an argument, the environment or a file. |
| `auth logout [--forget-device]` | End the session; with `--forget-device`, also revoke this machine's device credential and forget it. The device is forgotten only once the server has revoked it (or says it is no longer valid): an expired session is renewed with a code first, and without a terminal, or when the server refuses or fails, the command exits non-zero and the device stays. |
| `auth status` | Show the server, user, device and session expiry. |
| `auth password` | Change your password: asks for the current one, a code, and the new one twice. Your other devices and sessions end. |
| `auth devices`, `auth devices revoke NAME` | List your devices, or revoke one (its sessions end at once). |
| `admin-token create NAME` | **Deprecated** (use users). Create an admin token for the remote admin API, with a new TOTP secret. Prints the secret in base32 (type it into Google Authenticator or another TOTP app) and the `otpauth://totp/JoeDocs:NAME?...` URI (pipe it to `qrencode -t ansiutf8` for a QR code), then the token alone on the last line, `jda_<12 hex id>_<64 hex secret>`. Both are shown once. Run it on the server only: no remote call can create, list or revoke admin tokens. |
| `admin-token list` | List admin tokens: name, creation, last use, and whether each is active, locked after failed logins, or revoked. Never the secrets. |
| `admin-token revoke NAME` | Revoke an admin token and end every session it opened, immediately and for good. |
| `get DOCUMENT_ID [--version N] [--content-only \| --front-matter-only] [-f PATH] [-P\|--part FILE \| --archive OUT.tgz]` | Print a document as `get_document` returns it: the front matter block and the body. `--content-only` prints only the body (what `update_document` takes as `content`); `--front-matter-only` prints only the front matter YAML, without the `---` lines, so it can be piped to a YAML tool. `--version N` prints an earlier revision. `-f`/`--file PATH` writes the same text to the output file `PATH`, replacing it, instead of printing it (a file of a multi-file document is `-P`/`--part`, below): through a new, randomly named temporary file in the same directory, so a file or link already there is never followed, and keeping `PATH`'s mode (a new file is `0600`). A write that fails names the path (`cannot write PATH: ...`) and exits `74`. An archived document fails with exit `65`; `archive restore` brings it back. For a multi-file document, `get` prints the main file and then, under `--- Other files of JD-42 ---`, a table of its other files (path, revision, updated); `--content-only`, `--front-matter-only` and `-f` act on the main file alone. `-P`/`--part FILE` prints one of its files instead (by its path in the folder, with the same modifiers, `--version` and `-f`). `--archive OUT.tgz` writes every file of the document (at `--version N`, or the latest) to a gzip tar with paths relative to its folder, replacing `OUT.tgz` the way `-f` replaces a file; it cannot be combined with `-f`, `--part` or the modifiers. `--part` and `--archive` on a single-file document exit `65`. |
| `list -p\|--project NAME [-t\|--type TYPE] [-s\|--status STATUS] [--sort ORDER] [--start N] [-n\|--limit N] [-j\|--json]` | List a project's live documents, without content, as `list_documents` does: a table of `ID`, `TYPE`, `STATUS`, `REV`, `FILES` (the other files of a multi-file document, `-` for a single file), `UPDATED` and `TITLE`. `ORDER` is `updated-desc` (the default), `updated-asc`, `created-desc`, `created-asc` or `title`. `--limit` is 1 to 1000 (default 200); when more documents match, a last line reads `Showing 1-200 of 512; next page: --start 201`. No match prints `No documents.` `-j`/`--json` prints the `list_documents` result as pretty JSON instead, the same locally and remotely. Control characters in the table's text are printed as escapes (`\n`, `\t`, `\u{1b}`). An unknown project, type or status, or a bad start or limit, exits `65`. |
| `search [QUERY...] [-p\|--project NAME] [-t\|--type TYPE] [-s\|--status STATUS] [-F\|--filter KEY=VALUE]... [--filters JSON] [-d\|--document DOCUMENT_ID] [--start N] [-n\|--limit N] [-j\|--json]` | Search live documents and their files as `search_documents` does, in every project (or only `--project`). `QUERY` uses the [search syntax](#search) (the words are joined with spaces); leave it out to search by front matter only. Put options first, and `--` before words that start with `-`, which would otherwise be read as options: `joedocs search -p joedocs -- cache -redis`. `--status S` is short for `--filter status=S`; each `--filter KEY=VALUE` requires that key to equal that text, and `--filters` takes a JSON object with the operators of `search_documents` (use it for numbers, booleans and ranges); they are merged, and a key given twice, `--filter` without `=`, or `--filters` that is not a JSON object exits `65`. Filters test the matched file's own front matter. `--document` searches one document's files. Prints a table of `ID`, `FILE` (the matched file of a multi-file document, `-` for a main file), `TYPE`, `STATUS`, `UPDATED` and `TITLE`, each hit followed by its snippet, indented, with matches between `«` and `»`; then the paging line as for `list`, or `No matches.` `--limit` is 1 to 200 (default 20). `-j`/`--json` prints the `search_documents` result. |
| `history DOCUMENT_ID [-P\|--part FILE] [--start N] [-n\|--limit N] [-j\|--json]` | List a document's revisions, newest first, as `get_document_history` does: a table of `REV`, `TIME`, `ACTION`, `AUTHOR`, `CLIENT` and `SUMMARY`, then the paging line as for `list`. `--part FILE` lists only the revisions that changed that file of a multi-file document, following its renames. `--limit` is 1 to 1000 (default 50). `-j`/`--json` prints the `get_document_history` result. An unknown or archived document exits `65`. |
| `diff DOCUMENT_ID --from N [--to M] [--context N] [-P\|--part FILE] [-j\|--json]` | Print the unified diff from revision `N` to `M` (default: the latest), as `diff_document` does: the whole file, front matter included, or for a multi-file document every file that changed, each headed by its path; `--part FILE` diffs one file (its path at `M`). `--context` is 0 to 100 lines (default 3). When nothing changed it prints `No changes between revisions N and M.` `-j`/`--json` prints the `diff_document` result. A revision that does not exist, or an unknown or archived document, exits `65`. |
| `audit [--since TIME] [--until TIME] [-k\|--key NAME] [--tool TOOL] [-d\|--document DOCUMENT_ID] [--outcome OUTCOME] [--start N] [-n\|--limit N] [-j\|--json]` | Read the audit log, newest first: one row for every MCP call that changes (or tries to change) a document, and for every admin API call, except a web interface star that was set (private to its user; a refused star request is audited). MCP reads are not audited, and neither are commands run on the server's command line. A table of `TIME`, `KEY` (the API key or admin token), `CLIENT`, `TOOL` (`admin:<operation>` for the admin API), `DOCUMENT` (`-` for none) and `OUTCOME` (`ok` or an error code), then the paging line as for `list`, or `No audit entries.` `TIME` is a UTC date (`2026-11-10`, its midnight) or time (`2026-11-10T14:00:00Z`); `--since` is inclusive and `--until` exclusive. `--tool` matches one tool, or with a trailing `*` every tool that starts with the rest (`admin:*`), matching case. `--limit` is 1 to 1000 (default 50). `-j`/`--json` prints `{"items": [{"at", "key_id", "key_name", "client", "tool", "document_id"?, "outcome", "user"?}], "total", "next_start"}`; `user` names the signed-in user of an admin call (0.5.1), whose name is also its `key_name`. A bad time, document ID, start or limit exits `65`. |
| `reindex` | Rebuild the document index and search from the history, and mark any `INDEX.md` left from before 0.6.0 as [no longer maintained](#indexmd). Safe to rerun; projects and keys are kept. Refuses, and changes nothing, when a history commit carries a `JoeDocs-` trailer or a `JoeDocs-Action` this version does not know (a newer JoeDocs wrote it): use that newer JoeDocs, or restore a backup taken before it. |
| `check` | Report drift between the vault, the history and the index, and history commits a newer JoeDocs wrote (which `reindex` refuses), and say how to resolve it. Changes no document, index or `INDEX.md` (opening the store may add the `INDEX.md` rule to the history's `info/exclude` once). |
| `systemd install [--system --run-as USER] [--dry-run]` | Write a systemd unit that runs `serve` with the configuration in effect, then enable and (re)start it. Linux only; see [deployment.md](deployment.md#linux-systemd). |
| `systemd remove [--system] [--dry-run]` | Stop, disable and delete the unit. |
| `config show` | Show the effective configuration and where each value came from. |
| `config paths` | List the config file search order and which file was selected. |
| `login [--code CODE]` | **Deprecated** (use `auth login`). With a server configured (`client.server` or `--server URL`): log in to its admin API with `JOEDOCS_ADMIN_TOKEN` and a 6-digit code from your authenticator (asked for when `--code` is left out), and keep the session for later commands (see [Client mode](#client-mode)). With no server configured, at a terminal, it asks for the server's URL first and saves it as `client.server`. |
| `logout` | **Deprecated** (use `auth logout`). End the admin session with the server and forget it. |

The tables of `list`, `search`, `history`, `diff` and `audit` are for people; scripts should use `-j`/`--json`, which prints the same JSON the [admin API](#admin-api) returns. Short options mean the same on every command that has them: `-p` project, `-t` type, `-s` status, `-d` document, `-k` key, `-F` filter, `-n` limit, `-P` part (a file of a multi-file document), `-j` JSON.

Without a server configured, every command works on the local store, so run admin commands on the server, as the account that runs `serve`. With one, they run on that server (see [Client mode](#client-mode)).

### Client mode

When `client.server` is set, or `--server URL` is given, `project`, `key`, `archive`, `document`, `check`, `reindex`, `status`, `get`, `list`, `search`, `history`, `diff`, `audit` and `backup FILE` run on that server through its [admin API](#admin-api). They print the same output and exit with the same codes as on the server; `status` adds the server URL and the session's expiry, and `backup` downloads the archive to `FILE` (mode `0600`). `init`, `serve`, `systemd`, `admin-token`, `agents` and `backup --restore` run only on the server and exit `65` with a server configured; `config` always describes this machine.

- `joedocs login` with no server configured, when standard input and standard error are terminals, asks for the server's URL (`Server URL (for example https://docs.example.ts.net): `). It checks the URL as below and that `GET <URL>/health` answers `ok` without a redirect, asks again up to three times in all, and otherwise exits `65` without saving. The URL is saved as `client.server` in the config file in use, or else `$XDG_CONFIG_HOME/joedocs/config.toml` (when `XDG_CONFIG_HOME` is absolute) or `~/.config/joedocs/config.toml`; comments and other settings in that file are kept, a new file is `0600` and missing directories `0700`. It prints `Saved client.server in <file>.` and goes on to log in. Without a terminal it exits `65`, and `--server URL` is used for that run only, never saved. The admin token is never asked for or saved.
- **Which credential.** `joedocs login` and `logout` use the admin token. Every other remote command uses the user `--user` (or `client.user`) when set, else `JOEDOCS_ADMIN_TOKEN` when set, else the only user with a device stored for this server; with none of these it exits `77` and says to run `joedocs auth login --user NAME`. Remote `user` commands need a user: an admin token gets `403 user_required` (exit `77`).
- **Users.** `joedocs auth login` keeps a device credential (`jdd_...`) and its current session (`jdu_...`) per server URL and user in `$XDG_STATE_HOME/joedocs/devices.toml`, or `~/.local/state/joedocs/devices.toml` (file `0600`, directory `0700`). Every call sends both. When the session has expired, at a terminal, a command asks for a code and renews it with the device; a device the server no longer accepts (`401 device_invalid`: revoked, or unused for `admin.device_days`) is forgotten, and at a terminal the full sign-in runs again; without one the command exits `77`.
- `joedocs login` (deprecated) opens a session with the admin token from `JOEDOCS_ADMIN_TOKEN` and a TOTP code. The session lasts `admin.session_hours` (8 by default) and is kept in `$XDG_STATE_HOME/joedocs/sessions.toml`, or `~/.local/state/joedocs/sessions.toml` (file `0600`, directory `0700`), one entry per server URL. Every call sends both the token and the session, so the file alone is not enough to act.
- When a session has expired, or there is none, and standard input and standard error are terminals, a command asks for a new code (`Session expired. Code for <server>: `), logs in, and runs once more. The server checks the session before it runs anything, so a change is never applied twice. A wrong code is asked for again, up to three times in all. Without a terminal (scripts, agents, CI) the command exits `77` and says to run `joedocs login`.
- Refused credentials, a missing `JOEDOCS_ADMIN_TOKEN` when the token is used, refused codes, or a name or token locked after five failed attempts exit `77` without running the command; a server that cannot be reached, or one too busy checking sign-ins (`429 busy`), exits `69`.
- `client.server` must be `https://` (rustls with the operating system's root certificates), or `http://` to `localhost`, `127.0.0.1` or `[::1]`.
- The client never follows a redirect: a `3xx` reply exits `70` and names its `Location`, so set `client.server` to the final URL. It gives up when the server sends nothing for 60 seconds (exit `69`), however long a download that keeps arriving takes, and removes a partial download.
- A command whose route the server does not have (a server running an older JoeDocs answers `404` with `no such admin API route`) exits `65` and says to upgrade the server.
- A reply that is not what the admin API sends (an HTML page from a proxy, or JSON of the wrong shape) exits `70` before anything is printed or a file is replaced. A backup download that is not `application/gzip`, or has no readable manifest, is removed.
- Logs name the command only, never its arguments, so a `--code` never appears in them.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success. |
| `1` | `check` found problems. |
| `2` | Usage error (unknown command or flag). |
| `65` | Invalid request: a bad name, an unknown project or key, or a store that is not initialised. |
| `69` | `serve` cannot listen, `systemctl` cannot be run, or the `client.server` cannot be reached or is too busy checking sign-ins (`429 busy`). |
| `70` | Database, history or vault fault, or an admin API reply the client does not understand (including a redirect). |
| `74` | Output error. |
| `77` | The admin API refused the credentials: no `JOEDOCS_ADMIN_TOKEN` or stored device, a wrong password or code, a locked name or token, a device no longer accepted, an admin token on a user-only route (`user_required`), TOTP setup or a sign-in that needs a terminal, or no valid session where no code can be asked for (run `joedocs auth login`). |
| `78` | Configuration error, naming the file, variable or key. |

## MCP tools

The server speaks MCP Streamable HTTP on `/mcp`, with `Authorization: Bearer jd_...`. `GET /health` answers `ok` without authentication.

Every tool returns structured JSON. A tool takes only the parameters listed; an unknown one is an error, so typos fail instead of being ignored. Documents are named by ID (`JD-42`, any case); projects by name.

### Reading

| Tool | Parameters | Returns |
| --- | --- | --- |
| `list_projects` | none | The projects this key can use, with `permission`, document count and `revision` (of the project's own files, 0 before either exists; 0.6.2), plus the allowed `types`, `statuses`, `default_type` and `default_status`. Call it first. |
| `get_project` | `project`, `version` (a project revision; omit for the latest) | The project's `name`, `key`, `title`, `permission`, `documents` and `revision`, the `updated` time and `updated_by` key of that revision (left out at revision 0), and its [own files](#project-files) at that revision: `agents_md` (`AGENTS.md`, instructions for agents) and `about_md` (`ABOUT.md`), each left out when it did not exist then. A `version` past the latest is refused (`field: version`). Needs `read` (0.6.2). |
| `list_documents` | `project` (a name; several, as a list or names joined by commas; or `"*"` for every project the key can read), `type` (default `all`), `status`, `limit` (1 to 1000, default 200), `start` (default 1), `sort` (`updated_desc` (default), `updated_asc`, `created_desc`, `created_asc`, `title`) | Metadata only: `items` (each with its `project`), `total`, `next_start`. Several projects are listed as one, ties in the order broken by project, then number. Every named project must be one the key can read, or the call fails naming it (`not_found` or `permission_denied`); `"*"` never lists another project, and gives an empty list to a key with no grant. `"*"` with names, or no name, is `invalid_argument`. |
| `search_documents` | `project` (a name, or `"*"` for every project the key can read), `type` (default `all`), `query`, `filters`, `limit` (1 to 200, default 20), `start`, `document_id` (only that document's files) | `items` with metadata, `score` and `snippet`, and `file` for a hit on a file of a multi-file document, best first; `total`, `next_start`. See [Search](#search). |
| `get_document` | `document_id`, `version` (omit for the latest), `file` (a file of a multi-file document; omit for the main file) | `markdown` (front matter and body), `document` (metadata) and `revision`. For a multi-file document also `files` (its other files at that revision) and, when `file` was given, `file`. Every document object in the tools' results (here, and in `list_documents`, `search_documents`, `get_document_history` and `diff_document`, the CLI's `--json` and the admin API) has `multifile`, `true` or `false` (0.6.1; before, a single-file document left it out), and a multi-file one also `files`, the number of its other files. |
| `list_document_files` | `document_id`, `version` (omit for the latest) | `document_id`, `revision` and `files`: the main file first, then the other files by path, each with `file`, `main`, `revision` (the document revision at which it last changed) and `updated`. |
| `get_document_history` | `document_id`, `limit` (1 to 1000, default 50), `start`, `file` (a file of a multi-file document) | Revisions newest first: number, action, author key, client, summary and time. With `file`, only the revisions that changed that file, following it back through its renames to its creation, each with `file`, its path then; an archived file's history can still be read. Naming the main file lists the revisions that changed it. |
| `diff_document` | `document_id`, `from`, `to` (omit for the latest), `context` (0 to 100, default 3), `file` (a file of a multi-file document, by its path at `to`) | A unified diff of the whole file, front matter included, and `changed`. For a multi-file document, `files` lists the files covered and `diff` holds one diff per changed file, each headed `--- JD-1 revision N: <file>`; a file that exists at only one of the revisions shows as wholly added or removed. With `file`, only that file, followed through its renames between the two revisions. |

### Writing

Every change is one new revision and one git commit. `update_document`, `edit_document` and `change_document_front_matter` refuse a call that would change nothing with `invalid_argument`, and write nothing. `rename_document` and `move_document` likewise refuse the current title or type, and `restore_document_version` refuses the latest revision. Restoring an earlier revision whose content equals the latest still writes a revision. `summary`, where accepted, becomes the commit message. `expected_revision` is the revision you last read: the change is refused with `conflict` if the document has moved on since. It is required by `update_document` and optional elsewhere.

For a multi-file document, `update_document`, `edit_document`, `append_to_document` and `change_document_front_matter` take `file` to change one file instead of the main file, and `rename_document` takes `file` and `new_file` (instead of `title`) to rename or move a file within the document. A change to one file, the main file's content and front matter included, is refused with `conflict` only when that file changed after `expected_revision`, or `expected_revision` is ahead of the document, so agents changing different files of a document do not get in each other's way; the error then also gives `file` and `file_revision`. Renaming, moving, restoring and archiving the whole document still need the current revision.

| Tool | Parameters | Effect |
| --- | --- | --- |
| `new_document` | `project`, `title`, `content` (the body), `type`, `status`, `front_matter` (custom keys, `tags`, `aliases`), `summary`, `multifile` (default `false`) | Creates revision 1 and returns the new ID and path. With `multifile: true` the document is a folder (see [Multi-file documents](#multi-file-documents)). |
| `new_document_file` | `document_id`, `file` (its path in the folder, e.g. `backlog/item-1`, with or without `.md`), `content`, `front_matter`, `expected_revision`, `summary` | Adds a file as one new revision and returns the revision, `path` and `file`. Refused with `conflict` only when `expected_revision` is ahead of the document, since no existing file changes. On a single-file document it first makes it multi-file, as `joedocs document convert` does: once every check has passed (against the document as it would be after the conversion, so a refusal changes nothing), it writes the `convert` revision and then the `create_file` revision, under one write lock, and returns the second. |
| `update_document` | `document_id`, `content`, `expected_revision`, `front_matter`, `summary` | Replaces the body; `front_matter` keys are set as in `change_document_front_matter`. Refused (`field: content`) if neither the body nor the front matter would change. |
| `edit_document` | `document_id`, `edits` (1 to 64 of `{old, new}`), `expected_revision`, `summary` | Exact replacements in the body, in order. Each `old` must occur exactly once; if any edit fails, nothing changes and the error names it. Refused (`field: edits`) if the edits leave the body as it was. |
| `append_to_document` | `document_id`, `content`, `expected_revision`, `summary` | Adds Markdown to the end of the body, after a blank line. |
| `change_document_front_matter` | `document_id`, `set` (object), `remove` (list of keys), `expected_revision` | Sets and removes front matter keys without touching the body. Refused (`field: front_matter`) if the keys already have these values, or a removed key is not set. |
| `rename_document` | `document_id`, `title`, `expected_revision`, `rewrite_links`; or `document_id`, `file`, `new_file`, `expected_revision` | Changes the title and the file name; the old title is added to `aliases`. With `rewrite_links: true` (default `false`), the wiki links and embeds to the old title (`[[Old]]`, `[[Old\|label]]`, `[[Old#heading]]`, `![[Old]]`) in every other live document of the project, all of its files, are rewritten to the new title in the same commit, keeping their heading and label; links in code spans and code blocks, and links that resolve to another document, are left alone. Each rewritten document gets one revision (action `relink`), and the result adds `relinked`, a list of `{document_id, revision}` (empty when no link was found). All or nothing: a rewritten file over `server.max_document_bytes` is `invalid_argument` (field `rewrite_links`) and a hand-edited file of a linking document is `integrity` (naming that document), and nothing is written. With `file` and `new_file`, renames or moves that file within its multi-file document; `rewrite_links` is then `invalid_argument`. |
| `write_document_files` | `document_id`, `files` (each `{file, content, front_matter}`), `expected_revision`, `summary` | Creates or replaces several files in one revision and one commit. All or nothing: every path, limit, size and conflict is checked first. An existing file's `front_matter` keys are merged as in `update_document`; a file given with the content and front matter it already has is left alone, and a call that changes nothing is refused (`field: files`). Returns the revision and the files written, each with `file`, `path` and `created`. The main file is changed with the other tools. On a single-file document it first makes it multi-file, as `new_document_file` does: once every entry has passed its checks, the `convert` revision and then the `write_files` revision, under one write lock; a refusal converts nothing. |
| `update_project` | `project`, `file` (`AGENTS` or `ABOUT`), `content` (the whole file, stored as given), `expected_revision` (the project revision you last read, 0 before either file exists), `summary` | Writes one of the project's [own files](#project-files) as one new project revision and one commit; returns `project`, `file`, `revision` and `updated`. Refused with `conflict` (with `project` and `current_revision`) when the revision is stale, `invalid_argument` for another `file`, empty content (the files cannot be removed) or unchanged content, `too_large` over `server.max_document_bytes`, and `integrity` (with `project` and `path`) when the file was changed by hand. Needs `write`. Every change to `AGENTS.md` raises a notice in the web interface until a user marks it reviewed (0.6.2). |
| `move_document` | `document_id`, `type`, `expected_revision` | Changes the type (folder). The ID, title and content stay the same. |
| `restore_document_version` | `document_id`, `version`, `expected_revision`, `summary` | Makes an earlier revision's body, status, tags and custom keys the new latest revision. Title, type and aliases stay current. |
| `archive_document` | `document_id`, `reason` | Removes the document from the vault, lists and search. An administrator can bring it back with `joedocs archive restore`. |
| `archive_document_file` | `document_id` (a multi-file document), `file`, `expected_revision`, `reason` | Removes one file (not the main file) from the vault, the file list and search, as one new revision. Its history stays readable. Refused with `conflict` if the file changed after `expected_revision`. |

### Errors

A failed tool call is a result with `isError: true` and `structuredContent.error = {code, message, ...}`:

| Code | Meaning |
| --- | --- |
| `invalid_argument` | A parameter is wrong; `field` names it. |
| `not_found` | No such project or document, or the key has no grant on it (the two look the same, so nothing leaks). |
| `archived` | The document is archived. |
| `already_exists` | The name or title is taken. |
| `conflict` | `expected_revision` is stale; `current_revision` says what to read and merge. For a file of a multi-file document, `file` and `file_revision` say which file changed and when; for a project's own files (`update_project`), `project` names it. |
| `integrity` | The file was changed outside JoeDocs, so JoeDocs refuses to overwrite it. `joedocs check` explains how to resolve it. |
| `too_large` | The document is over `server.max_document_bytes`. |
| `permission_denied` | The key can only read this project. |
| `internal` | A server fault; details are in the server log, not the result. |

## Admin API

With `[admin] enabled = true`, `joedocs serve` also serves a JSON API under `/admin/v1/`, the one client mode uses. It is never part of the MCP endpoint, and when `admin.enabled` is off every `/admin/v1/` path answers `404`. Requests must pass the `server.allowed_hosts` check, and requests with an `Origin` outside `server.allowed_origins` get `403`.

Every request but the two sign-in routes carries `Authorization: Bearer` and a credential: a user's device credential (`jdd_...`, from `auth/login`), or a deprecated admin token (`jda_...`, from `joedocs admin-token create`). Every route but sign-in and `POST /admin/v1/session` also carries `JoeDocs-Session:` and a session of that same credential (`jdu_...` for a device, `jds_...` for a token). Each request, refused or not, writes one row to the audit log with the tool `admin:<operation>` (`admin:unknown` for a path or method that is not a route), naming the user (`user_id`, `user_name`) for a user's call, and never a password, token, session, ticket or code; a refused sign-in names the user only when the name is an existing user's. Request bodies are limited to 64 KiB.

Replies to requests with an admin token carry `Deprecation: @1794441600` and `Link: <https://github.com/joelee/joedocs-mcp/blob/main/docs/upgrading.md>; rel="deprecation"` (RFC 9745). With `admin.token_login = false`, every request with an admin token is refused `401 unauthorized`.

**Users.** A sign-in sends `{"user", "password", "code", "device"}` to `POST /admin/v1/auth/login`. For a user who can sign in, it returns `{"session", "expires_at", "user", "name", "device": {"name", "credential"}}`; the device credential is shown only here, and later sessions come from `POST /admin/v1/session` with that credential and `{"code"}`. For a user with a one-time password, the reply is `{"user", "setup": {"ticket", "expires_at", "totp"}}` instead, and no session: `totp` is `{"secret", "uri"}` when an authenticator is to be set up (the password alone is enough to start that), or `null` when only a new password is due (after `reset-password`; the code is then required). `POST /admin/v1/auth/setup` with `{"ticket", "code", "password", "device"}` confirms the authenticator, sets the password and returns the session reply. A ticket lasts 10 minutes and is used once. Passwords and codes go only in request bodies.

| Route | Operation | Body or query | Reply |
| --- | --- | --- | --- |
| `POST /admin/v1/auth/login` | `auth.login` | `{"user", "password", "code"?, "device"?}`, no bearer | a session and device, or a setup ticket (above) |
| `POST /admin/v1/auth/setup` | `auth.setup` | `{"ticket", "code"?, "password", "device"?}`, no bearer | a session and device |
| `POST /admin/v1/session` | `session.create` | `{"code": "123456"}` | `{"session", "expires_at", "name"}`; with a device credential, also `"user"` |
| `DELETE /admin/v1/session` | `session.delete` | | `204` |
| `GET /admin/v1/status` | `status` | | the `joedocs status` report as JSON |
| `GET /admin/v1/me` | `me.status` | users only | `{"user", "device", "expires_at", "totp_enrolled_at", "last_login_at"}` |
| `POST /admin/v1/me/password` | `me.password` | `{"password", "code", "new_password"}`, users only | `{"output"}`; the user's other devices and sessions end |
| `GET /admin/v1/me/devices` | `devices.list` | users only | `{"output"}` |
| `POST /admin/v1/me/devices/{name}/revoke` | `devices.revoke` | users only | `{"output"}` |
| `GET /admin/v1/users` | `users.list` | users only | `{"output"}` |
| `POST /admin/v1/users` | `users.create` | `{"name"}`, users only | `{"output"}`, ending with the one-time password |
| `POST /admin/v1/users/{name}/disable`, `enable`, `unlock`, `reset-password`, `reset-totp` | `users.disable`, `users.enable`, `users.unlock`, `users.reset_password`, `users.reset_totp` | users only | `{"output"}`; the resets end with the one-time password. The last user who can sign in cannot be disabled or reset here (`400`) |
| `GET /admin/v1/projects` | `projects.list` | | `{"output"}` |
| `POST /admin/v1/projects` | `projects.add` | `{"name", "key", "title"?}` | `{"output"}` |
| `POST /admin/v1/projects/{name}/title` | `projects.title` | `{"title"}` | `{"output"}` |
| `GET /admin/v1/keys` | `keys.list` | | `{"output"}` |
| `POST /admin/v1/keys` | `keys.create` | `{"name", "grants": ["project:read"]}` | `{"output"}`, ending with the token |
| `POST /admin/v1/keys/{name}/grants` | `keys.grant` | `{"grants": [...]}` | `{"output"}` |
| `POST /admin/v1/keys/{name}/ungrant` | `keys.ungrant` | `{"projects": ["project"]}` | `{"output"}` |
| `POST /admin/v1/keys/{name}/rotate` | `keys.rotate` | | `{"output"}`, ending with the token |
| `POST /admin/v1/keys/{name}/revoke` | `keys.revoke` | | `{"output"}` |
| `GET /admin/v1/archive` | `archive.list` | `?project=NAME&type=TYPE` | `{"output"}` |
| `POST /admin/v1/archive/{id}/restore` | `archive.restore` | | `{"output"}` |
| `GET /admin/v1/audit` | `audit.list` | `?since=TIME`, `until`, `key`, `tool`, `document`, `outcome`, `start`, `limit` | `{"items", "total", "next_start"}`, as `joedocs audit --json` prints (the call itself is audited after it answers) |
| `GET /admin/v1/check` | `check` | | `{"output", "problems"}` |
| `POST /admin/v1/reindex` | `reindex` | | `{"output"}` |
| `GET /admin/v1/documents` | `documents.list` | `?project=NAME` (required), `type`, `status`, `sort` (`updated_desc`, `updated_asc`, `created_desc`, `created_asc`, `title`), `start`, `limit` | the `list_documents` result: `{"items", "total", "next_start"}` |
| `POST /admin/v1/search` | `documents.search` | `{"project"?, "type"?, "query"?, "filters"?, "document_id"?, "start"?, "limit"?}`: no `project`, or `"*"`, searches every project; other fields are refused | the `search_documents` result: `{"items", "total", "next_start"}` |
| `GET /admin/v1/documents/{id}` | `documents.get` | `?version=N`, `?part=FILE` (percent-encoded), `?archive=true` | `{"markdown"}`, with `files` (each `{file, revision, updated}`) for a multi-file document; with `part`, that file's `{"markdown"}`; with `archive=true`, the document's files as a gzip tar (`application/gzip`) |
| `GET /admin/v1/documents/{id}/history` | `documents.history` | `?file=FILE`, `start`, `limit` | the `get_document_history` result: `{"document", "revisions", "total", "next_start"}` |
| `GET /admin/v1/documents/{id}/diff` | `documents.diff` | `?from=N` (required), `to`, `context`, `file` | the `diff_document` result: `{"document_id", "from", "to", "changed", "diff", "files"?}` |
| `POST /admin/v1/documents/{id}/convert` | `document.convert` | | `{"output"}` |
| `POST /admin/v1/documents/{id}/files/move` | `document.move_file` | `{"file", "to", "as"}` (`as` optional) | `{"output"}` |
| `POST /admin/v1/documents/{id}/files/restore` | `document.restore_file` | `{"file", "version"}` | `{"output"}` |
| `GET /admin/v1/backup` | `backup` | | the backup archive (`application/gzip`), with `JoeDocs-Documents` and `JoeDocs-Skipped-Links` headers |

Query values are percent-encoded. `output` is the text the same command prints on the server, and `problems` is the number of problems `check` found (it exits `1` when that is not `0`).

Codes are TOTP (RFC 6238: SHA-1, 6 digits, 30 seconds). A code is accepted for its own step or one step either side, and each step only once per user or token. Five failed sign-ins in a row lock the user name (real or not) or the token for 15 minutes; a lock stops new sign-ins only. A name's count is forgotten 15 minutes after its last failure, the same way for every name. A real user's count is kept in the database by user ID; any other name is counted in server memory only, under a keyed hash, so what was typed as a name is never stored. A restart, or a flood of failed sign-ins with more than 100,000 made-up names, can lift an unknown name's lock early ([deployment](deployment.md)). A device's renewals have their own count. Every sign-in refusal is the same `401 unauthorized`, whatever was wrong. A session lasts `admin.session_hours`. Passwords are hashed with Argon2id (PHC strings); at most two are checked at once (a request dropped mid-check keeps its place until the check ends), and a sign-in, password change or user command that cannot get a place within 2 seconds is refused `429 busy` with `Retry-After: 1`, on the API and the web pages alike. Refusals are `{"error": {"code", "message"}}`:

| Status | `code` | Meaning |
| --- | --- | --- |
| `401` | `unauthorized` | The admin token, or the code, is not valid, or the token is revoked. |
| `401` | `no_session` | No session, or one that was ended or belongs to another token or device. |
| `401` | `device_invalid` | The device credential was revoked, or not used for `admin.device_days`: sign in again with the password. |
| `403` | `user_required` | An admin token on a route only users may use. |
| `429` | `busy` | Both password-checking places stayed taken; try again. |
| `401` | `session_expired` | The session has expired: log in again. |
| `429` | `locked` | Too many wrong codes; `Retry-After` gives the seconds until logins are accepted again. |
| `403` | `forbidden` | The `Host` or `Origin` is not allowed (checked before anything else). |
| `413` | `payload_too_large` | The request body is over 64 KiB. |
| `400` | `invalid_argument` | A bad request, such as a bad name. |
| `404` | `not_found` | No such project, key or document, or no such route. |
| `409` | `already_exists`, `conflict`, `archived` | The request conflicts with what is stored. |
| `500` | `internal` | A server fault (details are only in the server log). |

## Admin web interface

With `[admin] enabled = true` and `web_ui = true`, `joedocs serve` also serves pages for administrators under `/admin/`. With either off, the pages are not served: `/admin/` and every page under it answer as any unknown path does, `401` from the MCP endpoint's key check, as in 0.4.3 (only the admin API's own paths, `/admin/v1/...`, answer `404`, and only when `admin.enabled` is off). The pages do what the remote admin commands do:

| Page | What it does |
| --- | --- |
| Overview (`/admin/`) | at the top, a notice for each project whose `AGENTS.md` changed since it was last reviewed (0.6.2), naming the project, who changed it and when, with links to the change and to the project's page, where it is marked reviewed; then the `status` report, its Health card holding the check, the index's state (current, or behind the history with a link to rebuild it) and the address it listens on; **Needs attention** (0.6.1), the live documents the Board lights, the five that have waited longest first, with their reasons, framed in yellow; for a signed-in user, side by side where there is room, **Starred** (the five most recently starred, framed in blue) and **Recently viewed** (the five live documents they last opened, newest first, framed in green), each always five rows tall, padded with empty rows, so the two match. A panel with nothing in it is not shown; when Needs attention or Starred has more than five, its footer's **View more…** opens the Board's Only needing attention or Documents' Only starred. These tables sort by any column, as the projects table does. Then projects with their live and archived counts, and the latest audit entries |
| Board (`/admin/board`, 0.5.5) | live documents of several projects as cards, in a column per status and a row per type, project or none, kept up to date as agents work; see [The Board](#the-board) |
| Documents | the live documents of one project, several or all (0.5.7), filtered with the Board's filter parts: a searchable picker for projects, pills for types and statuses (several at once), the filters in force as chips with their count and Clear all, and a View menu for the sort (ID, Title, Type, Status, Revision or Last updated) and the order; sorted too by clicking a column header (ascending, then descending, then most recently updated first again) across every page, with a Project column when more than one project is shown. For a signed-in user, an "Only starred" switch (`starred=1`) lists only their starred documents, and a ★ marks each starred row (0.6.0); for an admin token's session there is no switch, and `starred` is refused. A multi-file document's ID is followed by 🗃️ ("Multi-file document", 0.6.1). Any `starred` other than `1`, an empty one included, is refused with `400`, on an empty library too. The address takes comma-separated values (`?project=a,b&type=plans,ideas`) as the Board's does, repeated keys too, and a bare `/admin/documents` shows every project; an unknown project, type or status is refused with `400` and a link that resets the view; each document rendered or as stored, at any revision, with its properties, files, an "On this page" list, its History and diffs between revisions, and downloads of the file (`.md`, as `get -f` writes it) and of every file (`.tgz`, as `get --archive`) |
| Search | `search` over every project or one, with type, status, `key=value` and JSON filters; the results reload as you type. A search for exactly a document's ID (`JD-33`, any case) from the top bar opens that document; on the Search page that document is listed first, and an archived one's ID points to the Archive |
| Projects | `project list` and `project add`; each project's name opens its page (0.6.2) |
| Project (`/admin/projects/{name}`, 0.6.2) | a project's name, key, created time and the revision of its own files; its **Documents**: how many are live, archived and need attention (as the Board lights them) and, for a signed-in user, how many they starred, each linking its list (the Documents page, the Archive, the Board's Only needing attention, Documents' Only starred, filtered to the project); the API keys granted it, with their permission; its `ABOUT.md` then its `AGENTS.md`, rendered as documents are (wiki links, Mermaid, PlantUML), each with an empty state until written; and an Actions menu, as on a document's page, with **View board** (the Board filtered to the project), **View document list** (its documents on the Documents page) and **Change title** (`POST /admin/projects/{name}/title`, as `project title`, audited as `admin:projects.title`). Its **History** (`/admin/projects/{name}/history`) lists each revision of the two files, newest first, with the file, key, client and summary, and links a **diff** of one file between two revisions (`/admin/projects/{name}/diff?file=AGENTS&from=N&to=M`, `from` 0 for the whole file). While `AGENTS.md` has changed since it was last reviewed, the page opens with a notice naming who changed it and when, linking to the diff since the last review; a signed-in user's **Mark reviewed** (`POST /admin/projects/{name}/agents-reviewed`, the revision the page showed, audited as `admin:projects.agents_reviewed`) closes it. An admin token's session sees the notice without the button, and its request is refused (`403 user_required`). |
| API keys | `key list`, `create`, `grant`, `ungrant`, `rotate` and `revoke`; a new or rotated token is shown once, on the reply to that request |
| Audit | `audit` with its filters, and quick filters for admin calls, refusals, the last 24 hours, and "Leave out Board" (every tool but `admin:documents.board*`, the Board's frequent rows; 0.5.5), shown as pills with the one in force lit; a filter that leaves rows out (`outcome_not`, `tool_not`) shows as a chip whose × leads to the same view without it (0.5.7) |
| Archive | `archive list` and `archive restore` |
| Maintenance | `check`, `reindex` and a backup download, and the commands that run only on the server |
| Users | `user list`, `create` (the one-time password is shown once, on the reply), `disable`, `enable`, `unlock`, `reset-password` and `reset-totp`; for signed-in users only |
| Your account (username menu) | two tabs of cards under a summary (who is signed in, when the authenticator was set up, when the session ends): **Project Sets** (`/admin/account`) and **Security** (`/admin/account?tab=security`: change your password in a dialog, your authenticator, list and revoke your devices); for signed-in users only |

Tables that show every row (Projects, API keys, Users, your devices, Archive and the Overview's projects) sort in the browser: click a column header for ascending, again for descending, and a third time for the order the page came in. Audit, History and search results keep their own order.

Filters apply as they change: picking a project, type or status on Documents, Search or Archive, or typing in an Audit filter (after a pause of 300 ms), reloads the list in place and updates the address, so the view can be shared and reloaded. On Search and Archive the project is chosen with the Board's searchable picker, one project at a time (0.5.7): type to narrow the list, and Enter or a click picks one; it sends the same `project` as before, so addresses are unchanged.

**Remembered views.** The Board and Documents remember their last view in the browser (per browser, not per user): the Board its filters ("Only starred" included), grouping, order, folded groups and whether the Filters panel is shut; Documents its projects, types, statuses, "Only starred", order and whether the Filters panel is shut (not the page); on both pages "Only starred" (the Board's since 0.6.1) is remembered and restored only in a signed-in user's session, never in an admin token's (0.6.0). The menu's Board and Documents links lead back to it. A link with filters in its address shows exactly those (and becomes the remembered view); a bare `/admin/board` or `/admin/documents` shows the defaults. **Reset filters** beside the Documents filters, and **Reset view** in the Board's actions menu (the ⋯ button beside its title), forget the view and show the defaults. An address the server refuses (such as a `400` for an unknown project) is not remembered, so it leaves the remembered view as it was. With browser storage blocked, nothing is remembered.

**Live documents.** The latest revision of a document updates in place when any writer changes it, MCP or a local `joedocs` command included: the page fetches itself again, keeps its scroll position and announces "Updated to revision N". It waits while a dialog, the Actions menu or a text selection is open (checked again when the new page arrives), pauses while the tab is hidden, and says so when the document is archived, the file moves or the session ends, also when that happened while the tab was hidden. A refresh that fails (an error reply, no reply within 10 seconds, the network) is tried again after 2 seconds, then at growing intervals up to 30 seconds, until it succeeds. When an update brings the page's first Mermaid diagram, the page reloads once, so the diagram can be drawn. A page showing an older revision does not update.

**The username menu.** The button with your name at the top right opens a menu (0.6.3; a popover, so it closes on a click outside it, on Escape and once you choose): who is signed in, when the session ends, Your account, the **Project set** switch and Sign out. The arrow keys move between its items. The switch lists All Projects first, then your project sets by name, with a tick on the active one; choosing one makes it active in every browser you are signed in to, and reloads the page you are on, at its own path without its filters (`POST /admin/account/project-set`, never audited unless refused). While a set is active, the button shows its name beside your user name; under All Projects it says All Projects. A user with no sets, and an admin token's session, have no switch and see the user name only. At 390 px the menu opens as a sheet at the foot of the window.

**Project sets** (0.6.3). A project set is a named list of projects, yours alone, that the Board, Overview, Documents, Search and Archive show instead of every project while it is active. Make, edit, rename and delete them on Your account's **Project Sets** tab, whose table lists **All Projects** first (built in: every project, the default, never renamed, edited or deleted), then your sets with their projects and which one is active, and says which projects are in no set. **New set** and **Edit** open a dialog with the name and a searchable list of projects; **Delete** asks first, and deleting your active set makes All Projects active again. You can have up to 20 sets; a name has 1 to 40 characters, is not "All Projects" in any case, and is not one you already use; each project is in a set at most once, and only projects that exist can be added. A save that breaks a rule is refused with its message and changes nothing. Saves are not audited (`POST /admin/account/sets`, `/admin/account/sets/{id}` and `/admin/account/sets/{id}/delete`, as `admin:me.sets.create`, `.update` and `.delete`, are audited only when refused). Your sets, and which one is active, are kept with your user in the database (the `web_ui_config` column, added by migration 0010), so they follow you to every browser; its keys are internal to the web interface, not a stable interface. An admin token's session has no sets and sees every project.

**What a set protects.** A set changes what those pages show you. It is a view, not a permission: it does not stop you, an agent, an API key or the command line from opening anything. A document opened by its own address, or by its ID typed into Search, always opens, as does a project's own page, and the Projects, API keys, Users, Audit and Maintenance pages still list every project. Your browser's address suggestions and history are outside JoeDocs. To give someone access to some projects only, wait for user roles (planned for 0.7.1).

**Around every page.** On screens wider than 720 px the side menu stays in view as the page scrolls. A round 🔝 button ("Back to top") appears at the bottom right once a page has scrolled more than one window height. On a multi-file document, the Files panel lists the main file and top-level files, then each folder, folding, with its file count; the folders holding the file shown start open, and what you fold is kept while you move between the document's files in that tab.

The web interface needs JavaScript. A browser with it turned off may still show some pages, but they are not supported and may not work.

### The Board

The Board shows every live document of the chosen projects as a card, in a column per status (in `documents.statuses` order, each with its count and colour) and a row per type, per project, or one row. It only reads.

**The Filters panel.** Its header line, whether the panel is open or folded, shows: **Filters** (with the number of filters in force), which opens or folds the panel; a chip for each filter in force, whose × removes that filter; **Clear all**, shown with two or more chips, which removes them all but keeps the grouping and order; and a **View** button naming the grouping, sort and order (for example "View · Rows by type · Last updated ↓"), which opens a small panel to change them: the grouping (None, Type or Project), the sort (last updated, created, or document ID by number) and the order (descending or ascending). To return the whole Board to its defaults, grouping and folds included, use **Reset view** in the Board's actions menu. Below it, when open:

- **Projects:** the chosen projects as chips, and a button that opens a list with a search box (matching a project's title, name or key), **Select all**, **Clear**, and **Only** beside each project. Enter in the search box ticks the first project shown; Escape closes the list. On a narrow screen the list opens from the bottom of the window.
- **Types:** a pill per type, and **All**, styled apart, which clears the choice.
- **Statuses:** a pill per status, lit when shown, in the status colours; **Open only** returns to the statuses that are not in `documents.closed_statuses` (the default), and **All** lights every status; each shows only while it would change something. Unlighting the last status returns to the default.
- **Notices:** above the cards, a notice for each project in view whose `AGENTS.md` changed since it was last reviewed (0.6.2), as on the Overview; it comes and goes with the live refresh, and is marked reviewed on the project's page.
- **Show:** the **Only needing attention** switch, with the number of documents in the current view that need attention, and, for a signed-in user, **Only starred** (`starred=1`, 0.6.1), which shows only the cards they starred; with both on, a card must be both. A ★ beside a card's ID marks a document the signed-in user starred.

A type or status list longer than 12 values is a list with a search box, like the projects, instead of pills. Nothing chosen means all, for projects and types alike, and choosing every value is the same as choosing none, so projects created later appear unless you chose projects by name.

**The address.** The filters are in the address, so a Board link carries them, and a value at its default is left out: a Board with nothing filtered is `/admin/board`. Several values of `project`, `type`, `status` or `collapse` are one key, separated by commas, for example `/admin/board?project=joedocs,omibot&type=plans,ideas&status=draft,done`; each value is URL-encoded, so a comma inside one would be `%2C`. The repeated form (`project=joedocs&project=omibot`), which earlier versions wrote, still works. A value the Board does not know (a project that does not exist, a type or status not in the configuration, or a `group`, `sort` or `dir` outside the values below) is refused with `400`: the page names it and offers **Reset the Board's view**, which also forgets the remembered view. Empty values are ignored, and so is a `collapse` key naming a row that is not shown. The other keys are `attention=1`, `starred=1` (a signed-in user's only: for an admin token's session any `starred` is refused with `400`, and so is any value other than `1`, an empty one included), `group` (`type`, the default, `project` or `none`), `sort` (`updated`, the default, `created` or `id`) and `dir` (`desc`, the default, or `asc`). Grouped by type or project, each row's title folds the row to one line with each status's count (`collapse=<row>`; changing the grouping unfolds them), and `filters=closed` keeps the Filters panel shut; both are in the address too.

A card shows the title (the link to the document), the ID (followed by 🗃️ for a multi-file document, 0.6.1), type and revision, who changed it last and how long ago. A card whose main file has an `attention` front matter key holding text lights up and shows that text (a closed status never lights up); an approved plan whose `implementation_status` is `in-progress`, `blocked`, `waiting-for-user` (paused for you) or `fixing` (building an amendment's steps) shows 🏗️, being built, with its `current_step` beside it; its label names the state unless it is `in-progress`.

| Route | What it is | Audit tool |
| --- | --- | --- |
| `GET /admin/board` | the page; `?fragment=1` the grid alone, for the page script | `admin:documents.board` (one row per load or refresh) |
| `GET /admin/board/preview/{id}` | a card's preview: its facts and up to 700 characters of opening text, code and diagrams left out | `admin:documents.get` |
| `GET /admin/board/stream` | Server-Sent Events saying only that something changed: `retry: 2000`, then `id: <n>` and `data: <n> <unix ms>` per change, and a comment line every 15 seconds; `event: expired` when the session has lapsed | `admin:documents.board_stream` (one row per connection) |
| `GET /admin/documents/{id}/stream?revision=<n>` | Server-Sent Events for a live document's page: `event: revision` with `data: <revision>` when that document's revision passes `n` (at once when the page is already behind), `event: gone` when it is archived, and the Board stream's comment lines and `event: expired`; `404` for an unknown document, `409 archived` for an archived one | `admin:documents.stream` (one row per connection, so one per document page opened; not left out by "Leave out Board") |

The streams need the web session and the page's own origin (`403` otherwise), and at most 32 are open at once, Board and document streams together (`503 busy`, "Too many open live pages"). A page closes its stream while its tab is hidden. A reverse proxy must pass it through without buffering: it is sent with `X-Accel-Buffering: no` and stays open, with a comment line every 15 seconds so an idle connection is not dropped. Changes by any writer reach an open Board, including a local `joedocs` command; a burst of changes is one refresh per `admin.board_refresh_ms`.

**Stars.** A signed-in user stars a document with the ☆ beside its title, and unstars it the same way (`POST /admin/documents/{id}/star` with `starred=1` or `0`). A star is the user's own: no other user sees it, and it is not in the document, its history, search, MCP replies or the admin API, nor in the audit log once set. Removing the user removes their stars; an archived document keeps them for when it is restored. A session signed in with an admin token has no stars (`403 user_required`). **Recently viewed** (0.6.1): opening a live document's page (any file, any revision) as a signed-in user makes it the first of their five most recently viewed documents, which the Overview lists; it is private as stars are, writes no revision, commit or audit row of its own, goes with the user, and an admin token's session has none. The document view's side panel sections (Properties, Files, On this page, Download, Revisions) each fold by their heading, with Expand all and Collapse all above them; the browser remembers each section's state for the next document (`localStorage`). The document view's Actions menu, at the right end of the breadcrumb's line, opens over the page and closes on a click outside it, on Escape, or once an item is chosen; the breadcrumb's project name opens the project's page (0.6.2; before, its documents), as on the document's History and diffs, and on a file of a multi-file document the breadcrumb's document ID opens the main file. The menu always offers **Print**, which opens the revision and file shown on a page of its own in a new tab (`GET /admin/documents/{id}/print`, with the same `file` and the revision shown as `version`, so a write after the page opened does not change what it prints; audited as `admin:documents.get`), always in the light theme and without the navigation or side panel, with a "Print or save as PDF" button that is not printed; an older revision of a file of a multi-file document says there, as on the page, that the title and status shown are the current ones. The menu also offers **Download (.md)**, plus **Download all files (.tgz)** for a multi-file document, as the side panel's Download section does; both name the revision shown too, and the saved file's name carries `-r<N>` only once that revision is no longer the latest. It also offers `document convert` and `move-file`, and Archive document on the latest revision of a document's main page (with a reason, as the `archive_document` tool; audited as `admin:document.archive`), and a file's History offers `restore-file`. Every change asks for confirmation first and is written with the admin token's name as author and client `joedocs-web`. Document content cannot be edited in the browser.

**Signing in.** A user signs in with their name, password and a TOTP code (`POST /admin/sign-in`), with the lock after five failed attempts. At the first sign-in (or after `reset-totp`), the one-time password leads to the setup page (`/admin/setup`), which asks for a new password first, then shows a QR code drawn on the server, the secret and its URI, and a field for a code from the authenticator, so the code is typed last; only when both are accepted is a session opened. After `reset-password`, the same page asks only for a new password. The setup ticket lasts 10 minutes in its own `HttpOnly`, `SameSite=Strict` cookie (`__Host-joedocs_setup` over HTTPS, `joedocs_setup` on loopback). With `admin.token_login` on (the default), the page also offers the deprecated sign-in with an admin token and a code, as `joedocs login` does. The server then opens a web session of `admin.session_hours` (`jdv_...` for a user, `jdw_...` for a token), which the admin API does not accept (nor does the web interface accept an API session). The browser keeps it in an `HttpOnly`, `SameSite=Strict` cookie with `Path=/`: `__Host-joedocs_session` with `Secure` over HTTPS, `joedocs_session` over plain HTTP, which is allowed only when the `Host` is `localhost`, `127.0.0.1` or `[::1]`. Neither a password nor an admin token is stored by the browser. Signing out ends the session; disabling or resetting a user, or `joedocs admin-token revoke`, ends all of their sessions. With `admin.token_login = false`, token sessions are refused and the token form is not shown.

**Requests.** Every request passes the `server.allowed_hosts` check first. A form `POST` is accepted only from the interface's own pages: a `Sec-Fetch-Site` header, when sent, must be `same-origin`, an `Origin` header, when sent, must name the request's own host or an entry of `server.allowed_origins`, and the form must carry the session's CSRF token. Replies carry a Content-Security-Policy without inline script (pages with a Mermaid diagram also allow inline style attributes, which the diagram drawing uses), `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` and `Cache-Control: no-store`. Static files are served under a path with a hash of their content and cached for a year.

**Audit.** Every page and form request writes one audit row with the user's or admin token's name (or `unknown` before sign-in), client `joedocs-web`, the tool of the matching admin API operation, such as `admin:documents.search` or `admin:keys.rotate`, and the outcome: `ok`, or the code of the refusal the page shows, such as `invalid_argument` or `already_exists`; the sign-in page is `admin:web.login_page`, the setup page `admin:web.setup_page`, the Maintenance page `admin:web.maintenance_page` and any other path `admin:web.unknown`. The Account and Users pages refuse an admin token's session with `403 user_required`. Static files are not audited. No row holds a password, token, cookie, ticket or code.

**Markdown.** Documents are rendered on the server, Obsidian-style: tables, footnotes, strikethrough, task lists, `==highlights==`, `#tags`, callouts (`> [!note] Title`, folded with `-` or `+`), `[[wiki links]]` and `![[embeds]]` to documents and files of the same project (shown as links), document IDs in properties as links, and headings with an "On this page" list. Mermaid diagrams are drawn in the browser by the bundled Pele, which may not draw every diagram type; one it cannot draw stays as its source with the reason. On the document page, each drawn diagram (Mermaid or PlantUML) has an Expand button, and a click on it opens it too: a full-window view to zoom (buttons, mouse wheel, pinch, `+` and `-`) and move (drag, arrow keys), where `0` resets and Escape closes. PlantUML diagrams are drawn by the server's own `plantuml` command when `admin.use_plantuml_cli` is on and the command is on `PATH` (below); otherwise they are images from `admin.web_plantuml_url` when it is set, and their source otherwise. `joedocs status` shows which (`PlantUML diagrams: ...`). Raw HTML is shown as text, `%%comments%%` are hidden, images are linked rather than loaded, and only `http`, `https` and `mailto` links leave the interface.

**PlantUML drawn on the server** (`admin.use_plantuml_cli`, 0.5.7). Each PlantUML block (`plantuml` or `puml`) is keyed by the SHA-1 of its source, in lower-case hex; a block without an `@start` line is first wrapped in `@startuml` and `@enduml`. A document page saves each block's source it shows as `<key>.puml` in the image cache, `<state_dir>/cache/plantuml/` (`0700`), and shows `<img src="/admin/diagrams/<key>.svg">` with the source under "Show source". `GET /admin/diagrams/<key>.svg` (audit tool `admin:web.diagram`, needs the web session) serves `<key>.svg` from the cache, or draws it from `<key>.puml` and keeps it, so each source is drawn once and a changed diagram, having a new key, is drawn again. A path that is not 40 hex digits and `.svg`, or a key with no saved source, is `404`. The command runs as `plantuml -tsvg -pipe` (the absolute path found on `PATH` at start-up, never through a shell) with the source on stdin and a cleared environment: `PATH` (the command's own directory, then `/usr/local/bin:/usr/bin:/bin`), `HOME` set to the cache directory, and `PLANTUML_SECURITY_PROFILE=SANDBOX`, which refuses `!include`, `!includeurl` and other file and URL access. Limits: 10 seconds a drawing (then the process is killed), at most 2 drawings at once, and 8 MiB of SVG. A drawing that writes an SVG is served and kept even when the command exits non-zero (PlantUML draws a syntax error as an image); a timeout, a crash or no output is `502 bad_gateway`, logged at `warn` with the key (not the source), and not kept, so the next view tries again. The SVG is sent with `Content-Type: image/svg+xml`, `X-Content-Type-Options: nosniff`, `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox` and `Cache-Control: private, max-age=31536000, immutable`. Backups and `joedocs check` leave the cache out, and deleting it is safe: it fills again as pages are viewed. Nothing prunes it.

Only `/admin/` is a stable entry point: the other page paths, the HTML and the cookie may change in any release. Scripts use the [admin API](#admin-api).

## Search

`search_documents` takes a text `query`, front matter `filters`, or both.

**Query.** Words match titles, aliases and bodies, ignoring case, accents and word endings (`plans` matches `plan`). Title matches rank above body matches.

| Syntax | Matches |
| --- | --- |
| `rate limit` | documents with both words |
| `"rate limit"` | the words in that order |
| `-redis` | excludes documents with the word |
| `auth*` | words starting with `auth` |
| `redis OR valkey` | either word |

No query is a syntax error: an unclosed quote runs to the end, and terms with no letter or digit are ignored. A query of exclusions only is rejected. Snippets mark matches between `«` and `»`.

**Filters** are an object keyed by front matter key, all of which must hold. A plain value means equals. Otherwise give an object of operators:

| Operator | Example |
| --- | --- |
| `eq`, `ne` | `{"status": {"ne": "done"}}` |
| `in` | `{"status": {"in": ["draft", "review"]}}` |
| `contains` | `{"tags": {"contains": "security"}}` (for lists) |
| `gt`, `gte`, `lt`, `lte` | `{"updated": {"gte": "2026-10-01"}}`, `{"priority": {"lte": 2}}` |
| `exists` | `{"approved_by": {"exists": true}}` |

Every key works the same way, server keys and custom keys alike. Text compares ignoring case, numbers compare as numbers, and dates compare as text, so RFC 3339 prefixes such as `2026-10-01` work. Without a `query`, results are newest first.

**Multi-file documents.** Each file of a multi-file document is searched on its own, ranked in the same list as main files: its path (and `aliases`) counts as its title. A hit on such a file carries `file`, and its snippet comes from that file; `filters` apply to the front matter of the file that matched, so `{"status": "planned"}` finds backlog items by their own status. `document_id` restricts the search to one document's files, its main file included. Archived files and archived documents are left out.

## Documents

Each document is `<storage.home>/<project>/<type>/<Title>.md`. Characters that Obsidian rejects in file names are left out of the file name, and a clash in one folder gets ` (JD-42)` appended.

JoeDocs never writes over something in the vault that the index does not know: a file, a directory or a symlink (dangling or not; symlinks are never followed). A document whose new name is taken that way gets ` (JD-42)` appended; a file write, rename, move or restore onto it is refused with `already_exists` and changes nothing. A rename that changes only the case of a name (`Notes` to `notes`) renames in place only when both spellings are the same file, as on a case-insensitive file system (macOS); on a case-sensitive one (Linux), another file at the new spelling counts as taken.

### Project files

Each project's folder can also hold two files of its own (0.6.2): `<project>/AGENTS.md`, instructions for agents working on the project, and `<project>/ABOUT.md`, about the project. They are not documents: no ID, no type, no front matter added (the content is stored exactly as written), not searchable and not listed with documents. Agents read them with `get_project` and change them with `update_project`; nothing deletes them.

- A project has one revision for its files, 0 before either exists; every change to either file raises it by one, as a change to any file of a multi-file document raises that document's revision. A write passes the revision it read as `expected_revision`, and a stale one is refused with `conflict`.
- The revision is read from the history, not stored in the database, so a project file needs no migration: `reindex` leaves the files and their history as they are, and a backup carries them.
- A file changed, added or removed by hand stops the next write to it with `integrity`, and `joedocs check` reports it under "Project files".

### Multi-file documents

A document created with `multifile: true` is a folder, `<project>/<type>/<Title>/`, holding its main file `<Title>/<Title>.md` (an Obsidian folder note, so `[[Title]]` still links to it) and any other files, such as `<Title>/backlog/item-1.md`, under the same ID. A folder named `INDEX` in any case gets ` (JD-42)` appended, since `INDEX.md` is the folder's file list.

- The main file holds the document's front matter. Every other file has its own: `document` (the ID), `revision` and `updated` first, written by JoeDocs, then any keys of yours. In those files every other key is custom, `status` included (it is not checked against `documents.statuses`); `tags` and `aliases` must still be lists of strings.
- A file is named by its path inside the folder, with or without `.md`: up to 4 directories deep, each part following the title rules (none of `` * " \ < > : | ? # ^ [ ] `` or control characters, not starting with `.`, not ending with a space or `.`, at most 100 bytes). `INDEX` (in any case) and the main file's own name at the top level are reserved, and two files whose paths differ only in case cannot both exist. Nor can two folders: a file cannot go into `Backlog/` while the document has a file in `backlog/`, and a rename cannot change only the case of a file's folder (`backlog/item-1` to `Backlog/item-1`), since a case-insensitive file system (macOS) holds both spellings as one folder. Such a change is refused with `invalid_argument` naming both spellings, and changes nothing. A document holds at most `documents.max_files` files besides its main file (500 by default); a restore that would bring back more is refused with `invalid_argument` and changes nothing.
- Every change to any file raises the document's one revision number and is one history commit. Each file's `revision` is the document revision at which it last changed; changing another file leaves the main file as it is.
- Renaming or moving the document moves the whole folder in one commit; the other files keep their paths inside it and their content. A folder name equal, ignoring case, to one of the document's top-level files is treated as taken, so renaming `Roadmap` (holding `notes`) to `notes` gives the folder `notes (JD-42)`; `archive restore` picks the folder the same way. A restore that would bring back a top-level file named like the current main file is refused with `already_exists`, and so is one that would bring a file back onto a path where a file the index does not know is (nothing is overwritten). Archiving removes the folder, and `joedocs archive restore` brings back every file that was live when it was archived, as new files at the restored revision. `restore_document_version` restores the folder as it was at that revision: the main file's body, status, tags and custom keys (its title, type and aliases stay current), every file that existed then with its content and path, and archives the files made since. Each is one revision. Before any of these, every file of the document is checked against the index, and a file changed by hand stops the change with `integrity`.
- `<Title>/INDEX.md` is a reserved name: JoeDocs wrote a list of the files there until 0.5.7 (see [INDEX.md](#indexmd)).

### INDEX.md

Until 0.5.7, JoeDocs wrote an `INDEX.md` in each project folder (a table of its live documents) and in each multi-file document's folder (a list of its files). Since 0.6.0 it no longer does: the [admin web interface](#admin-web-interface), `joedocs list` and `joedocs search` find documents instead.

- An `INDEX.md` left in a vault is replaced, once, by a short notice that it is no longer maintained and can be deleted. `serve` does this when it starts, and so does `reindex`; a file with the notice already is left alone, and a deleted one is never created again.
- They never enter the history: `init` and every later start still add `/*/INDEX.md` and `/*/*/*/INDEX.md` to the history's `info/exclude`. `<project>/INDEX.md` of a registered project, and `INDEX.md` in a live multi-file document's folder, stay reserved paths: `check` never reports them, and a multi-file document named `INDEX` still gets its ID in the folder name.
- `documents.index_file` is deprecated: it has no effect, and setting it gives a [configuration warning](configuration.md) until it is removed in 1.0.

### Front matter

```yaml
---
id: JD-42
title: Search query language
project: joedocs
type: specs
status: approved
revision: 4
created: 2026-11-04T09:12:03Z
created_by: laptop
updated: 2026-11-05T14:40:10Z
updated_by: desktop
client: claude-code
aliases: [Search syntax]
tags: [search, fts]
priority: 2
---
```

| Class | Keys | Rules |
| --- | --- | --- |
| Server-owned | `id`, `title`, `project`, `type`, `revision`, `created`, `created_by`, `updated`, `updated_by`, `client` | Written by JoeDocs. `title` changes only through `rename_document` and `type` only through `move_document`. `created_by` and `updated_by` are API key names; `client` is the MCP client's name. |
| Validated | `status`, `tags`, `aliases` | Can be set, never removed. `status` must be one of `documents.statuses`. Tags are letters, digits, `_`, `-` or `/`. |
| Custom | anything else | Names of up to 64 letters, digits, `_` or `-`. Values are strings, numbers, booleans or lists of those; `null` and nested objects are rejected (use `remove` to delete a key). |

Server keys come first in a fixed order, then custom keys in the order they were added. Comments in client-supplied YAML are not kept.

### Database

`<storage.state_dir>/joedocs.db` is SQLite. Its schema changes only through numbered migrations, applied when the store opens; `PRAGMA user_version` records how many have run. A build refuses a database with a newer schema than it knows, so going back to an older JoeDocs after an upgrade that added a migration means restoring a backup taken before it.

| Version | Migration | Adds |
| --- | --- | --- |
| 1 | `0001_core` | projects, API keys and grants, documents and revisions |
| 2 | `0002_audit` | the audit log |
| 3 | `0003_search` | the search index |
| 4 | `0004_admin` (0.3.0) | admin tokens, with their TOTP secrets, and admin sessions |
| 5 | `0005_files` (0.4.0) | multi-file documents: the sub-files of each document, the files each revision changed, and sub-file search entries |
| 6 | `0006_web_sessions` (0.5.0) | a kind on each admin session: `api` (opened by `joedocs login`) or `web` (opened by the web interface); neither is accepted in place of the other |
| 7 | `0007_users` (0.5.1) | users (with Argon2id password hashes as PHC strings and TOTP secrets), their device credentials and sessions, the sign-in lock, and `user_id` and `user_name` on the audit log |
| 8 | `0008_sign_in_lock` (0.5.1) | the sign-in lock keyed by user ID, replacing version 7's per-name rows (other names are counted in memory only) |
| 9 | `0009_user_marks` (0.6.0) | marks a signed-in user puts on documents, private to them: their stars |

The index (documents, files, revisions and search) is rebuilt from the history whenever it was built by a build with another index layout: 0.4.0 changes the layout, so its first `serve` runs `reindex` once.

Only SHA-256 hashes of API keys, admin tokens, device credentials, session tokens and setup tickets are stored, and only Argon2id hashes of passwords. Text typed as a user name in a failed sign-in is not stored. TOTP secrets are stored as they are, because checking a code needs them, so the state directory is kept private: `init` creates it with mode `0700`, and the database and its `-wal` and `-shm` files are `0600`. Every start (and `init`) tightens a state directory or database that group or other can read, logging each change; if it cannot (for example, the files belong to another account), it logs the `chmod` to run and carries on. The vault keeps its own permissions.

### Backups

`joedocs backup FILE.tgz` writes a gzip-compressed tar archive, format 1:

| Entry | What it is |
| --- | --- |
| `manifest.json` | `format` (1), `joedocs_version`, `schema_version` (the database's `PRAGMA user_version`), `created_at` (UTC), `history_head` (the history's latest commit), `documents` (live documents), and `vault` and `state_dir`, where they were (for information only). |
| `state/joedocs.db` | A copy of the database made with SQLite `VACUUM INTO`. It holds key and password hashes and TOTP secrets, so the archive is written `0600`. |
| `state/history.git/` | The history repository. |
| `content/` | Every regular file and directory of the vault, including `INDEX.md` files and dot folders such as `.obsidian`. Symlinks are left out and reported. |

The lock file is not included. The snapshot is taken under the write lock, so it never holds half of a change, and is staged in a `0700` directory inside the state directory before it is compressed. `joedocs backup --restore` reads the same format and creates the state directory `0700`.

### History

The history is a git repository at `<storage.state_dir>/history.git` whose work tree is the vault. Each revision is one commit, authored by the API key name, with trailers:

```text
Update JD-42: tighten FTS grammar

JoeDocs-Document: JD-42
JoeDocs-Revision: 4
JoeDocs-Action: update
JoeDocs-Client: claude-code
```

Actions are `create`, `update`, `edit`, `append`, `front_matter`, `rename`, `move`, `restore`, `archive`, `unarchive` and, for multi-file documents, `create_file`, `write_files`, `archive_file`, `convert` (by the administrator's `document convert`, or before `new_document_file` or `write_document_files` adds files to a single-file document), and the administrator's `move_file` and `restore_file`. A `move_file` commit names the file's old path in `JoeDocs-File` and adds `JoeDocs-Target-Document`, `JoeDocs-Target-Revision` and `JoeDocs-Target-File` for the document it moved to; it is a revision of both documents. A rename with `rewrite_links` is one `rename` commit that also rewrites the wiki links to the old title in the project's other live documents: it adds `JoeDocs-Relinked: <ID> <revision>` for each document it rewrote, and for a multi-file one `JoeDocs-Relinked-File: <ID> <path>.md` for each file it rewrote (the main file under its own name). Each such document gets one revision with the action `relink` and the summary "Rewrite links to renamed <ID>". `reindex` from 0.5.7 replays these commits; see `docs/upgrading.md` for older builds. A change to one file of a multi-file document keeps the action of the tool that made it (`update`, `edit`, `append`, `front_matter`, `rename`). A commit of a multi-file document also names every file it adds, changes or removes in a `JoeDocs-File` trailer: its path inside the folder with `.md`, the main file under its own name. A renamed file's `JoeDocs-File` is followed by `JoeDocs-File-From` with its old path. When the document is renamed or moved, only the main file is named (with `JoeDocs-File-From`): the other files move with the folder unchanged. Commits of single-file documents have none.

A change to a [project file](#project-files) is one commit of that one file, authored by the API key name, with only two trailers, the project revision and the client, and no `JoeDocs-Document` or `JoeDocs-Action` (so `reindex` from any release skips it, and 0.6.1 reads a 0.6.2 history unchanged):

```text
Update AGENTS.md of joedocs

JoeDocs-Revision: 3
JoeDocs-Client: claude-code
```

Inspect it with plain git, for example `git --git-dir <state_dir>/history.git log --format='%ad %an | %s'`.
