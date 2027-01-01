# Upgrading JoeDocs

An upgrade replaces the `joedocs` binary and restarts the service. On its first start, the new version migrates the database and rebuilds the index if it needs to. This guide covers each way of installing JoeDocs, what to check afterwards, and how to go back.

Read the [version notes](#version-notes) for every version between yours and the new one before you start, and the [CHANGELOG](../CHANGELOG.md) for the full list of changes.

## 0. Know your install

Every step below has a variant for each way JoeDocs runs. Commands that read the store (`config show`, `backup`, `status`, `check`) must see the service's own configuration and paths, so run them as the service does. Define `JOEDOCS` in your shell for your install, and use it for every such command below:

```bash
# systemd user unit: your account, with the unit's environment
JOEDOCS() { env $(systemctl --user show -p Environment --value joedocs) joedocs "$@"; }

# systemd system unit: the unit's account (User=), with the unit's environment
JOEDOCS() {
  sudo -u "$(systemctl show -p User --value joedocs)" \
    env $(systemctl show -p Environment --value joedocs) joedocs "$@"
}

# Homebrew: your account
JOEDOCS() { joedocs "$@"; }

# Docker Compose: in the container (use `docker compose run --rm joedocs joedocs "$@"` while it is stopped)
JOEDOCS() { docker compose exec joedocs joedocs "$@"; }

# Docker, a container named joedocs (docs/docker.md)
JOEDOCS() { docker exec joedocs joedocs "$@"; }
```

A systemd unit written by `joedocs systemd install` pins its configuration in `Environment=` lines: the config file in use (`JOEDOCS_CONFIG_FILE`), every override given at install time, and the absolute storage paths (`JOEDOCS__STORAGE__HOME`, `JOEDOCS__STORAGE__STATE_DIR`). Overrides take precedence over any config file, so a plain `joedocs` (or one with `--config`) can read a different store than the service does, and back up the wrong one. `systemctl show` works whether the unit is running or stopped. It prints the values separated by spaces, so a value that holds a space makes `env` fail (`No such file or directory`); then copy the `Environment=` lines from `systemctl cat joedocs` (`--user` for a user unit) into the `env` command by hand. Check the result with `JOEDOCS config show`: `storage.home` and `storage.state_dir` must come from the environment and match the unit.

| Install | The service's vault and state directory | Stop | Check it stopped | Start |
| --- | --- | --- | --- | --- |
| systemd user unit | `JOEDOCS config show`, or the `JOEDOCS__STORAGE__*` lines in `systemctl --user cat joedocs` | `systemctl --user stop joedocs` | `systemctl --user is-active joedocs` prints `inactive` | `systemctl --user start joedocs` |
| systemd system unit | `JOEDOCS config show`, or the `JOEDOCS__STORAGE__*` and `ReadWritePaths=` lines in `systemctl cat joedocs` | `sudo systemctl stop joedocs` | `systemctl is-active joedocs` prints `inactive` | `sudo systemctl start joedocs` |
| Homebrew | `joedocs config show` | `brew services stop joedocs` | `brew services info joedocs` shows it is not running | `brew services start joedocs` |
| Docker Compose | the volumes or directories mounted at `/data/vault` and `/data/state` (`$JOEDOCS_DATA/vault` and `$JOEDOCS_DATA/state` for this repository's `compose.yaml`, default `./.local/data`) | `docker compose stop joedocs` | `docker compose ps joedocs` shows no running container | `docker compose up -d` |
| Docker | the volumes or directories mounted at `/data/vault` and `/data/state` (`docker inspect -f '{{json .Mounts}}' joedocs`) | `docker stop joedocs` | `docker ps --filter name=joedocs` lists nothing | `docker start joedocs` |

Below, `<storage.home>` and `<storage.state_dir>` are the service's directories from the table.

## 1. Back up first

Some versions add a database migration, and an older JoeDocs refuses a database with a newer schema ([reference](reference/documents.md#database)). The only way back from such an upgrade is the backup you take now.

**From 0.3.0 on**, while the service runs (it is consistent without stopping anything):

```bash
JOEDOCS backup ~/joedocs-before-upgrade-$(date +%F).tgz
```

The file is written by the account the service runs as, so with a system unit or Docker, `~` (your home) is the wrong place. For a system unit, write it into the service's state directory (`JOEDOCS backup <storage.state_dir>/before-upgrade.tgz`) and move it out with `sudo mv`. With Docker, write it in the container and copy it out: `JOEDOCS backup /tmp/before-upgrade.tgz && docker cp joedocs:/tmp/before-upgrade.tgz .` (with Compose, `docker compose cp`), or under a bind-mounted state directory (`JOEDOCS backup /data/state/before-upgrade.tgz`), then move it out on the host.

**On 0.2.x and older**, which have no `backup` command, the service must be stopped first, or the database, history and vault in the archive may come from different moments. Stop it with the command for your install, check that it has stopped, then archive both of the service's directories:

```bash
systemctl --user stop joedocs && systemctl --user is-active joedocs   # prints inactive (see the table for other installs)
tar czf ~/joedocs-before-upgrade-$(date +%F).tgz <storage.home> <storage.state_dir>
```

For a system unit, run `tar` with `sudo` so it can read the service account's files. `tar` stores the paths without their leading `/`, so `tar xzf FILE -C /` puts them back where they were. Keep the archive private (`chmod 600`): it holds API key hashes and, from 0.3.0, admin TOTP secrets.

## 2. Install the new version

| Install | Upgrade |
| --- | --- |
| `cargo install`, systemd user unit | `cargo install joedocs --locked` |
| `cargo binstall` (0.5.7 or later), systemd user unit | `cargo binstall joedocs --disable-strategies compile`: the release archive into `~/.cargo/bin`, where `cargo install` puts it, so the unit needs nothing (Linux x86_64 and aarch64, Apple silicon Macs; `--disable-strategies compile` makes it stop rather than build from source when no archive fits). Moving from `cargo install` works the same way. cargo-binstall itself installs with `cargo install cargo-binstall --locked`, whose newest release needs Rust 1.100; on Rust 1.99 use `cargo install cargo-binstall --version 1.27.0 --locked` |
| Prebuilt binary (0.4.3 or later) | Download and check the new archive as in the [install guide](deployment.md#1-install), then install it over the old file (`install -m 0755 joedocs <the old path>`). Rerun `joedocs systemd install` only if the path changed, for example when moving from `~/.cargo/bin` to `~/.local/bin`. |
| `cargo install`, systemd system unit | `sudo cargo install joedocs --locked --root /usr/local` (or wherever the unit's `ExecStart` points) |
| Homebrew | `brew update && brew upgrade joedocs` |
| Docker Compose | Set the new tag in `image:`, then `docker compose pull && docker compose up -d` (this repository's `compose.yaml`: `docker compose build`, then `docker compose up -d`) |
| Docker | `docker pull joeworks/joedocs:NEW`, `docker rm -f joedocs`, then `docker run` the new tag with the same volumes and options ([Docker installation](docker.md#12-tags-and-upgrades)); a container with anonymous volumes needs a backup and restore instead |

Then start the service again with the command in the table (or restart it, if you did not stop it for the backup). `cargo install` builds from source and needs the Rust version in the [install guide](deployment.md#1-install). The unit does not need reinstalling: `joedocs systemd install` pins the configuration, and `cargo install` replaces the binary at the same path. Rerun `joedocs systemd install` only if the binary moved.

## 3. Check it

```bash
JOEDOCS --version
JOEDOCS status                     # health ok, the unit active, the index current
JOEDOCS check                      # exit 0, no problems
journalctl --user -u joedocs -n 50 # system unit: journalctl -u joedocs; Homebrew: brew services info joedocs; Docker: docker compose logs joedocs
```

The restart ends the MCP sessions, so reconnect each client (in Claude Code, `/mcp` and reconnect). API keys and URLs do not change. From 0.3.0, the first start also makes the state directory private (`0700`, the database `0600`) and logs it.

## 4. Going back

If the new version misbehaves, install the old one again (`cargo install joedocs --version X.Y.Z --locked`, an older image tag, or the older formula) and start it.

If the upgrade added a migration (see the notes), the old version refuses the database (`database schema version N is newer than this build supports`). Then restore the backup from step 1:

1. Stop the service and check that it has stopped (the table in step 0).
2. Move its directories aside, keeping them until you are sure: `mv <storage.home> <storage.home>.new && mv <storage.state_dir> <storage.state_dir>.new` (with `sudo` for a system unit).
3. Install the version you are going back to.
4. Restore into the now empty places, **with that older binary**: restoring opens the store, which migrates it, so a newer binary would upgrade the restored database again.
   - **an archive from `joedocs backup`** (the older version is 0.3.0 or later): `JOEDOCS backup --restore FILE.tgz`;
   - **an archive from `tar`** (going back to 0.2.x, which has no `backup`): `tar xzf FILE.tgz -C /` (with `sudo` for a system unit).

   For a system unit, the restore runs as the service account. If that account cannot create the directories, create them empty and owned by it first: `sudo install -d -o <User> -m 0700 <storage.state_dir>`, and the same for `<storage.home>` with the mode it had.
5. Start the service and check it (step 3).

Changes made after the backup are lost, so go back soon or not at all.

## Version notes

### 0.7.9 to 0.7.10

- **Migration 20** runs on the first start, making the database version 20: it adds the tables of questions and answers. Nothing existing changes, and the index is not rebuilt. **Take the backup in step 1 first:** going back to 0.7.9 means restoring it, because 0.7.9 refuses a version 20 database (`database schema version 20 is newer than this build supports (19)`). Changes made after the backup are lost ([going back](#4-going-back)).
- **Answer on the page.** When an agent asks something in a document, its card on the Board lights up in blue-green, and the page has an Answer button behind each question. Everyone who may comment can answer ([how](reference/admin-web-interface.md)).
- **Answers that you have not sent are in the database only,** not in the vault or the history, so that nobody else reads them. A backup made with `joedocs backup` holds them. `joedocs reindex` keeps them. Sent answers are comments, in the vault and the history as always.
- **A write with a mistake in a question's marker is refused,** with the line and a correct example. A marker is an HTML comment that starts with `ua:`, such as `<!-- ua:D-01 yesno -->`. A document of yours that has such comments for another reason keeps them, and a write that leaves them as they are is still taken ([Questions](reference/documents.md#questions)).
- **If a document already has markers from before the upgrade,** run `joedocs reindex` once, or change the document: its questions are listed from then on.
- **Start a new session in each agent,** so that it reads the new skills and finds the tool `respond_to_answers`. The five that ask questions (planner, builder, idea architect, code review and issue log) need a server with 0.7.10. If your server replaces one with a text of your own, compare it with the new one ([Answering questions](skills/README.md#answering-questions)).
- **On a card with several reasons** the request for an approval now stands first, then questions, then the `attention` flag, which stood first before.

### 0.7.8 to 0.7.9

- **Migration 19** runs on the first start, making the database version 19: it adds the approvals, empty until the first one. Nothing existing changes, and the index is not rebuilt. **Take the backup in step 1 first:** going back to 0.7.8 means restoring it, because 0.7.8 refuses a version 19 database (`database schema version 19 is newer than this build supports (18)`). Changes made after the backup are lost ([going back](#4-going-back)).
- **Approve on a page.** When an agent asks for an approval, the document shows a notice and its card lights up. An admin of the project answers there, with a code from their authenticator. A code works once, so right after signing in you wait for the next one. Five wrong codes in a row lock the user for 15 minutes, for signing in too. To approve without a code, set `approvals.require_totp = false` ([Configuration](configuration.md#keys)). Writers can send feedback, and do not approve.
- **Approving in the chat still works.** Nothing has to change in how you work. To allow approvals in the web interface only, say so in the project's `AGENTS.md` ([Approving](skills/README.md#approving)).
- **What is recorded from now on:** every approval in the web interface, and every `approved_by` or `signed_off_by` that an agent writes. **Approvals from before the upgrade are not on the Approvals tab.** They are still in the documents and their histories.
- **Start a new session in each agent,** so that it reads the new planner and builder skills and finds the tool `list_approvals`. If your server replaces the planner or the builder skill with a text of your own, compare it with the new one: a planner of your own must name your approval in the write that records it ([`approval`](reference/mcp-tools.md#approvals)), or the tab shows two approvals where you gave one. Give the new skills to no older server: they need 0.7.9.
- **`((JD-42-A3))` is a link now,** to that record on the Approvals tab, and finds what links to JD-42 in a search. Until 0.7.8 it was text, which no document of yours is likely to hold.
- **"On this page" lists heading levels 1 to 3.** Set `admin.web_toc_depth = 6` to list them all, as before.

### 0.7.7 to 0.7.8

- **No migration, no index rebuild and no configuration change.** The database stays at version 18, so 0.7.7 can be installed again over the same store.
- **Four prefixes in a search are filters now,** in `search_documents`, `joedocs search`, the admin API and the web interface: `type:plans`, `status:done`, `project:my-app` and `tag:security` (or `tags:`), written with no space before the value, narrow the search. 0.7.7 searched for their words. An unknown type, status or project is refused, and the message names the values there are. To search for the words, put them in quotes: `"type:plans"`. Look through scripts and agent instructions of your own that search for such text ([Filters in the text](reference/search.md#filters-in-the-text)).
- **On the command line, put `--` before a search that starts with a minus:** `joedocs search -- -status:done`. Without it the command is refused and says so; before, it read `-s` as an option and found nothing.
- **HTML comments are hidden on the page.** `<!-- a comment -->` in a document or a comment was shown as text. It is still in the file, and agents, search, diffs, downloads and the editor still show it, so it is not a place for a secret. To show one on the page, put it in code. A comment may run over several paragraphs, as in a browser, so look at a document that has a `<!--` and, further on, a `-->` that were never meant as a pair. The index is not rebuilt for this: a link inside such a comment in a document written before the upgrade still counts on the link map until the document next changes, or until `joedocs reindex`.
- **A rename or move with `rewrite_links` can be refused where 0.7.7 went on:** when a link to the renamed document or file has a comment inside its name, such as `[[Back<!-- x -->log]]`. The message names the document with the link. Take the comment out of it, or rename without `rewrite_links`. A link that only 0.7.8 reads as one is found once its document changes, or after `joedocs reindex`.
- **Agents read the new text of `search_documents` when they reload:** start a new session in each agent.
- **Releases are signed** from this one on, a little after they are out. [Checking the signature](release-signing.md#2-checking-a-release) is optional and needs OpenSSH 10.6 or later.
- **If you install the prebuilt archive with a copy of our commands,** take the [new ones](deployment.md#1-install) (they need `gh` 2.68 or later). The old ones could check an older archive in the same folder in place of the new one.

### 0.7.6 to 0.7.7

- **No migration.** The database stays at version 18, so 0.7.6 can be installed again over the same store.
- **The index is rebuilt once,** by itself, when 0.7.7 first starts, because quick links to headings (`((JD-88#Scope))`) were read differently before. No document changes. After going back, 0.7.6 rebuilds it the same way.
- **One new configuration key,** `events.extension` (default `true`): whether hosts may follow a document through [MCP Events](reference/mcp-tools.md#events-extension-beta) (beta). Set it to `false` to turn that off; `check_for_changes` still answers. 0.7.6 refuses to start with a key it does not know, so take it, or `JOEDOCS__EVENTS__EXTENSION`, out before you go back.
- **Agents pick up the new tool and the changed skills when they reload them:** start a new session in each agent. `check_for_changes` only reads; allow it where you allow `get_document`.
- **To wake Claude Code when a document changes,** set `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1` in your user settings or the shell. [Let an agent follow a document](deployment.md#let-an-agent-follow-a-document) has everything it needs. Without the setting nothing changes. Behind a proxy of your own, check that [event streams](deployment.md#event-streams-through-a-proxy) pass through it.
- **A quick link in a search finds what links to it.** `((JD-137))` in `search_documents`, `joedocs search`, the admin API and the Search page found documents with the words "jd" and "137"; it now finds the documents and files that link to JD-137. Write `"JD-137"` to search for the words ([Search](reference/search.md#quick-links)).
- **Moving a file to another document needs a role there too.** In the web interface and with `document move-file --server`, a project admin now also needs `writer` or above on the project of the document the file joins, and is refused (`403 role_required`) without it. Before, nothing checked it. If people on your server have different roles on different projects, look through the past moves: `joedocs audit --tool admin:document.move_file` lists them. An admin token and the command on the server move files as before.

### 0.7.5 to 0.7.6

- **No migration.** The database stays at version 18, so 0.7.5 can be installed again over the same store.
- **One new configuration key,** `admin.web_pinned_projects` (default 3): the most projects a user may pin to the side menu; 0 turns pinning off. 0.7.5 refuses to start with a key it does not know, so take it, or `JOEDOCS__ADMIN__WEB_PINNED_PROJECTS`, out before you go back.
- **Agents pick up the changed skills when they reload them:** start a new session in each agent. The skills now know that a person may have resolved a document's `attention` flag with a comment.
- **A comment that resolved a flag has a new front matter key,** `resolved_attention`. 0.7.5 reads such a comment as an ordinary one and leaves the key in its file.

### 0.7.4 to 0.7.5

- **No migration and no configuration change.** The database stays at version 18, so 0.7.4 can be installed again over the same store.
- **Agents must name their model** when they create a plan, an idea, a review, a research document, or a file of one that an agent signs (a plan's amendment, an idea's critique, a research's sources, notes, critiques and responses). Over MCP a creation without the key, or with a value that is blank or not text, is refused, and the message names the key and the format, `claude opus 5.5/high`, or `unknown` when the agent cannot tell. The served skills already say so; an agent with instructions of its own needs the key added to them: `planner_model`, `architect_model`, `reviewer_model`, `coordinator_model` or `skill_model` ([which goes where](reference/documents.md#front-matter-keys)). Existing documents are not touched, reported or refused when changed, and the web interface never asks. To turn it off, set `required_from_agents = false` on the key in the server's or a project's key file (`joedocs front-matter put`), for example `[types.plans.keys.planner_model]`; `documents.front_matter_keys = "warn"` makes it a warning, with every other key problem.
- **A key file that uses `required_from_agents` cannot be read by 0.7.4.** Take the field out of every key file (`front-matter put`) before you go back.
- **Reload your agents** after the upgrade. Every served skill but `joedocs-issue-log` has a new text and digest (they now always name the agent's model), and an agent that kept an old digest is told so when it fetches the skill with it. If a repository has its own copy of `joedocs-AGENTS.md`, fetch it again.
- **Change status shows with the status workflow off too.** A document's Actions menu now offers it to every signed-in user who may write there. It asks for a reason and offers the valid moves only: the transitions in `[status_workflow]`, the defaults or your own, which now decide what the web interface offers even with the workflow off. The edit page follows the same list, where it offered every status before, so a `done` plan, say, no longer changes there; add a transition to allow a move ([the status workflow](configuration.md#the-status-workflow)). A server whose own statuses have no transitions still offers them all. MCP is as before: with the workflow off an agent may set any status, and a `summary` is needed only while it is on.
- **People see the Skills page,** everyone but a person with no access at all: the names, descriptions and texts of the skills your server serves, your own in `skills.dir` included. Agents could already read them with any API key. Only a global admin sees where they are on the server.
- **The reference moved** to `docs/reference/`, one file per section. `docs/reference.md` still has the old headings, each pointing to its new file, so old links lead somewhere.
- **Install the web interface as an app** on an Android phone, if you like: see [Installing it as an app](reference/admin-web-interface.md#installing-it-as-an-app). A proxy that sets its own `Content-Security-Policy` needs `manifest-src 'self'` in it.

### 0.7.3 to 0.7.4

- **Take the backup in step 1 first.** 0.7.4 changes the database (migration 18, below) and writes a new kind of history commit, and going back to 0.7.3 means restoring that backup.
- **Migration 18** runs on the first start, making the database version 18: it adds one column, `created_by_key`, to the files table, empty for every existing file: the server's record of the API key that created a file of a multi-file document (below). Nothing is dropped or rewritten, and the vault is untouched. Each commit that creates a file with an API key now names it in a `JoeDocs-File-Created-Key` trailer, so `reindex` can fill the column again. 0.7.3 refuses a version 18 database, and its `reindex` refuses a history with that trailer, so going back means restoring the backup from step 1.
- **The server serves the agent skills** (`list_skills` and `get_skill`, and the MCP Skills extension, beta): agents connected to it use the skills of its own release, with nothing to install. Reload each agent after the upgrade, so it reads the new tools and the server's instructions. See [Install](skills/README.md#install) in the skills guide, with the route each host takes.
- **Remove the old copies** of the skills, recommended: `~/.claude/skills/joedocs-*`, `~/.agents/skills/joedocs-*`, the same folders inside any repository (`.claude/skills/joedocs-*`, `.agents/skills/joedocs-*`), and any other folder you copied them into. They fall behind the server. In the trial no host chose a copy over the served skill, and every skill now says a local copy is out of date, but a copy left in place is one more thing that can drift. [Moving your agents to the served skills](skills/migrating.md) goes through it client by client, with the permissions the copies gave themselves.
- **The Claude Code plugin carries no skills now,** only the connection to your server (`.mcp.json`). Update it to drop its copies; the skills then come from the server.
- **The skills need 0.7.4,** and changed only in how they are delivered: no `allowed-tools` list, the tools named by their own names (`get_document`), and an opening note that the skill comes from the server. Your host's settings now decide what runs without asking (see [Permissions](skills/README.md#permissions)).
- **Files of a document record who wrote them** (JD-152): each file of a multi-file document now gets the main file's provenance keys, `created`, `created_by`, `created_by_key`, `updated_by`, `updated_by_key` and `client`, written by the server. There is no upgrade commit: a file gains them at its next change, its `created` and `created_by` from the index. Its `created_by_key` comes only from the server's record (migration 18), so a file created before 0.7.4 has none. In files, those keys are now the server's: a client can no longer set or remove them, and a key file can no longer list them for a file pattern (a committed key file that does is left out of the key list, and `joedocs check` reports it, until they are removed from it). A file that already holds one of them as a key of its own has the server's value written over it at its next change, or loses it where the server has none: `created_by_key` and `updated_by_key` in any `documents.front_matter_keys` mode, since 0.7.3 let a client write them in a file, and `created`, `created_by`, `updated_by` and `client` where the mode is `warn` or `off`. Until that change, `joedocs check` lists each file whose `created_by_key` the server did not record, as a note (not a problem), and `search_documents` still finds the file by it. Before upgrading, find such files with `search_documents` and a filter such as `{"created_by_key": {"exists": true}}` or `{"created_by": {"exists": true}}` (a hit with a `file`), and move each value to another name with `change_document_front_matter` and `file`.
- **A new `[skills]` section,** for a server admin's own skills: `skills.dir` (empty by default: none) and `skills.extension` (default `true`, the Skills extension on). A `skills.dir` that cannot be read safely stops `serve` and is a problem for `joedocs check`. See [Skills](deployment.md#skills). 0.7.3 refuses to start with a key it does not know, so remove the section before going back.

### 0.7.2 to 0.7.3

- **Take the backup in step 1 first.** 0.7.3 changes the database (migration 17, below), and going back to 0.7.2 means restoring that backup.
- **Migration 17** runs on the first start, making the database version 17: it gives every user a global role and adds the `project_roles` table, empty, and two columns, `email` and `email_validated_on`, empty: an admin may set a user's email (below), and validating it is for a later release. Nothing is dropped or rewritten, and the vault is untouched. 0.7.2 refuses a version 17 database, so going back means restoring the backup from step 1.
- **Every existing user becomes a global admin,** so nothing changes for them until an admin says otherwise, and `joedocs user create` still makes an admin unless `--role` names another role; the web interface's Create user asks, with `reader` chosen. With `--server`, `user create --role` needs a 0.7.3 server: an older one is not sent the role, the command says to upgrade it, and nobody is created. An admin token counts as a global admin on the admin API's projects and keys routes, so it can set project roles (`POST /admin/v1/projects/{name}/roles`); the users routes refuse it (`403 user_required`), as before, so it cannot change a person's global role, disable them or reset their authenticator. API keys and their grants have no role and are unchanged: what an agent may do over MCP stays as it was.
- **Set roles where you want them** ([Roles](reference/roles.md)): a user's global role (`admin`, `writer`, `reader` or `no_access`) on the user's own page (open it from the Users page, which no longer has a Role column or actions) or with `joedocs user role NAME ROLE`, and a role on one project (`admin`, `writer`, `comment_only`, `reader` or `no_access`) on that page, in the project page's Roles section or with `joedocs project role NAME USER ROLE` (`--clear` to remove it). Making a user a global admin clears their project roles. Nobody changes their own global or project role, disables themselves or resets their own authenticator, in the web interface or the admin API (`400`): another signed-in admin does it, or `joedocs user` and `joedocs project` on the server. An admin token can set project roles through the admin API, but not a person's global role, state or authenticator (`403 user_required`). A project's owner must be an admin of it, and the last active global admin keeps the role; their password and authenticator are reset only on the server (`joedocs user reset-password`, `reset-totp`), not remotely. From then on the web interface and the admin API show each person only what their role allows, and refuse the rest with `403 role_required` (exit `77` in client mode); a `no_access` project is hidden.
- **Sessions end when unused:** a session now lasts at most `admin.auth_session_lifetime_expiry` hours (default 168, a week) and ends after `admin.auth_session_idle_expiry` hours without use (default 24), whichever comes first, for the web interface and the command line alike. What a page does on its own (the Board's and a document's live updates) is not use, so a browser tab left open no longer keeps a session alive; a page that needs reloading (a document's first Mermaid diagram, a Board whose filters the configuration no longer has) says so with a **Reload** button instead of reloading itself. A session open at the upgrade keeps the end it was given, and the idle limit applies to it at once, counted from its last use, so one unused for longer than that has ended (sign in again); new sessions take both limits.
- **A user's email:** `joedocs user email NAME EMAIL` (or `--clear`), the user's page and `POST /admin/v1/users/{name}/email` set it, and `joedocs user list` gains two last columns, `ROLE` then `EMAIL`; scripts that read the earlier columns keep working.
- **`admin.session_hours` is deprecated** and has no effect: a config file that sets it still starts the server, with a warning (`serve` logs it, and `joedocs status` and `joedocs check` show it, `check` exiting `1`). Replace it with the two keys above, or remove it. It is removed in 1.0.
- **`joedocs check` warns about a vault others may write:** on Linux and macOS, every vault directory and file the group or other users may write is listed (ten, and the count) and counts as a problem, so `check` exits `1` until it is fixed. A store created by JoeDocs with the usual umask (`0022`) has none. If yours is shared on purpose, see [Keeping the vault to JoeDocs](deployment.md#keeping-the-vault-to-joedocs); `chmod -R go-w <home>`, as the server's account, clears the warning.
- **A new default type, `briefs`,** for the briefs users write for agents in the web interface, added last to the built-in `documents.types`. A `config.toml` that sets `[documents] types` keeps exactly its own list: add `"briefs"` there to use it. Nothing else changes for such a server: `documents.editable_types` (new, default `briefs` and `notes`) drops the default's names a server does not list, so it starts with `notes` editable.
- **Line breaks show:** the web interface now shows a single line break inside a paragraph, a quote or a callout as a new line, as Obsidian does. Documents are not rewritten, so text that agents wrapped at a fixed width (as the skills' templates did before 0.7.3) shows its breaks; nothing needs doing, and rewrapping is optional.
- **Signed-in users write in the web interface:** every signed-in user may now edit and create documents of the types in `documents.editable_types` (`notes` and `briefs` by default), revert any document to an earlier revision, and write a project's `AGENTS.md` and `ABOUT.md`, each change a revision written as that user, as far as their role allows (a writer or above edits and reverts, a project's admins write its `AGENTS.md` and `ABOUT.md`); an admin token's session still only reads. To keep document text out of the editor, set `editable_types = []`: Revert and a project's files stay available.
- **The skills:** reinstall them, or update the plugin. Their templates now keep each paragraph on one line, and `joedocs-idea-architect` and `joedocs-planner` take briefs as sources and need 0.7.3.
- **Code is highlighted, a new key on by default:** a fenced code block that names its language (` ```python `) is now coloured in the web interface, by highlight.js, which JoeDocs serves itself and the browser loads only for a page with such a block. To show code as before, set `[admin] web_code_highlighting = false` (`JOEDOCS__ADMIN__WEB_CODE_HIGHLIGHTING=false`). 0.7.2 refuses to start with a key it does not know, so remove it before going back.

### 0.7.1 to 0.7.2

- **Names starting with `~` are reserved:** a document's comments live in its folder's `~comments/`, so the tools refuse a file or folder name, or a title, starting with `~` (`invalid_argument`). After upgrading, `joedocs check` lists any existing sub-file or title that starts with `~` as a problem; rename the document, or move the file out with `joedocs document move-file`. A key file (the server's or a project's `.joedocs.toml`) may no longer list a file pattern with a part starting with `~`, such as `~drafts/*`: in a key file written before, such a pattern is left out of the key list and the rest of the file stays in force. `joedocs check` (which counts each as a problem, so it exits `1` until it is removed), `joedocs front-matter check` and the project page's Fix front matter keys dialog list each one; remove it from the key file (`joedocs front-matter put`, or the web editor), since a key file with one cannot be written again.
- **Migration 15** runs on the first start, making the database version 15: it adds the `comments` table, its search index and each document's comment counter, empty until the first comment. **Take the backup in step 1 first:** going back to 0.7.1 means restoring it, because 0.7.1 refuses a version 15 database, and once a comment is written 0.7.1 also refuses the history (a comment commit carries the new `JoeDocs-Comment` trailers, which its `reindex` does not know).
- **Migration 16 and a one-time index rebuild:** migration 16 makes the database version 16, adding the links table (every wiki link, bare ID and quick link in the text of each live file and comment, for the link map's incoming links) and each sub-file's first heading (for quick links' labels). Only a rebuild can fill them, so the first start of 0.7.2 rebuilds the index from the history once, before the server listens, as `joedocs reindex` does; it took under a second on a test store of 319 documents and 1,126 revisions, and grows with the history. Until then quick links to files are labelled by their path. Going back to 0.7.1 means restoring the backup from step 1, because 0.7.1 refuses a version 16 database.
- **Comments are files of their document's folder**, `~comments/<n>.md`, kept in the history like every other file; the whole-store `backup` holds them, `reindex` rebuilds their rows, and `joedocs check` reports a comment file changed or removed by hand. Only an administrator removes or restores one: `joedocs comment remove` and `restore`, the admin API, or the web interface.
- **Key files with `short_form`:** a key file may now give a file pattern a short form for quick links (`((JD-137/AMD01))`). JoeDocs 0.7.1 cannot read a key file that uses one; going back to 0.7.1 means restoring the backup from step 1 in any case, which holds the key files as they were.
- **Reinstall the agent skills** to pick up 0.7.2's: `joedocs-builder`, `joedocs-planner`, `joedocs-code-review`, `joedocs-issue-log` and `joedocs-idea-architect` read and post comments, and need JoeDocs 0.7.2 or later, so **upgrade the server first**. The other skills still need 0.7.1. With the Claude Code plugin, update it.

### 0.7.0 to 0.7.1

- **Migration 14** runs on the first start, making the database version 14: it adds when each document's status last changed and who changed it, empty for existing documents. **Take the backup in step 1 first:** going back to 0.7.0 means restoring it, because 0.7.0 refuses a version 14 database (`database schema version 14 is newer than this build supports (13)`). Changes made after the backup are lost ([going back](#4-going-back)).
- **Approval provenance:** every new document, and every change to a main file's `status` (by an agent, the web interface or a restore), now writes two server keys to its front matter, `status_changed` (the time) and `status_changed_by` (the key's or user's name), whether the status workflow is on or off. Clients cannot set or remove them (`invalid_argument`, as for the other server keys). Existing documents are not rewritten: they gain the keys at their next status change. `joedocs check` reports nothing new.
- **Old keys named `status_changed` or `status_changed_by`:** before 0.7.1 these were ordinary custom keys, so a document may hold them with values the server never stamped. They are not taken for provenance, but a write to a file that holds one is refused (`invalid_argument` on `front_matter`, naming the key), because the server would replace it. **After installing 0.7.1 and before the first `serve`, run `joedocs front-matter check`**; when it reports anything, run `joedocs front-matter check --fix`, which keeps each such value, whatever its type (a string, a number, a boolean or a list), in its place as `x_status_changed` or `x_status_changed_by`, or as `x_status_changed_2` (and so on) when the file already has that name (see the next notes). Restoring a revision from before 0.7.1, and restoring a document archived by 0.7.0, keep such values the same way, as `x_` keys. From 0.7.1 a sub-file cannot set either name, whatever `documents.front_matter_keys` says: a client that wrote them on a sub-file gets `invalid_argument` and should use an `x_` key.
- **A new default status, `in-progress`,** between `approved` and `done`, for approved work being done, in `review`'s colours; the default order is now `draft`, `review`, `approved`, `in-progress`, `done`, `parked`, `superseded`, `rejected`, which the Board's columns and status filter follow. It is added only where the built-in list is used: a `config.toml` that sets `[documents] statuses` keeps exactly its own list, so add `"in-progress"` there to use it (the planner and builder skills keep 0.7.0's behaviour without it).
- **The Board lights the active statuses by default** (`documents.active_statuses`, default `draft`, `review`, `approved`, `in-progress`): **Active only** replaces Open only, and `parked` is no longer lit by default. A server with its own statuses keeps the default's names it lists, and when it lists none of them the Board lights every status not closed, as in 0.7.0. `documents.closed_statuses` is unchanged. 0.7.0 does not know `documents.active_statuses` and refuses to start with it, so remove it before going back.
- **The status workflow is off by default:** nothing about status changes is refused until you turn it on with `[status_workflow] enabled = true` (or `JOEDOCS__STATUS_WORKFLOW__ENABLED=true`). While it is on, an agent's status change must follow the transitions and give a reason in `summary`, and a signed-in user can change a status from a document's page. The defaults allow everything the bundled skills do; see [the configuration guide](configuration.md#the-status-workflow).
- **Reinstall the agent skills** to pick up 0.7.1's: they give a reason with every status change, and the planner and builder move a plan through `in-progress` and `review`. They need JoeDocs 0.7.1 or later (0.7.0 refuses the reason they send), so **upgrade the server first**, then reinstall the skills; a computer whose agents still use a 0.7.0 server keeps 0.7.0's skills.
- **Fix the front matter the key list reports:** after upgrading, run `joedocs front-matter check` (`-p PROJECT` for one project). It lists each document and file whose front matter breaks the key list and what `--fix` would do; `joedocs front-matter check --fix` then renames every key the list refuses to `x_<key>`, keeping its value, in one commit per project, and reports what it leaves (an `x_<key>` already set or unusable, a missing required key); a legacy `status_changed` key is always renamed, to the next free `x_status_changed_<n>` when `x_status_changed` is taken. A key file that no longer merges (a 0.7.0 `.joedocs.toml` that lists a key 0.7.1 reserves, such as `status_changed`) is reported as left out of the key list, and `--fix` changes nothing in the projects whose list it belongs to until you fix or rewrite it (`joedocs front-matter put`). Run the same command again with `--fix`: the hint at the end of the check keeps its `-p`. It is also on the admin API (`--server` works; `POST /admin/v1/front-matter/fix` needs an explicit body, `{"project": "p"}` or `{}` for every project, and refuses an empty body or a repeated `project`) and on each project's page, as **Fix front matter keys** in its Actions menu.
- **New history trailers:** a key fix writes `JoeDocs-Keys-Fixed`, and every revision that stamps the approval provenance (creation, a status change) writes `JoeDocs-Status-Changed`, from which `reindex` rebuilds it. 0.7.1's `reindex` replays both; 0.7.0's refuses the history as a newer JoeDocs's, so after the first new document or status change, going back means restoring the backup.

### 0.6.9 to 0.7.0

0.7.0 has breaking changes for agents and for what is stored. Read this note through before you upgrade.

- **Migration 13** runs on the first start, making the database version 13: it adds an owner to each project, empty until set. **Take the backup in step 1 first:** going back to 0.6.9 means restoring it, because 0.6.9 refuses a version 13 database (`database schema version 13 is newer than this build supports (12)`), and also because 0.6.9's `reindex` refuses the conversion commit below. Changes made after the backup are lost ([going back](#4-going-back)).
- **Every document becomes multi-file.** On its first start, `serve` writes a second backup, `<storage.state_dir>/backups/before-0.7.0-convert-<UTC time>.tgz` (mode `0600`), then converts every live single-file document to a folder (`<type>/<Title>/<Title>.md`) in one history commit, "Convert N single-file documents to multi-file", with a `convert` revision for each; IDs, front matter, bodies and history stay, and `git log --follow` follows each file. Its log says how many it converted and names the backup. If that backup cannot be written, `serve` stops (exit `74`) and converts nothing: free the space or fix the permissions and start it again. A document whose file was changed by hand, or for which no folder name is free (both `<Title>/` and `<Title> (<ID>)/` already taken by other documents), is left as a single file and `serve` still starts, logging a warning for it (with no backup when nothing else converts): `joedocs check` lists it, and once it is resolved (the file, or a rename), `joedocs document convert --all` (on the server, service stopped or not) converts what is left, with its own backup first. An archived single-file document comes back multi-file when it is restored. To convert before starting the service, run `joedocs document convert --all` yourself after installing 0.7.0. Obsidian links to a title keep working, since the main file is a folder note.
- **New documents are always multi-file.** `new_document`'s `multifile` parameter is accepted and ignored until 1.0, so older agents and skills keep working.
- **Front matter keys are checked.** Every write now checks the front matter keys it sets or removes against a key list: the built-in list, extended or limited by `.joedocs.toml` key files at the vault root and in each project's folder. By default (`documents.front_matter_keys = "reject"`) a key that is not on the list, an old name of a listed key (such as `related_plan`, now `related_plans`), or a value the list does not allow is refused with `invalid_argument` (`field: "front_matter"`, `key`, and `use` naming the key to write instead of an old name), and nothing is written. Keys starting with `x_` are agents' and users' own and always allowed. Keys a write leaves alone are not checked, so existing documents keep working until a write touches a key the list does not allow. See [Front matter keys](reference/documents.md#front-matter-keys).
  - **Find the keys the list does not allow:** after installing 0.7.0 and before starting the service, run `joedocs check` (it opens the store, so the database migrates as on a start: take the backup first). It lists each document and file whose front matter breaks the list, and the single-file documents still to convert, and exits `1` while there are any; run it again after the upgrade. A script that runs `check` (a timer or a health job) reports problems until they are resolved.
  - **Allow a key:** add it to the server's key file (`joedocs front-matter put`) or a project's (`joedocs front-matter put --project NAME`), or on the web interface's Front matter keys page or the project's page. `joedocs front-matter default` prints the built-in list in the same format, and `joedocs front-matter show -t TYPE [-p PROJECT]` the merged list.
  - **Move a key to its official name:** `joedocs front-matter rename -p PROJECT OLD NEW` renames it in every live document and file of the project in one commit, or use **Rename a front matter key** on the project's page. A single value moving to a list key becomes a one-item list, so the 0.6.9 review skill's `related_plan: JD-31` becomes `related_plans: [JD-31]`.
  - **To upgrade first and tidy up later,** set `documents.front_matter_keys = "warn"` (`JOEDOCS__DOCUMENTS__FRONT_MATTER_KEYS=warn`): writes go through and their results list the problems in `warnings`. `"off"` checks nothing. 0.6.9 does not know the key and refuses to start with it, so remove it before going back.
- **New history trailers:** a key rename writes `JoeDocs-Key-Renamed`, and the conversion `JoeDocs-Converted` and `JoeDocs-Converted-Path`. 0.7.0's `reindex` replays them; 0.6.9's refuses the history as a newer JoeDocs's, which is one more reason going back means restoring the backup.
- **Reload every agent after the upgrade.** The MCP tools changed (the new `list_front_matter_keys`, the key checks, `multifile` ignored, new fields in `get_project`), and an agent reads the tool list and the server's instructions only when it connects: restart Claude Code and other clients, or reconnect their MCP server. Install the 0.7.0 agent skills too ([docs/skills](skills/README.md), or update the `joedocs` plugin's marketplace): they write only official key names, need 0.7.0, and no longer send `multifile`. Skills from 0.6.9 and earlier write keys 0.7.0 refuses (`related_plan` on reviews, `model` on ideas).
- **Project fields:** `joedocs project set NAME --git-origin URL --agent-profile TEXT --owner USER` (or **Edit project fields** on the project's page) gives agents a project's code location, the agent to use and its owner, through `get_project`. `git_origin` and `agent_profile` live in the project's `.joedocs.toml`, `owner` in the database.
- **A new configuration key, `documents.front_matter_keys`** (`reject`, `warn` or `off`; default `reject`).
- **Restoring a backup from before 0.7.0** with 0.7.0 works: `backup --restore` says the backup has single-file documents and that `serve` converts them when it starts, and counts the front matter the key list reports in a note, exiting `0`; `joedocs check` lists that front matter afterwards.
- **New commands, routes and pages:** `joedocs front-matter show | get | put | rename | default`, `joedocs project set`, `joedocs document convert --all`; admin API routes under `/admin/v1/front-matter` and `/admin/v1/projects/{name}/fields`; the web interface's Front matter keys page (`/admin/front-matter`, linked from Projects) and, on each project's page, its fields, its key file and three new actions. Behind a reverse proxy they need nothing new: they are ordinary requests under `/admin/`. See the [reference](reference/index.md).

### 0.6.8 to 0.6.9

- **No migration:** the database stays at version 12, so going back to 0.6.8 needs no restore.
- **The command line's HTTPS** (client mode, `--server https://...`) now uses rustls with the aws-lc-rs provider and offers the post-quantum hybrid key exchange X25519MLKEM768 first, keeping X25519 and the other classical groups for servers without it. Nothing to configure; a server that offered only classical groups still connects. To have the key exchange in front of your server too, see the TLS notes in the [deployment guide](deployment.md).
- **The web interface:** a document's page shows its "Linked documents" map between its title and its tabs.
- **No change** to the configuration, the MCP tools' names and parameters, the admin API or the agent skills.

### 0.6.7 to 0.6.8

- **Migration 12** runs on the first start, making the database version 12: it adds an index of titles, aliases and sub-file paths for the top bar's suggestions, filled from the search index, so no reindex runs. Nothing existing changes. **Take the backup in step 1 first:** going back to 0.6.7 means restoring it, because 0.6.7 refuses a version 12 database (`database schema version 12 is newer than this build supports (11)`), and changes made after the backup are lost ([going back](#4-going-back)).
- **`title:` and `body:` in searches:** `title:word` now finds the word in titles and aliases only, and `body:word` in the text only, on the Search page, in `search_documents` and in `joedocs search`. Until 0.6.7 they were searched as text (`title:x` as the phrase `title x`); a saved query or an agent that relied on that now searches one column. Any other `word:` is searched as text, as before.
- **The web interface:** the top bar's search box suggests documents as you type, and `/` puts the cursor in it; **Keyboard shortcut: / to search** in the username menu turns `/` off for a browser. On a phone, the menu opens right under the top bar wherever the page is scrolled.
- **No change** to the configuration, the MCP tools' names and parameters, the admin API or the agent skills.

### 0.6.6 to 0.6.7

- **No migration:** the database stays at version 11. Going back to 0.6.6 is a reinstall of the 0.6.6 binary, with no restore, once the configuration has nothing 0.6.6 does not know (next item).
- **A new configuration key, `admin.web_current_key_names`** (`JOEDOCS__ADMIN__WEB_CURRENT_KEY_NAMES`, default `false`): set it to `true` to have the web interface show a renamed API key's current name beside the name documents and history recorded. 0.6.6 refuses to start with a key it does not know, so remove it before going back.
- **Two reserved front matter names:** documents an API key writes now record its ID in `created_by_key` and `updated_by_key`, server-owned keys that clients cannot set. A client write that sets either key is refused; use another name for it. Going back to 0.6.6 keeps the two keys in the documents as ordinary ones. If your documents already use either name for a key of their own, 0.6.7 treats it as the server's: `created_by_key` stays as written, and the next write replaces `updated_by_key` with the writing key's ID, or removes it for a write without a key (the web interface, the command line). Rename them before upgrading, while 0.6.6 still treats them as ordinary keys (0.6.7 refuses to set or remove them): find them with `search_documents` and the filter `{"created_by_key": {"exists": true}}`, then `{"updated_by_key": {"exists": true}}`, and rename the key in each main-file hit (`change_document_front_matter`: set the value under a new name and remove the old one). Skip hits in a sub-file (a hit with a `file`): only a main file reserves the two names, so a sub-file's keys of those names stay ordinary keys in 0.6.7.
- **The web interface:** each menu page's icon in its title, a side menu panel in its own shade, and a button that folds the menu to its icons. The panel's colours are generated from each theme's palette, so theme files need no change (see [the themes guide](theme.md)).
- **No change** to the MCP tools' names and parameters, the admin API or the agent skills.

### 0.6.5 to 0.6.6

- **No migration:** the database stays at version 11. Going back to 0.6.5 is a reinstall of the 0.6.5 binary, with no restore, once the configuration has nothing 0.6.5 does not know (next item).
- **Three new configuration keys** for the web interface's themes: `admin.web_theme_light` and `admin.web_theme_dark` (`JOEDOCS__ADMIN__WEB_THEME_LIGHT`, `JOEDOCS__ADMIN__WEB_THEME_DARK`, both `joedocs` by default), the server's default light and dark themes, and `admin.web_themes_dir` (`JOEDOCS__ADMIN__WEB_THEMES_DIR`, empty by default: the `themes` directory beside the config file), a directory of extra palettes. You need not set any of them: with none set, every page looks as in 0.6.5. A key naming no theme of its mode, or a bad file in the directory, stops `serve`, so run `joedocs check` after changing them and before restarting. Run it on the server, with the service's config file and environment: a `joedocs check` on a client machine asks the running server, which does not see a key changed since it started. **Before going back to 0.6.5**, remove the three keys from `config.toml` and drop their environment variables, if you set any: 0.6.5 does not know them and refuses to start ([configuration](configuration.md)).
- **Users' own themes:** each signed-in user can choose their light and dark themes on the Account page's new Appearance tab. The choice is kept in their web interface settings (`theme_light` and `theme_dark`); 0.6.5 ignores those, so going back needs nothing done to them ([themes](reference/admin-web-interface.md#themes)).
- **No change** to the MCP tools, the admin API or the agent skills.

### 0.6.4 to 0.6.5

- **No migration:** the database stays at version 11. Going back to 0.6.4 is a reinstall of the 0.6.4 binary, with no restore, once the configuration has nothing 0.6.4 does not know (next item).
- **A new configuration key, `admin.web_text_width`** (`JOEDOCS__ADMIN__WEB_TEXT_WIDTH`, default `100`): the widest a document's text runs in the web interface, in characters, from 40 to 400, or `0` for no cap. You need not set it. **Before going back to 0.6.4**, remove it from `config.toml` and drop the environment variable, if you set either: 0.6.4 does not know the key and refuses to start ([configuration](configuration.md)).
- **API keys can be reactivated** (`joedocs key reactivate NAME`, `POST /admin/v1/keys/{name}/reactivate`, the revoked key's page): the key comes back with a new token, shown once, and its grants; the revoked token never works again. The refusals for a revoked key now say to reactivate it; their codes are unchanged.
- **The web interface:** icons in the side menu; a fixed or full width button beside the light or dark one, remembered per browser; and on a phone a two-row top bar, where `☰ JoeDocs` opens the menu.
- **No change** to the MCP tools or the agent skills.

### 0.6.3 to 0.6.4

- **Migration 11** runs on the first start, making the database version 11: it adds a table of the names each API key gave up by a rename, and a `target_key_id` column on the audit log, the key an admin action was done to. Nothing existing changes; audit entries from before have no target. **Take the backup in step 1 first:** going back to 0.6.3 means restoring it, because 0.6.3 refuses a version 11 database (`database schema version 11 is newer than this build supports (10)`), and changes made after the backup are lost ([going back](#4-going-back)).
- **`${` in front matter:** a string value an MCP client writes may now hold `${api_key_name}`, `${client}` or `${now}`, which the server fills in. Any other `${` (an unknown name, capitals, spaces, no closing `}`) is refused with `invalid_argument`, naming the key; write `$${` for a literal `${`. A client that wrote `${` as plain text before gets this error now. Values already stored are not changed ([front matter](reference/documents.md#front-matter)).
- **API keys can be renamed** (`joedocs key rename`, `POST /admin/v1/keys/{name}/rename`, the key's page). The token keeps working, so nothing on the client changes. A name a key has had is never used again, by any key.
- **The web interface:** each API key has a page (`/admin/keys/{name}`), where its grants, Rename, Rotate and Revoke now are; the API keys table only lists and creates keys. A document page's right panel stays in view on wide screens, and the diagram viewer closes on a click outside the picture.
- **Reinstall the agent skills** from `docs/skills` (or update the plugin): the planner records `signed_off_via` at sign-off, and the idea architect pages through a critique file's history.

### 0.6.2 to 0.6.3

- **Migration 10** runs on the first start, making the database version 10: it adds a `web_ui_config` column to the users table, which holds each signed-in user's project sets and which one is active. Nothing existing changes. **Take the backup in step 1 first:** going back to 0.6.2 means restoring it, because 0.6.2 refuses a version 10 database (`database schema version 10 is newer than this build supports (9)`), and changes made after the backup are lost ([going back](#4-going-back)).
- **No change** to MCP, the command line, the configuration or the admin API.
- **The web interface:** project sets, made on Your account's Project Sets tab and switched in the username menu, which is now a popover that closes on a click elsewhere; the Account page is two tabs of cards (`/admin/account` and `/admin/account?tab=security`), with the password form in a dialog. Search and Archive have Documents' filter parts, and an address naming an unknown project, type or status is refused with `400` on both (Search answered `404` for an unknown project); Archive's order is in its View menu and the address, so its column headers no longer sort it. Earlier Search and Archive addresses show the same results. The Board's and Documents' remembered views are kept per set; under All Projects you keep the ones from before.
- **Reinstall the agent skills** from `docs/skills` (or update the plugin) to get the idea architect's fix for reading critique rounds (JD-93).

### 0.6.1 to 0.6.2

- **No migration:** the database stays at version 9, and a project's own files (`AGENTS.md`, `ABOUT.md`) live in the vault and its history, so going back to 0.6.1 needs only the older binary (no backup restore). 0.6.1 does not know the files: its `joedocs check` lists them as unknown files and exits `1` while they are there, its `reindex` skips their commits, and nothing else changes. 0.6.2 uses them again when you upgrade.
- **MCP:** two new tools, `get_project` and `update_project`, and `list_projects` gives each project's `revision`. Clients that list tools see them after reconnecting.
- **Reinstall the agent skills** from `docs/skills` (or update the plugin), so they read and follow each project's `AGENTS.md`, and to get `joedocs-idea-critic`.
- **The web interface:** a Project page for each project, which project names now open (also from a document's breadcrumb, which used to open the project's document list); the `AGENTS.md` notice on the Board, the Overview and the Project page; in every dialog, Enter now carries out its action instead of cancelling.

### 0.6.0 to 0.6.1

- **No migration:** the database stays at version 9, so going back to 0.6.0 needs only the older binary (no backup restore). A signed-in user's recently viewed documents are kept as marks in the table 0.6.0 added for stars; 0.6.0 reads only stars from it and ignores them.
- **MCP, CLI and admin API results** now always carry `multifile` in a document object, `false` for a single-file document, where 0.6.0 left the key out. A client that tested for the key's presence should test its value.
- **`serve`'s log** starts with `starting JoeDocs 0.6.1`, and the `listening` line carries `version`. Its standard output (the endpoint lines scripts read) is unchanged.
- **The web interface:** the Overview has Needs attention, Starred and Recently viewed, and its Health card now holds the index's state (the Index card is gone); the Board has Only starred (`?starred=1`, signed-in users only; refused with `400` for an admin token's session); multi-file documents show 🗃️ beside their ID.

### 0.5.7 to 0.6.0

- **Migration 9** runs on the first start, making the database version 9: it adds the table of users' private marks on documents (their stars). Nothing existing changes. **Take the backup in step 1 first:** going back to 0.5.x means restoring it, because 0.5.x refuses a version 9 database (`database schema version 9 is newer than this build supports (8)`). As with any restore, changes made after the backup are lost ([going back](#4-going-back)).
- **`INDEX.md` is no longer maintained.** On its first start (and on `reindex`), 0.6.0 replaces each `INDEX.md` left in a project folder or a multi-file document's folder with a short notice that it is no longer maintained, once, and never creates one again. Delete them when you like. They were never in the history, so neither the notice nor deleting them is a change there. If you browsed the vault through them in Obsidian, use the web interface's Documents page, or `joedocs list` and `joedocs search`.
- **`documents.index_file` is deprecated** and has no effect. A config file or a `JOEDOCS__DOCUMENTS__INDEX_FILE` override that still sets it starts the server, with a warning in `serve`'s log, `status` and `check`. **While it is set, `joedocs check` exits `1`**, so a script that runs `check` (a timer or a health job) reports a problem until you remove the key. Remove it from `config.toml`, or the override from the service's environment, at the upgrade; 0.5.x does not need it either (it defaults to on there).
- **`joedocs status` and `joedocs check`** no longer print `INDEX.md` lines. `GET /admin/v1/status` keeps its `stale_index_files` field, now always `[]`, until 1.0.
- **`reindex` refuses history from a newer JoeDocs:** a history commit with a `JoeDocs-` trailer or a `JoeDocs-Action` this version does not know stops the rebuild before anything is replaced (exit 70), and `check` reports it. Every history 0.5.7 and earlier wrote still rebuilds, and 0.6.0 writes no new trailer or action, so going back from 0.6.0 to 0.5.7 (with the backup restored) is not affected. From now on, running an older JoeDocs over a newer one's history refuses instead of rebuilding a wrong index.
- **The web interface:** the document page's Actions menu has moved to the right end of the breadcrumb's line and closes like other menus; it now has Print (`/admin/documents/{id}/print`, opened in a new tab) and Download. Signed-in users can star documents and filter Documents with "Only starred" (`?starred=1`); sessions signed in with an admin token have no stars, and `starred` is refused for them (`400`). Diagrams open full-window, and the side panel's sections fold. Behind a reverse proxy, the print page and the star route need nothing new: they are ordinary requests under `/admin/`.
- **The README** now says what to expect from upgrades before 1.0: an upgrade may need migration steps, listed here, and going back means restoring a backup taken before it.

### 0.5.6 to 0.5.7

- **No migration:** the database stays at version 8, so going back to 0.5.6 needs only the older binary, with the notes below.
- **A new key, `admin.use_plantuml_cli`** (default `false`): with it on and `plantuml` on the service's `PATH`, the web interface draws PlantUML diagrams on the server ([deployment](deployment.md#6b-admin-web-interface)). Nothing needs setting. Going back to 0.5.6, remove the key from `config.toml` (or its `JOEDOCS__ADMIN__USE_PLANTUML_CLI` override) first: 0.5.6 does not know it and refuses to start.
- **The diagram cache, `<state_dir>/cache/plantuml/`,** is new. It holds each diagram's source and drawing, is not in backups, and is safe to delete at any time (the next view draws again). After going back to 0.5.6 nothing uses it; delete it.
- **The MCP file tools convert single-file documents:** `new_document_file` and `write_document_files` on a single-file document now make it multi-file (a `convert` revision, then the file change) instead of refusing, so such a call raises the revision by two. A client that relied on the refusal to stay away from single-file documents should check `multifile` first.
- **`rename_document` with `rewrite_links: true`** writes one commit for the renamed document and every document whose links it rewrote, with new `JoeDocs-Relinked` and `JoeDocs-Relinked-File` trailers and the action `relink`. 0.5.7's `reindex` replays it. **0.5.6 cannot:** after such a rename, do not run 0.5.6's `joedocs reindex` (0.5.6 `serve` also runs it on start when the database is lost or behind the history). Checked on stores written by 0.5.7, 0.5.6's `reindex` either refuses (`cannot rebuild the index from history commit ...`, exit 70, the index left as it was) or, for a single-file document renamed while the rewritten document was not changed again, rebuilds the index without that document's `relink` revision and reports its file as differing from the history, so writes to it are refused. The vault and the history are never changed. If that happened, install 0.5.7 again and run `joedocs reindex`, which rebuilds the index with no problems. Renames without `rewrite_links` write the same commits as before.
- **The web interface:** Documents has the Board's Filters bar and View menu and lists one project, several or all. Its address takes comma-separated values (`?project=a,b`), every 0.5.6 Documents address still works, and a bare `/admin/documents` now shows every project instead of the first. An unknown project there is refused with `400` (it was `404`). Search and Archive choose their project with a searchable picker, and Audit's quick filters are pills with chips for the filters that leave rows out; their addresses are unchanged. A remembered Documents view keeps working. Going back to 0.5.6, a Documents link or remembered view with several values in a key is refused there (0.5.6 reads `a,b` as one project name); open the bare `/admin/documents`.
- **`list_documents` takes several projects or `"*"`.** One project name works exactly as before. A client that sends a list, comma-separated names or `"*"` to a 0.5.6 server gets an error, since 0.5.6 takes one name only.
- **`joedocs status`** has a new line, `PlantUML diagrams: ...`, and the admin API's `/admin/v1/status` a new `diagrams` field.
- **`cargo binstall joedocs`** installs the release archive without compiling (Linux x86_64 and aarch64, Apple silicon Macs).

### 0.5.5 to 0.5.6

0.5.6 gathers the pre-releases `0.5.6-dev`, `0.5.6-rc.1`, `0.5.6-rc.2` and `0.5.6-rc.3`. Those were held back from crates.io and Homebrew by RustSec advisory RUSTSEC-2026-0543, which `rmcp` 3.12 removes from the dependency tree. The pre-release a change first came in is marked below.

From one of the pre-releases, nothing changes for the data. A pre-release installed with `cargo install --git ... --tag` is replaced once with `cargo install joedocs --locked --force`, because Cargo will not replace a git install with a crates.io one without `--force`. Later upgrades need no `--force`.

- **Nothing changes for a server's data:** no migration; the database stays at version 8, so going back to 0.5.5 needs only the older binary. No configuration key, MCP tool or admin API route changed. The bundled SQLite is now 3.54.1, which reads the same database files.
- **A second stream through a reverse proxy (0.5.6-rc.1):** a document's latest revision keeps a stream open at `/admin/documents/{id}/stream`, sent like the Board's (`X-Accel-Buffering: no`, a comment line every 15 seconds), so the proxy rule for `/admin/board/stream` in 0.5.5 applies to it too. Board and document pages share the 32 open streams.
- **The Board** also shows 🏗️ for plans whose `implementation_status` is `waiting-for-user` or `fixing`.
- **Board addresses (0.5.6-rc.2):** several values of `project`, `type`, `status` or `collapse` are now one comma-separated key, and values at their defaults are left out. Links and remembered views in the old repeated-key form still work, and are rewritten at your next change. An address naming an unknown project, type or status, or an unknown `group`, `sort` or `dir`, is now refused with `400`, and its page offers **Reset the Board's view**. Going back to an older version reads a comma-separated value as one name, so a Board link with several values written by 0.5.6-rc.2 filters to nothing there; open the bare `/admin/board`. The Board's **Reset filters** button is now **Reset view** in its actions menu.
- **Container images (0.5.6-rc.3):** each release now publishes `joeworks/joedocs` and `ghcr.io/joelee/joedocs` ([Docker installation](docker.md)); a release is tagged `X.Y.Z`, `X.Y` and `latest`, and a pre-release only its exact version. The image's defaults are new, and apply to this repository's `compose.yaml` too: the admin API and web interface are on (`JOEDOCS__ADMIN__ENABLED` and `JOEDOCS__ADMIN__WEB_UI`, still reachable only through the loopback port it publishes), and on a store with **no users** the first start creates the user `admin` and prints its one-time password in the logs (`JOEDOCS_INITIAL_ADMIN=` turns that off). A store that has users is left as it is. The container's command is now the entrypoint `docker-entrypoint.sh` with `serve`; a `command:` or `docker run` arguments of your own that started `sh -c "joedocs ..."` now run as given, without the first-run steps.
- **Agent skills:** if you installed the skills from `docs/skills/`, copy them again. New plans are multi-file documents (the plan, `builder/steps.md`, `builder/log.md`, and amendments); plans written before stay single-file and keep working as before. The four research skills (`joedocs-research-coordinator`, `-scout`, `-writer`, `-critic`) are new and beta; install them only if you want to try the research workflow.

### 0.5.4 to 0.5.5

- **No migration:** the database stays at version 8.
- **New keys with defaults:** `documents.closed_statuses`, `admin.board_refresh_ms` and `admin.board_preview_ms` (see [configuration](configuration.md)). Nothing needs setting. Going back to 0.5.4 needs only the older binary, but remove these keys from `config.toml` first: 0.5.4 does not know them and refuses to start.
- **The Board's stream through a reverse proxy:** `/admin/board/stream` stays open and sends a comment line every 15 seconds. A proxy must pass it through without buffering (it is sent with `X-Accel-Buffering: no`) and must not cut idle connections sooner than that.
- **`joedocs check` can now fail on configuration:** only for an empty `documents.closed_statuses` or a name in it that is not a status, both new in this release.

### 0.5.3 to 0.5.4

- **Nothing changes for a server:** 0.5.4 adds a tool for developers (`just scratch-server`) only. No migration; the database stays at version 8.

### 0.5.2 to 0.5.3

- **No migration:** the database stays at version 8, so going back to 0.5.2 needs only the older binary, not a restore.
- **A new default status, `parked`,** for work set aside to come back to later. It is added only where the built-in list is used: a `config.toml` that sets `[documents] statuses` keeps exactly its own list, so add `"parked"` there to use it. After going back to 0.5.2 without `parked` in `config.toml`, parked documents can still be read and changed, but nothing can be set to `parked`, and `list` and `list_documents` refuse `parked` as a status filter; add it to `config.toml` to keep using it.
- **The web interface requires JavaScript.** Nothing stops working in this release, but pages viewed without scripts are no longer supported.

### 0.5.1 to 0.5.2

- **No migration:** the database stays at version 8, so going back to 0.5.1 needs only the older binary, not a restore.
- **The web interface changes how it works, not what it can do:** filters apply as they change, tables sort by their headers, a document ID in the search bar opens the document, documents can be archived from their page, and the pages fit a phone. Links from 0.5.1, such as `/admin/documents?sort=title`, still work.
- **The first sign-in asks for the password first.** On the setup page and in `joedocs auth login`, a new user chooses a password before the QR code and the authenticator code. Only the order of the questions changed; flags, exit codes and the admin API are the same.

### 0.5.0 to 0.5.1

- **Migrations 7 and 8** run on the first start, making the database version 8: they add users, devices, user sessions and the sign-in lock (by user ID), and two nullable audit columns. Nothing existing changes. **Take the backup in step 1 first:** going back to 0.5.0 means restoring it, because 0.5.0 refuses a version 8 database.
- **Admin tokens keep working** and are deprecated: `joedocs login` and `admin-token` print a warning on standard error, and admin API replies to them carry a `Deprecation` header. To move to users, on the server run `joedocs user create NAME` for each administrator and give them the one-time password it prints. Each then signs in with `joedocs auth login --user NAME` (or on the web page), sets up an authenticator and chooses a password. When nobody uses an admin token any more, set `[admin] token_login = false` and restart, then revoke the tokens with `joedocs admin-token revoke`.
- **API keys have no owner in 0.5.1**, and every user is an admin: disabling a user stops their sign-in, not any key. Keys, grants and MCP clients are unchanged.
- **Three new keys:** `admin.device_days` (default 30), `admin.token_login` (default `true`) and `client.user`, with the global flag `--user`. The backup archive's format is unchanged; its database now also holds password hashes and more TOTP secrets, so keep backups as private as before.
- **Remote use of the new commands needs the server upgraded.** A 0.5.0 server answers `no such admin API route` to `auth` and `user`, and the client says to upgrade it. A 0.5.0 client keeps working with a 0.5.1 server through its admin token.

### 0.4.3 to 0.5.0

- **Migration 6** runs on the first start: admin sessions gain a kind, `api` (from `joedocs login`) or `web` (from the web interface), and every existing session becomes `api`, so `joedocs login` sessions keep working. **Take the backup in step 1 first:** going back to 0.4.3 means restoring it, because 0.4.3 refuses a version 6 database.
- **The admin web interface is off** until you set `[admin] enabled = true` and `web_ui = true` and restart; nothing changes for a server that leaves them off. Turning it on, HTTPS and proxies are in the [deployment guide](deployment.md#6b-admin-web-interface). It signs in with the admin tokens you already have.
- **Two new keys**, `admin.web_ui` (default `false`) and `admin.web_plantuml_url` (default empty). `joedocs serve` prints one more line, and `joedocs status` and `joedocs agents` one more line each, when the interface is on; the `status` JSON of `GET /admin/v1/status` gains `web_ui_enabled`.
- MCP clients, the command line and the admin API are unchanged: a 0.4.3 client works with a 0.5.0 server and the other way round.

### 0.4.2 to 0.4.3

- **No migration**, and no configuration change: install the new version and restart, as in steps 2 and 3. Going back to 0.4.2 needs no restore.
- **Prebuilt binaries:** from 0.4.3, each GitHub release has static Linux binaries (x86_64, aarch64) and an Apple silicon binary, with `SHA256SUMS` and build-provenance attestations, so an upgrade need not compile. See the [install guide](deployment.md#1-install) and the row in step 2.
- **Plain logs:** when stderr is not a terminal (the journal, `brew services` logs, a file), logs have no ANSI colour codes; `NO_COLOR` turns colour off on a terminal too. Nothing to change.
- **`JOEDOCS_API_TOKEN` is gone:** it was the template's example secret and JoeDocs never used it. `config show` no longer lists it; unset it wherever you set it (`.env`, a unit's `Environment=`). Clients' API keys are unaffected.
- **`get -f` and `get --archive`** name the path they could not write (`cannot write missing/out.md: ...`); the exit code is still `74`. `-f` is the output file; a file of a multi-file document is `-P/--part`.
- MCP clients see no change, and a 0.4.2 client works with a 0.4.3 server and the other way round.

### 0.4.1 to 0.4.2

- **No migration**, and no configuration change: install the new version and restart, as in steps 2 and 3. Going back to 0.4.1 needs no restore.
- **New commands:** `joedocs list`, `search`, `history`, `diff` and `audit` view and find documents and read the audit log, as tables or with `-j/--json`; `joedocs key ungrant` removes a key's grants; `archive list` takes `-t/--type`. Frequent options have short forms (`-p`, `-t`, `-s`, `-d`, `-k`, `-F`, `-n`, `-P`, `-j`). See the [reference](reference/command-line.md).
- **Remote use needs the server upgraded too.** The new commands use new admin API routes; a 0.4.1 server answers `no such admin API route`, and the client says to upgrade it. `archive list --type` against a 0.4.1 server is not filtered, because that server ignores the unknown `type` parameter; the `TYPE` column still shows each document's type.
- MCP clients see no change: the tools and their results are as in 0.4.1.
- **Skills:** `joedocs-code-review` now updates a review in place for a re-review of the same change. If you copied the skills into `~/.claude/skills`, copy them again (`cp -r docs/skills/joedocs-* ~/.claude/skills/`); links to a checkout pick it up.

### 0.4.0 to 0.4.1

- **No migration**, and no configuration change: install the new version and restart, as in steps 2 and 3. Going back to 0.4.0 needs no restore.
- **Fixed:** `search_documents` hits on multi-file documents carry their real `files` count.
- **Skills:** `joedocs-planner` changed and `joedocs-issue-log` is new. If you copied the skills into `~/.claude/skills`, copy them again (`cp -r docs/skills/joedocs-* ~/.claude/skills/`); if you linked them to a checkout, link the new one too.

### 0.3.x to 0.4.0

- **Database migration 5** adds multi-file documents. 0.3.x cannot open the database afterwards, so take a backup in step 1 first: `JOEDOCS backup ~/joedocs-before-0.4.0.tgz` works while the service runs.
- **The first start rebuilds the index** from the history once, because its layout changed; the log shows it, and `JOEDOCS check` then reports no problems. Existing documents and their files do not change.
- **New for agents:** multi-file documents (`new_document` with `multifile: true`) and the tools `new_document_file`, `list_document_files`, `write_document_files` and `archive_document_file`, nineteen tools in all; reconnect clients to see them. Existing tools take an optional `file`.
- **New for administrators:** `joedocs document convert`, `move-file` and `restore-file`, `get --part` and `get --archive`, and `joedocs login` asking for the server when none is set. New config key `documents.max_files` (default 500).
- **Going back** to 0.3.x means restoring the backup taken before the upgrade with the 0.3.x binary; documents written since are lost.

### 0.2.x to 0.3.0

- **Database migration 4** adds admin tokens and admin sessions. 0.2.x cannot open the database afterwards, so take the `tar` backup in step 1 before upgrading.
- **New commands:** `get`, `status`, `agents`, `backup` (with `--restore`), `admin-token`, `login` and `logout`. Nothing existing changes.
- **The remote admin API is off.** To manage the server from another machine, set `[admin] enabled = true`, restart, create an admin token with `joedocs admin-token create NAME`, enrol its TOTP secret in an authenticator app, and follow [Manage from another machine](deployment.md#6a-manage-from-another-machine). Leave it off if you do not need it.
- **For agents that maintain the server**, `joedocs agents` prints instructions filled in with this installation's paths.

### 0.1.x to 0.2.0

- No migration: 0.1.x can still open the database.
- `serve` writes `INDEX.md`, a table of the live documents, in each project folder when it starts; until then, `joedocs check` reports the files as missing. Turn it off with `[documents] index_file = false`.
