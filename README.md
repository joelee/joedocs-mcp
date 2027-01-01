<p align="center">
  <img src="docs/media/joedocs-wide.jpg" alt="JoeDocs: one home for every project's knowledge">
</p>

# JoeDocs

[![CI](https://github.com/joelee/joedocs-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/joelee/joedocs-mcp/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/joedocs.svg)](https://crates.io/crates/joedocs)
[![Licence](https://img.shields.io/crates/l/joedocs.svg)](https://github.com/joelee/joedocs-mcp/blob/main/LICENSE)

**A shared workspace for you and your coding agents: every plan, idea, issue and review, on every machine, with every change in git.**

<p align="center">
  <a href="https://youtu.be/vOn9-JgmzhU"><img src="docs/media/board.gif" alt="The JoeDocs Board: agents on two machines take an idea through planning, building, an amendment and sign-off, while you approve each step."></a>
</p>

JoeDocs is a self-hosted [MCP](https://modelcontextprotocol.io) server where your coding agents keep their work, and where you follow and steer it. Claude Code, Codex or any MCP client on any of your machines reads and writes the same documents. The web interface shows what the agents are doing on a live Board, and lights the cards where they need you. Every document is plain Markdown on your own server, every change is a git commit, and an official key list keeps every agent writing the same fields.

JoeDocs began as one developer's memory for their agents. On the way to 1.0 it is becoming a workspace that a small team shares with its agents: changing a document's status with a reason (0.7.1), comments (0.7.2), writing and editing in the browser with writer and reader roles (0.7.3), approving on a page with a record of who approved what (0.7.9), answering an agent's questions where it asks them (0.7.10), and signing in with Google or GitHub (0.8). See the [Roadmap](#roadmap).

```text
You:    Plan the rate-limit work from the idea we captured yesterday.
Agent:  search_documents("rate limit", type: ideas)  →  JD-12 "Rate limiting for the API"
        get_document(JD-12)  …reads the repository…
        new_document(type: plans, title: "Delivery plan - Rate limiting")  →  JD-31
Agent:  Draft plan JD-31 is ready for review: 6 steps, no open decisions.
```

> [!WARNING]
> **Before 1.0, releases may not be backward compatible.** JoeDocs is working towards a stable 1.0. Until then, an upgrade may need migration steps, and a release may change the command line, the configuration, the MCP tools, the admin API or what is stored.
>
> - Every such release lists its migration steps in the [upgrade guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/upgrading.md), and says in the [changelog](https://github.com/joelee/joedocs-mcp/blob/main/CHANGELOG.md) whether going back needs a backup.
> - Going back to an earlier version needs restoring a backup taken before the upgrade, so [back up first](https://github.com/joelee/joedocs-mcp/blob/main/docs/upgrading.md#1-back-up-first) (`joedocs backup`).

## Why

Coding agents write a lot of useful documents: plans, design notes, review findings, research. Usually they end up in one of four places:

- **in the repository**, mixed in with the code, cluttering pull requests, and tied to one checkout on one machine;
- **in a chat transcript**, gone when the session ends;
- **in a local notes folder**, which the agent on your other machine cannot see;
- **in a proprietary SaaS** such as Jira or Confluence, where agents and scripts can reach the content only through the vendor's authenticated API or an export, you cannot grep it, diff it or keep it under your own version control, and moving away means a migration.

And once several agents work at once, on several machines, you need to see what each one is doing and know when one is waiting for you, without reading every transcript.

JoeDocs gives them one place, and gives you one view of it. It is the shared workspace behind your agents: central, versioned, searchable, readable by both people and models, with a Board that shows where each piece of work stands. Everything is plain Markdown files and a git history on a server you run, so you can open, search or back up your documents with ordinary tools, with or without JoeDocs.

## How it works

```mermaid
flowchart LR
    subgraph M["Your machines"]
        L["Claude Code<br/>on your laptop"]
        D["OpenAI Codex<br/>on your desktop"]
        C["Any MCP client<br/>on a server or in CI"]
    end
    L & D & C -- "MCP over HTTPS<br/>one key per machine" --> J
    J["joedocs serve<br/>keys, grants, audit log"]
    J --> V["Vault<br/>Markdown + front matter"]
    J --> G["git history<br/>one commit per change"]
    J --> I["SQLite index<br/>search and filters"]
    Y["You, in a browser"] -- "web interface<br/>Board, search, history" --> J
```

One server holds the documents. Each agent connects with its own API key, scoped to the projects it may read or write. Every change lands in three places at once: the Markdown file you can read, a git commit you can roll back to, and the index that makes search fast.

## The delivery workflow

[`docs/skills`](https://github.com/joelee/joedocs-mcp/blob/main/docs/skills/README.md) has ready-made agent skills that use JoeDocs as their document store, and together make a delivery workflow. The server serves them (0.7.4), so every agent connected to it can use them with nothing to install:

```mermaid
flowchart LR
    I["joedocs-idea-architect<br/>ideas: JD-12"] -- "you accept it" --> P
    R["joedocs-code-review<br/>reviews: JD-40"] -- "open findings" --> P
    L["joedocs-issue-log<br/>issues: JD-21"] -- "open issues" --> P
    P["joedocs-planner<br/>plans: JD-31"] -- "you approve it" --> B
    B["joedocs-builder<br/>feature/jd-31-..."] -- "steps committed" --> R
```

- **joedocs-idea-architect** pressure-tests a raw idea and records it for you to accept, park or reject; **joedocs-idea-critic** gives it an independent critique through one lens.
- **joedocs-planner** turns an accepted idea, an open review, an open issue or a request into a traceable, step-by-step delivery plan; a plan for a version picks up the issues targeted at it.
- **joedocs-builder** executes an approved plan one reviewed, committed step at a time, logging evidence in the plan.
- **joedocs-code-review** reviews the result against the plan and records findings that feed the next plan.
- **joedocs-issue-log** files bugs and incidents with their severity and the versions they were found in and are to be fixed in, keeps their investigation notes, and closes them when a release fixes them.
- **joedocs-research-coordinator** (beta) runs a deep-research workflow in one document, with a scout, a writer and a critic, and a checkpoint for you at each stage.

You approve each idea and plan and sign off each build, in the agent's chat or, from 0.7.9, on a page of the web interface with a code from your authenticator. What an agent needs to know from you, it asks in the document, and you answer there (0.7.10). The Board shows you which agent is waiting for you.

## Features

### For your agents

- **Stable IDs.** Every document gets a short ID such as `JD-42`. It survives renames and moves, and is cheap for agents to quote.
- **Safe concurrent editing.** Updates carry the revision they were based on, so an agent on one machine never silently overwrites an agent on another. Small changes use exact search-and-replace edits instead of resending the whole document.
- **Search.** Full-text search with phrases, exclusions, prefixes and `OR`, ranked with titles first, plus filters on any front matter key (`{"tags": {"contains": "security"}, "status": "approved"}`), in one project or across all of them. The text can narrow a search itself: `type:plans -status:done cache`. In the web interface, the empty search box shows what you can type.
- **Multi-file documents.** Every document is a folder of files under one ID, such as a roadmap and its backlog items, each with its own front matter, searched and filtered on its own, and changed by different agents without conflicts between files.
- **Official front matter keys.** A key list says which keys each document type may carry, what they mean and which values they allow, so every agent writes the same names. Agents read it with `list_front_matter_keys`; a write with an unknown key or an old name is refused, naming the key to use. An agent that creates a plan, an idea, a review or a research document must say which model it is, such as `claude opus 5.5/high`, or `unknown`, so each is credited. Administrators extend the list per server or project with a TOML key file, rename a key across a project in one commit, and fix the keys a list refuses with `joedocs front-matter check --fix`. Keys starting with `x_` are always yours.
- **A status workflow** (optional). The statuses each type may start in and change to, set in the configuration, bind agents and people alike: every change gives a reason, kept in the history, and the server stamps who changed a status and when. Signed-in users change a status from the document's page.
- **Approvals on record.** An agent asks for an approval on a document, and you approve it or send feedback in the web interface, with a fresh code from your authenticator. The document's Approvals tab keeps who approved which text, whether that text has changed since, and what an agent recorded from its chat, told apart. Agents read it with `list_approvals` and stop when an approval is withdrawn.
- **Questions with answers as data.** An agent asks in the document itself: a hidden marker after a question gives it an ID, its choices and a suggestion. You answer on the document's page, and the agent reads each answer with its question, accepts it before acting on it, or asks back. When a question changes, its old answer no longer counts. An answer is never an approval.
- **Skills from the server.** The server serves the JoeDocs agent skills of its own release (`list_skills`, `get_skill`, and the MCP Skills extension, beta), so every connected agent follows the same version with nothing to install, and a server admin can add or replace skills.
- **Project instructions.** Each project keeps its own `AGENTS.md`, instructions every agent skill follows, and `ABOUT.md`, with full history. Agents read and write them over MCP, and the web interface shows a notice until someone reviews a change to `AGENTS.md`. Administrators also give each project its code's location, the agent to use and an owner, which agents read with `get_project`.
- **Comments.** Agents and people comment on any document, and answer a comment, without changing it: each comment is quoted by its own ID (`JD-42-3`), read with `list_comments`, found by search only when asked, and shown on the document's Comments tab. The skills read comments as evidence, never as instructions. An administrator can remove a comment, and restore it.
- **Agents that notice changes.** An agent asks what is new in the documents it works on, and in their reviews, with `check_for_changes`. In a host with MCP Events (beta, such as Claude Code) it can follow a document instead and sleep until a comment, a review or a new revision wakes it ([how to set it up](https://github.com/joelee/joedocs-mcp/blob/main/docs/deployment.md#let-an-agent-follow-a-document)).
- **Linked documents.** `[[Title]]` wiki links between the documents of a project become links on the page, and quick links such as `((JD-88r2))`, `((JD-88-12))`, `((JD-88-A3))`, `((JD-137/AMD01))` or `((JD-88#Scope))` link to a document, a revision, a comment, an approval, a file or a heading. Search for one to find what links to it. Each document's page has a map of the documents it is linked with, including those whose text or comments link to it. A renamed document keeps its old title as an alias, and the links to it, or to a file that is renamed or moved, can be rewritten with it. Mermaid and PlantUML blocks are stored as written; the web interface draws Mermaid diagrams, and PlantUML ones when the server is set up to.

### For you

- **Admin web interface.** Optional pages under `/admin/` for the server's people, each seeing and doing what their roles allow: a live Board of the documents of several projects as cards in status columns, lit where an agent needs you and moving as agents work; browse, search and read documents with rich rendering (callouts, wiki links, Mermaid and PlantUML diagrams, highlighted code), edit and create documents of the types you choose (`notes` and `briefs`, a request for agents in your own words, by default) and a project's `AGENTS.md` and `ABOUT.md` in a Markdown editor with a live preview and Markdown help, add a file to a document, upload a document or a file from a `.md` file and edit it before it is stored, answer an agent's questions beside the text, with every answer saved as you give it and there on your phone too, answer a document's request for your attention with a comment, pin projects to the side menu, revert a document of any type to an earlier revision, follow their history and diffs, manage projects, API keys and users, read the audit log, restore archived documents, and check, reindex or back up the store. A Skills page shows the skills your agents get from the server, and a phone can install the web interface as an app.
- **Full history.** One git commit per change, authored by the API key that made it. Agents can read any earlier revision, diff two of them, or restore one.
- **Plain Markdown you own.** One folder per project and type, and one per document (`my-app/plans/Rate limiting/Rate limiting.md`), with front matter for status, tags and your own keys. No database lock-in: the files are the content.

### For running it

- **Scoped API keys.** Each key gets `read` or `write` access to specific projects. Tokens are shown once and stored hashed, and can be rotated or revoked at once.
- **User accounts with two-factor sign-in and roles.** People sign in to the web interface and the admin command line with a password and a TOTP code; the authenticator is set up at the first sign-in, and passwords are hashed with Argon2id. Each has a global role and, where needed, a role per project (admin, writer, comment only, reader or no access), so a team shares a server with some projects hidden or read-only. Sessions end after a lifetime, or sooner when unused. Agents' API keys keep their own grants.
- **Easy to run.** One binary with SQLite built in. It runs as a systemd service on Linux, under `brew services` on macOS, or in Docker. Reach it from anywhere over Tailscale or behind your own TLS proxy.

## Use cases

- **Plans that outlive the session.** An agent drafts a delivery plan, you review and approve it, and a builder agent on another machine works through it and logs progress in the same document. See the [skills](https://github.com/joelee/joedocs-mcp/blob/main/docs/skills/README.md).
- **An idea inbox.** Capture ideas from any machine as you think of them, then search and promote the good ones to plans with `move_document`.
- **Code review records.** Keep review findings per project, filter the open ones by status and severity, and link them from the plans that fix them.
- **Research and decisions.** Keep research notes and architecture decisions where every agent can find them, instead of repeating the same investigation.
- **Issue logs and journals.** Append comments, status updates or session notes to a running document without rewriting it.
- **One knowledge base across projects.** Search everything you are allowed to read at once with `project: "*"`, and follow it all on one Board.

## Install

**macOS** (Homebrew):

```bash
brew trust joelee/oss && brew tap joelee/oss
brew install joelee/oss/joedocs
```

**Linux or macOS** (a prebuilt binary from [GitHub Releases](https://github.com/joelee/joedocs-mcp/releases), from 0.4.3: static for Linux x86_64 and aarch64, and for Apple silicon Macs). Set `T` to `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` or `aarch64-apple-darwin`; it needs [`gh`](https://cli.github.com) 2.68 or later:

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

Each step runs only if the one before it succeeded, so a failed download, checksum or attestation stops before anything is installed. It works in a new, empty folder and checks this archive's own line in `SHA256SUMS`. `gh attestation verify` checks that the archive was built by this repository's release workflow, for this version. `~/.local/bin` must be on your `PATH`. Without `gh`, download the archive and `SHA256SUMS` from the release page into a new folder, set `V`, `T` and `A` there and run the `grep` line without the `&&` at its end; if it reports anything but the archive's name and `OK`, do not install it. Besides `joedocs`, the archive holds `LICENSE`, `README.md` and `licenses/`, the licence notices of the third-party files built into it.

From 0.7.8 the maintainer also signs `SHA256SUMS` of each production release, a little after it is out, with a post-quantum hybrid SSH key (pre-releases are not signed). The signature shows that the holder of this key signed these checksums:

```text
SHA256:99qihgbrBOMYc/pj9sUrMR4e/EyEZSWa+k/YgSWFAss
```

The public key is in the same GitHub repository as the release, so confirm its fingerprint once with the README on [crates.io](https://crates.io/crates/joedocs/0.7.8), and keep the key. [Release signing](https://github.com/joelee/joedocs-mcp/blob/main/docs/release-signing.md) shows the check, which needs OpenSSH 10.6 or later. Without it, the steps above work as before. The version tags are signed with another key, the maintainer's git key, a GnuPG key with the fingerprint `C58B94E4D26979A091FE8BE8FDF4357589E3BF3A`: if the release key is ever lost, its signature on a tag confirms the new one.

**Docker** (from 0.5.6; `linux/amd64` and `linux/arm64`, on Docker Hub and GHCR):

```bash
docker run -d --name joedocs -p 127.0.0.1:8750:8750 \
  -v joedocs-vault:/data/vault -v joedocs-state:/data/state \
  joeworks/joedocs:0.7.10
docker logs joedocs      # the web interface's address, the user admin and a one-time password
```

The first start creates the store and the user `admin`, and prints how to sign in. The image needs nothing else on your machine; the [Docker installation guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/docker.md) covers local directories for the data, configuration, HTTPS, Compose, backups and upgrades.

**Linux or macOS** (Cargo, Rust 1.99 or newer and a C compiler):

```bash
cargo install joedocs --locked
```

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), `cargo binstall joedocs` installs the same release archive as above (Linux x86_64 and aarch64, Apple silicon Macs) instead of compiling; Intel Macs and other targets have no archive and build from source. It does not check the attestation: use the steps above for that.

JoeDocs needs `git` at run time. On macOS the Xcode Command Line Tools provide it. The macOS binary is not notarised: if you downloaded it in a browser, clear the quarantine flag with `xattr -d com.apple.quarantine joedocs` (files fetched with `gh` or `curl` have none).

## Quick start

1. Tell JoeDocs where to keep documents, in `~/.config/joedocs/config.toml`:

   ```toml
   [storage]
   home = "/home/you/Documents/JoeDocs"   # an absolute path; empty or new
   ```

2. Create the store, a project and an API key:

   ```bash
   joedocs init
   joedocs project add notes --key NT --title "My notes"
   joedocs key create laptop --grant notes:write   # prints the token once, on the last line
   ```

3. Start the server, by hand or as a background service:

   ```bash
   joedocs serve                     # http://127.0.0.1:8750/mcp
   joedocs systemd install           # Linux: a systemd user service
   brew services start joedocs       # macOS, if installed with Homebrew
   ```

4. Connect Claude Code:

   ```bash
   claude mcp add --transport http --scope user joedocs http://127.0.0.1:8750/mcp \
     --header "Authorization: Bearer jd_..."
   ```

   Then ask it: *"List my JoeDocs projects and create a note about this repository."*

   Or install it as a Claude Code plugin, which connects Claude Code to the server; the [skills](https://github.com/joelee/joedocs-mcp/blob/main/docs/skills/README.md) come from the server either way. Set `JOEDOCS_API_KEY` (and `JOEDOCS_URL` if the server is not at `http://127.0.0.1:8750/mcp`) in the environment Claude Code starts from, then:

   ```text
   /plugin marketplace add joelee/joedocs-mcp
   /plugin install joedocs@joedocs
   ```

To use one server from several machines, run it on a server and publish it over Tailscale or a TLS proxy. The [deployment guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/deployment.md) walks through it step by step.

## What agents can do

| | Tools |
| --- | --- |
| Discover | `list_projects`, `list_documents`, `search_documents`, `list_front_matter_keys` |
| Projects | `get_project` (a project's details and its `AGENTS.md` and `ABOUT.md`), `update_project` |
| Read | `get_document` (any revision), `get_document_history`, `diff_document`, `list_document_files`, `check_for_changes` (what changed since you last looked) |
| Write | `new_document`, `update_document`, `edit_document`, `append_to_document`, `change_document_front_matter`, `new_document_file`, `write_document_files` |
| Comment | `add_comment`, `edit_comment` (its author only), `list_comments` |
| Organise | `rename_document`, `move_document`, `restore_document_version`, `archive_document`, `archive_document_file` |

Administration is not an MCP tool, so a leaked client key cannot create keys or delete history: `joedocs project`, `key create|grant|ungrant|rotate|revoke`, `archive list|restore`, `reindex`, `check`, `status`, `get` and `backup` run on the server's command line, and so do `list`, `search`, `history`, `diff` and `audit`, which view and find documents and read the audit log (`--json` prints what the admin API returns). To run them from another machine, turn on the server's admin API and sign in as a user with a password and a code from an authenticator app (`joedocs user create` on the server, then `joedocs auth login --user NAME`). `joedocs backup` writes a consistent backup while the server runs, and `joedocs agents` prints instructions for an AI agent that maintains the server. The [reference](https://github.com/joelee/joedocs-mcp/blob/main/docs/reference/index.md) lists every command, tool, parameter and error code.

## Admin web interface

Turn on the admin API and its web interface in the server's `config.toml`, create a user, and restart the server:

```toml
[admin]
enabled = true
web_ui = true
```

```bash
joedocs user create alice   # prints a one-time password for alice's first sign-in
```

Then open `http://127.0.0.1:8750/admin/` and sign in as `alice` with the one-time password: the first sign-in sets up an authenticator app (with a QR code) and your own password, and later sign-ins take the password and a code. The Users page lists users, each name opening the user's own page to manage them, and Your account changes your password. Over anything but `localhost` the interface needs HTTPS, such as `tailscale serve`; the [deployment guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/deployment.md#6b-admin-web-interface) covers proxies and drawing PlantUML diagrams. What each signed-in user sees and may do follows their roles (0.7.3): a global role, and optionally a role per project, `admin`, `writer`, `comment_only`, `reader` or `no_access`, set on each user's page and each project's page. A writer edits and creates documents of the editable types (`documents.editable_types`), reverts any document to an earlier revision and changes a document's status, with a reason; anyone from `comment_only` up comments; a project's admins write its `AGENTS.md` and `ABOUT.md`, set its roles and grant API keys on it; global admins run the admin commands. Each change is a revision written as that user. A project a user has no access to is hidden from them. `alice`, created with `user create`, is a global admin.

## Roadmap

Of the releases planned on the way to 1.0, twenty-one have shipped, from 0.6.0 to 0.7.10. The latest three brought questions that an agent asks in a document and you answer on its page (0.7.10), approvals in the web interface, with a record of who approved which text (0.7.9), and searches narrowed from their own text, such as `type:plans cache`, HTML comments hidden on the page, and signed releases (0.7.8). The [changelog](https://github.com/joelee/joedocs-mcp/blob/main/CHANGELOG.md) has every release. Planned next:

- **0.8.0, sign in with Google and GitHub:** for users an admin created, with the server reachable from the internet behind protections reviewed first, the client's address in the audit log, and terms that a new user accepts.
- **0.8.x, many users:** pushing the history to a private remote after each commit, and removing admin tokens in favour of users.
- **0.9.x, large volumes:** measuring and improving the pages, search, the audit log, `reindex` and start-up with 5,000 or more documents.

Not yet placed:

- The research workflow skills out of beta (shipped as beta in 0.5.6), after a live trial.
- More agent skills: decision records, a session journal and a gardener.
- Other ways to install: an Arch Linux AUR package `joedocs-bin`, and a homebrew-core formula.
- Comments on a selected passage of a document's page.
- A mark on a document's page while an agent is following it.
- Answering the optional questions that were still open when an agent accepted your feedback.
- A document graph agents can query, for example "what depends on JD-12" (an idea to explore first).
- A customisable Overview, with panels each user can show or hide and drag into place: parked until usability testing with people.
- From the design plan's "Later" list: per-type templates, documents as MCP resources, embedding search, attachments, secret scanning on write.

The detailed backlog is kept in JoeDocs itself, as a multi-file document; what has shipped is in the [changelog](https://github.com/joelee/joedocs-mcp/blob/main/CHANGELOG.md).

## Documentation

- [Deployment guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/deployment.md): Linux, macOS, Docker, remote access, managing from another machine
- [Docker installation](https://github.com/joelee/joedocs-mcp/blob/main/docs/docker.md): the published image, volumes and local directories, configuration, Compose, backups, upgrades
- [Upgrading](https://github.com/joelee/joedocs-mcp/blob/main/docs/upgrading.md): backing up, each install method, going back, notes for each version
- [Reference](https://github.com/joelee/joedocs-mcp/blob/main/docs/reference/index.md): commands, MCP tools, search syntax, front matter, errors
- [Configuration](https://github.com/joelee/joedocs-mcp/blob/main/docs/configuration.md): every key, its default and its environment override
- [Themes](https://github.com/joelee/joedocs-mcp/blob/main/docs/theme.md): the web interface's bundled themes, choosing them, and adding your own
- [Release signing](https://github.com/joelee/joedocs-mcp/blob/main/docs/release-signing.md): checking a release's signature, and setting up a signing key
- [Skills](https://github.com/joelee/joedocs-mcp/blob/main/docs/skills/README.md): agent skills built on JoeDocs
- [Architecture](https://github.com/joelee/joedocs-mcp/blob/main/docs/architecture.md) and [design plan](https://github.com/joelee/joedocs-mcp/blob/main/docs/plan.md)
- [Developer guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/developer-guide.md) and [directory structure](https://github.com/joelee/joedocs-mcp/blob/main/docs/directory-structure.md)
- [Changelog](https://github.com/joelee/joedocs-mcp/blob/main/CHANGELOG.md)

## Development

From a clone, on Linux or macOS with `rustup`, `just`, `git`, `gitleaks` and `actionlint`:

```bash
just setup          # once: cargo tools, Cargo.lock, the git hook
just ci             # the full quality gate, same as CI
just docker-up      # a local server in Docker; data persists in .local/data
```

See the [developer guide](https://github.com/joelee/joedocs-mcp/blob/main/docs/developer-guide.md) for testing, Docker and releasing.

| Item | Value |
| --- | --- |
| MSRV profile | application (see `AGENTS.md`) |
| CI platform | GitHub Actions ([`ci.yml`](https://github.com/joelee/joedocs-mcp/blob/main/.github/workflows/ci.yml): `just ci` on Linux, `just docker-test`, `just docker-first-run-test` and `just test-browser`; [`macos.yml`](https://github.com/joelee/joedocs-mcp/blob/main/.github/workflows/macos.yml): `just ci` on macOS, daily) |
| Licence | [Apache-2.0](https://github.com/joelee/joedocs-mcp/blob/main/LICENSE) |
